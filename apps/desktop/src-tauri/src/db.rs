//! SQLite 持久化层（`rusqlite` + `bundled`）：建表迁移、批量写入、语义化查询与自动清理。
//!
//! 契约出处：`docs/tech-spec.md` **§3.2.1**（DDL 逐字照抄、`PRAGMA user_version` 迁移、批量事务、
//! `app_data_dir()/history.db`、初始化失败返回 `DB_NOT_WRITABLE`）与 **§3.4**（冻结类型，
//! `rtt_ms` / `ttl` 的 `NULL` 语义：`status != ok` 一律 `NULL`，禁止填 `0`）。
//!
//! 设计要点：
//! - 连接收口在 `Mutex<Connection>`（M2-A 并发上限 1，够用；后续换连接池只需改本文件）。
//! - 初始化失败**不 panic**：`Db` 进入 `Broken` 态，之后每次读写都返回 `DB_NOT_WRITABLE`，
//!   UI 仍能启动并提示“历史记录无法保存”。
//! - 写失败一律返回 `ProbeError { code: "DB_WRITE_FAILED", recoverable: true }`，由调用方转 `probe:error`。

use crate::contract::{
    now_epoch_ms, IdentityEvidence, IdentityVerdict, MinuteRecord, ProbeError, ProbeProtocol,
    ProbeStatus, RunStatus, RunSummary, SummaryTag, TickEvent, TickTag, SCHEMA_VERSION,
};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};

/// 数据库文件名（tech-spec §3.2.1：`app_data_dir()/history.db`）。
pub const DB_FILE_NAME: &str = "history.db";
/// 迁移版本；M2-A 起始版本 = 1（`PRAGMA user_version`），M2-C 升到 2（加常驻采集的 4 张表），
/// R8/v2 升到 3（`identity_state` 加 `evidence_json`，存逐目标判定证据）。
const DB_SCHEMA_VERSION: i32 = 3;
/// `query_runs` 的 `page_size` 默认值与上限（tech-spec §3.2.1）。
pub const DEFAULT_PAGE_SIZE: u32 = 20;
pub const MAX_PAGE_SIZE: u32 = 100;
/// 自动清理默认策略（tech-spec §3.3：90 天 / 1000 条，先到者为准）。
pub const DEFAULT_RETENTION_DAYS: u32 = 90;
pub const DEFAULT_MAX_RUNS: u32 = 1000;
/// 分钟记录保留天数（tech-spec §3.2.2 五：`minute_retention_days` 默认 30）。
pub const DEFAULT_MINUTE_RETENTION_DAYS: u32 = 30;
/// tick 批量写入：攒 32 条或 500 ms，先到者触发（tech-spec §3.2.1）。
const TICK_BATCH_SIZE: usize = 32;
const TICK_FLUSH_INTERVAL: Duration = Duration::from_millis(500);
const DAY_MS: i64 = 86_400_000;
/// 与前端 `tauri-plugin-store` 约定的设置文件（读不到即用默认保留策略）。
const SETTINGS_STORE: &str = "settings.json";

/// 建表 DDL —— 逐字照抄 tech-spec §3.2.1，不得增删列或索引。
const DDL_V1: &str = r#"
PRAGMA journal_mode = WAL;

CREATE TABLE IF NOT EXISTS runs (
  run_id        TEXT    NOT NULL,
  target        TEXT    NOT NULL,
  protocol      TEXT    NOT NULL,           -- RunSummary.protocol
  status        TEXT    NOT NULL,           -- completed / cancelled / aborted / failed
  created_at    INTEGER NOT NULL,           -- epoch ms
  started_at    INTEGER,                    -- 可空
  finished_at   INTEGER,                    -- 可空
  min_ms        REAL,                       -- 可空
  avg_ms        REAL,
  p95_ms        REAL,
  loss_rate     REAL    NOT NULL,
  samples_sent  INTEGER NOT NULL,
  samples_recv  INTEGER NOT NULL,
  error_json    TEXT,                       -- ProbeError 序列化，status != failed 时为 NULL
  PRIMARY KEY (run_id, target)
);
CREATE INDEX IF NOT EXISTS idx_runs_created ON runs(created_at DESC);
CREATE INDEX IF NOT EXISTS idx_runs_target  ON runs(target, created_at DESC);

CREATE TABLE IF NOT EXISTS ticks (
  id        INTEGER PRIMARY KEY AUTOINCREMENT,
  run_id    TEXT    NOT NULL,
  target    TEXT    NOT NULL,
  timestamp INTEGER NOT NULL,
  protocol  TEXT    NOT NULL,
  status    TEXT    NOT NULL,
  rtt_ms    REAL,                           -- 超时/不可达 = NULL，禁止 0
  ttl       INTEGER                         -- 未知 = NULL
);
CREATE INDEX IF NOT EXISTS idx_ticks_run ON ticks(run_id, target, timestamp);
"#;

const RUN_COLUMNS: &str = "run_id, target, protocol, status, created_at, started_at, finished_at, \
                           min_ms, avg_ms, p95_ms, loss_rate, samples_sent, samples_recv, error_json";

/// v2 建表 DDL —— 逐字照抄 tech-spec §3.2.2 五，只加表、不改旧表。
const DDL_V2: &str = r#"
CREATE TABLE IF NOT EXISTS targets (
  host          TEXT PRIMARY KEY,
  display_name  TEXT,
  region        TEXT NOT NULL CHECK (region IN ('mainland','overseas','blocked')),
  first_seen_at INTEGER NOT NULL,
  last_seen_at  INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS minute_records (
  host            TEXT    NOT NULL,
  minute_start    INTEGER NOT NULL,
  first_packet_at INTEGER NOT NULL,
  sent            INTEGER NOT NULL CHECK (sent > 0),
  recv            INTEGER NOT NULL CHECK (recv >= 0 AND recv <= sent),
  success_rate    REAL    NOT NULL CHECK (success_rate >= 0.0 AND success_rate <= 1.0),
  rtt_min         REAL,
  rtt_avg         REAL,
  rtt_p95         REAL,
  identity        TEXT    NOT NULL,
  PRIMARY KEY (host, minute_start)
);
CREATE INDEX IF NOT EXISTS idx_minute_start ON minute_records(minute_start DESC);

CREATE TABLE IF NOT EXISTS identity_state (
  id             INTEGER PRIMARY KEY CHECK (id = 1),
  identity       TEXT NOT NULL,
  decided_at     INTEGER NOT NULL,
  mainland_recv  INTEGER NOT NULL, mainland_total INTEGER NOT NULL,
  overseas_recv  INTEGER NOT NULL, overseas_total INTEGER NOT NULL,
  blocked_recv   INTEGER NOT NULL, blocked_total  INTEGER NOT NULL,
  mode           TEXT NOT NULL DEFAULT 'auto' CHECK (mode IN ('auto','manual')),
  evidence_json  TEXT                  -- v3 新增：整个 IdentityEvidence（含 hosts 逐目标明细）的 JSON；旧库行为 NULL
);

CREATE TABLE IF NOT EXISTS identity_changes (
  id           INTEGER PRIMARY KEY AUTOINCREMENT,
  changed_at   INTEGER NOT NULL,
  from_identity TEXT,
  to_identity  TEXT NOT NULL,
  evidence_json TEXT NOT NULL
);
"#;

const MINUTE_COLUMNS: &str = "host, minute_start, first_packet_at, sent, recv, success_rate, \
                              rtt_min, rtt_avg, rtt_p95, identity";

/// 分页返回（tech-spec §3.2.1：`Paged = { items, total }`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Paged<T> {
    pub items: Vec<T>,
    pub total: u64,
}

/// `cleanup_history` 的返回（tech-spec §3.2.1：`{ deleted_runs }`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanupResult {
    pub deleted_runs: u32,
}

/// `clear_all_history` 的返回（ui-spec §3.6 / §10.2：各表删除行数）。
///
/// 字段名保持 snake_case（沿用 `CleanupResult { deleted_runs }` 的先例），前端直接读
/// `minute_records` 等字段；`identity_state` **不在其中**（它不参与清空）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ClearAllResult {
    pub minute_records: u64,
    pub runs: u64,
    pub ticks: u64,
    pub targets: u64,
    pub identity_changes: u64,
}

/// 数据库句柄：克隆即共享同一连接（Tauri `State` 管理一份，sidecar 线程再克隆使用）。
#[derive(Clone)]
pub struct Db {
    inner: Arc<DbInner>,
}

struct DbInner {
    state: Mutex<DbState>,
}

enum DbState {
    Ready(Connection),
    Broken(ProbeError),
}

impl Db {
    pub(crate) fn ready(conn: Connection) -> Self {
        Self {
            inner: Arc::new(DbInner {
                state: Mutex::new(DbState::Ready(conn)),
            }),
        }
    }

    fn broken(err: ProbeError) -> Self {
        Self {
            inner: Arc::new(DbInner {
                state: Mutex::new(DbState::Broken(err)),
            }),
        }
    }

    /// 初始化是否成功（仅用于启动日志）。
    pub fn is_ready(&self) -> bool {
        match self.inner.state.lock() {
            Ok(guard) => matches!(&*guard, DbState::Ready(_)),
            Err(poisoned) => matches!(&*poisoned.into_inner(), DbState::Ready(_)),
        }
    }

    /// 统一拿连接执行只读 / 单语句操作；`Broken` 态回放初始化错误。
    fn with_conn<T>(
        &self,
        f: impl FnOnce(&Connection) -> rusqlite::Result<T>,
    ) -> Result<T, ProbeError> {
        let guard = self.lock_state();
        match &*guard {
            DbState::Ready(conn) => f(conn).map_err(db_write_failed),
            DbState::Broken(err) => Err(err.clone()),
        }
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, DbState> {
        match self.inner.state.lock() {
            Ok(guard) => guard,
            // 持锁线程 panic 过：连接本身仍可用（SQLite 事务由 rusqlite drop 回滚），继续放行而不是二次 panic。
            Err(poisoned) => {
                eprintln!("[db] 连接互斥锁曾被 panic 打断，恢复使用");
                poisoned.into_inner()
            }
        }
    }

    /// 落一条 `RunSummary`；`(run_id, target)` 冲突时覆盖（重复 summary 幂等）。
    pub fn insert_summary(&self, summary: &RunSummary) -> Result<(), ProbeError> {
        let error_json = match &summary.error {
            Some(err) => Some(serde_json::to_string(err).map_err(|e| {
                db_write_failed_detail(format!("ProbeError 序列化失败：{e}"))
            })?),
            None => None,
        };
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO runs (\
                   run_id, target, protocol, status, created_at, started_at, finished_at, \
                   min_ms, avg_ms, p95_ms, loss_rate, samples_sent, samples_recv, error_json\
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14) \
                 ON CONFLICT(run_id, target) DO UPDATE SET \
                   protocol = excluded.protocol, \
                   status = excluded.status, \
                   created_at = excluded.created_at, \
                   started_at = excluded.started_at, \
                   finished_at = excluded.finished_at, \
                   min_ms = excluded.min_ms, \
                   avg_ms = excluded.avg_ms, \
                   p95_ms = excluded.p95_ms, \
                   loss_rate = excluded.loss_rate, \
                   samples_sent = excluded.samples_sent, \
                   samples_recv = excluded.samples_recv, \
                   error_json = excluded.error_json",
                params![
                    summary.run_id,
                    summary.target,
                    protocol_str(summary.protocol),
                    run_status_str(summary.status),
                    summary.created_at,
                    summary.started_at,
                    summary.finished_at,
                    summary.min_ms,
                    summary.avg_ms,
                    summary.p95_ms,
                    summary.loss_rate,
                    summary.samples_sent as i64,
                    summary.samples_recv as i64,
                    error_json,
                ],
            )?;
            Ok(())
        })
    }

    /// 批量写 tick（单事务）。`status != ok` 的样本强制把 `rtt_ms` / `ttl` 写成 `NULL`，
    /// 防止上游误把超时填成 `0`（tech-spec §3.2.1 / §3.4）。
    pub fn insert_ticks(&self, ticks: &[TickEvent]) -> Result<(), ProbeError> {
        if ticks.is_empty() {
            return Ok(());
        }
        self.with_conn(|conn| {
            // 连接由 Mutex 串行化，`unchecked_transaction` 足够（且无需 &mut Connection）。
            let tx = conn.unchecked_transaction()?;
            {
                let mut stmt = tx.prepare(
                    "INSERT INTO ticks (run_id, target, timestamp, protocol, status, rtt_ms, ttl) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                )?;
                for tick in ticks {
                    let ok = tick.status == ProbeStatus::Ok;
                    let rtt_ms = if ok { tick.rtt_ms } else { None };
                    let ttl = if ok { tick.ttl } else { None };
                    stmt.execute(params![
                        tick.run_id,
                        tick.target,
                        tick.timestamp,
                        protocol_str(tick.protocol),
                        status_str(tick.status),
                        rtt_ms,
                        ttl.map(i64::from),
                    ])?;
                }
            }
            tx.commit()?;
            Ok(())
        })
    }

    /// 历史列表分页，`ORDER BY created_at DESC`；`page` 从 1 起，`page_size` 越界钳制不报错。
    pub fn query_runs(&self, page: u32, page_size: u32) -> Result<Paged<RunSummary>, ProbeError> {
        let page = page.max(1);
        let page_size = clamp_page_size(page_size);
        let offset = i64::from(page - 1) * i64::from(page_size);
        let raw = self.with_conn(|conn| {
            let total: i64 = conn.query_row("SELECT COUNT(*) FROM runs", [], |row| row.get(0))?;
            let sql = format!(
                "SELECT {RUN_COLUMNS} FROM runs ORDER BY created_at DESC, rowid DESC LIMIT ?1 OFFSET ?2"
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params![i64::from(page_size), offset], RunRow::from_row)?;
            let mut collected = Vec::new();
            for row in rows {
                collected.push(row?);
            }
            Ok((collected, total))
        })?;
        let (rows, total) = raw;
        let items = rows
            .iter()
            .map(RunRow::to_summary)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Paged {
            items,
            total: total.max(0) as u64,
        })
    }

    /// 单次 run 的逐包回放，`ORDER BY timestamp ASC`（同一毫秒内按写入顺序）。
    pub fn query_run_ticks(&self, run_id: &str, target: &str) -> Result<Vec<TickEvent>, ProbeError> {
        let rows = self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT run_id, target, timestamp, protocol, status, rtt_ms, ttl FROM ticks \
                 WHERE run_id = ?1 AND target = ?2 ORDER BY timestamp ASC, id ASC",
            )?;
            let mapped = stmt.query_map(params![run_id, target], TickRow::from_row)?;
            let mut collected = Vec::new();
            for row in mapped {
                collected.push(row?);
            }
            Ok(collected)
        })?;
        rows.iter().map(TickRow::to_event).collect()
    }

    /// 按天数 + 条数清理（同一事务，先删过期再删超额，最后级联删掉不再有 run 的 ticks）。
    /// 返回删除的 run 行数。`retention_days = 0` 表示删全部（表驱动测试用）。
    pub fn cleanup(&self, retention_days: u32, max_runs: u32) -> Result<u32, ProbeError> {
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let before: i64 = tx.query_row("SELECT COUNT(*) FROM runs", [], |row| row.get(0))?;
            if retention_days == 0 {
                tx.execute("DELETE FROM runs", [])?;
            } else {
                let cutoff = now_epoch_ms() - i64::from(retention_days) * DAY_MS;
                tx.execute("DELETE FROM runs WHERE created_at < ?1", params![cutoff])?;
            }
            if max_runs > 0 {
                tx.execute(
                    "DELETE FROM runs WHERE rowid IN (\
                       SELECT rowid FROM runs ORDER BY created_at DESC, rowid DESC \
                       LIMIT -1 OFFSET ?1\
                     )",
                    params![i64::from(max_runs)],
                )?;
            }
            let after: i64 = tx.query_row("SELECT COUNT(*) FROM runs", [], |row| row.get(0))?;
            // ticks 没有外键：直接删掉已经不存在对应 run 行的孤儿时序数据。
            tx.execute(
                "DELETE FROM ticks WHERE NOT EXISTS (\
                   SELECT 1 FROM runs r WHERE r.run_id = ticks.run_id AND r.target = ticks.target\
                 )",
                [],
            )?;
            tx.commit()?;
            Ok((before - after).max(0) as u32)
        })
    }

    /// 每次 run 结束后在空闲时机自动调用一次：保留策略默认 90 天 / 1000 条，
    /// 设置值优先从 `tauri-plugin-store` 读，读不到（或非法）用默认。
    pub fn cleanup_with_defaults(&self, app: &AppHandle) -> Result<u32, ProbeError> {
        let (retention_days, max_runs) = read_retention_settings(app);
        self.cleanup(retention_days, max_runs)
    }

    // -----------------------------------------------------------------------
    // 常驻采集：minute_records（tech-spec §3.2.2 五）
    // -----------------------------------------------------------------------

    /// 批量写分钟记录（单事务）；`(host, minute_start)` 冲突时覆盖（幂等）。
    ///
    /// 写入前做一次**口径自检**：`sent == 0` 的行直接跳过（契约要求不写假数据），
    /// `success_rate` 一律按 `recv / sent` 重算后落库，不信任调用方的浮点结果。
    pub fn insert_minute_records(&self, records: &[MinuteRecord]) -> Result<(), ProbeError> {
        let rows: Vec<&MinuteRecord> = records.iter().filter(|r| r.sent > 0).collect();
        if rows.is_empty() {
            return Ok(());
        }
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            {
                let mut stmt = tx.prepare(
                    "INSERT INTO minute_records (host, minute_start, first_packet_at, sent, recv, \
                       success_rate, rtt_min, rtt_avg, rtt_p95, identity) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) \
                     ON CONFLICT(host, minute_start) DO UPDATE SET \
                       first_packet_at = excluded.first_packet_at, \
                       sent = excluded.sent, \
                       recv = excluded.recv, \
                       success_rate = excluded.success_rate, \
                       rtt_min = excluded.rtt_min, \
                       rtt_avg = excluded.rtt_avg, \
                       rtt_p95 = excluded.rtt_p95, \
                       identity = excluded.identity",
                )?;
                for record in &rows {
                    let recv = record.recv.min(record.sent);
                    let success_rate = if recv == 0 {
                        0.0
                    } else if recv == record.sent {
                        1.0
                    } else {
                        f64::from(recv) / f64::from(record.sent)
                    };
                    stmt.execute(params![
                        record.host,
                        record.minute_start,
                        record.first_packet_at,
                        i64::from(record.sent),
                        i64::from(recv),
                        success_rate,
                        record.rtt_min,
                        record.rtt_avg,
                        record.rtt_p95,
                        record.identity,
                    ])?;
                }
            }
            tx.commit()?;
            Ok(())
        })
    }

    /// 单目标的分钟记录（时间机器 / 健康条），`minute_start DESC`，`limit` 钳在 1..=10000。
    pub fn query_minute_records(
        &self,
        host: &str,
        from: i64,
        to: i64,
        limit: u32,
    ) -> Result<Vec<MinuteRecord>, ProbeError> {
        let limit = i64::from(limit.clamp(1, 10_000));
        let rows = self.with_conn(|conn| {
            let sql = format!(
                "SELECT {MINUTE_COLUMNS} FROM minute_records \
                 WHERE host = ?1 AND minute_start >= ?2 AND minute_start <= ?3 \
                 ORDER BY minute_start DESC LIMIT ?4"
            );
            let mut stmt = conn.prepare(&sql)?;
            let mapped = stmt.query_map(params![host, from, to, limit], MinuteRow::from_row)?;
            let mut collected = Vec::new();
            for row in mapped {
                collected.push(row?);
            }
            Ok(collected)
        })?;
        Ok(rows.into_iter().map(MinuteRow::into_record).collect())
    }

    /// 多目标的分钟记录（24h 窗口统计 / 基线），`minute_start ASC`。
    ///
    /// 用 `IN` 逐 host 展开会让 SQL 变长；目标上限 20，直接拼占位符即可。
    pub fn query_minute_rows(
        &self,
        hosts: &[String],
        from: i64,
        to: i64,
    ) -> Result<Vec<MinuteRecord>, ProbeError> {
        if hosts.is_empty() {
            return Ok(Vec::new());
        }
        let placeholders = (0..hosts.len())
            .map(|index| format!("?{}", index + 3))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT {MINUTE_COLUMNS} FROM minute_records \
             WHERE minute_start >= ?1 AND minute_start <= ?2 AND host IN ({placeholders}) \
             ORDER BY minute_start ASC"
        );
        let rows = self.with_conn(|conn| {
            let mut stmt = conn.prepare(&sql)?;
            let mut values: Vec<rusqlite::types::Value> = Vec::with_capacity(hosts.len() + 2);
            values.push(rusqlite::types::Value::Integer(from));
            values.push(rusqlite::types::Value::Integer(to));
            for host in hosts {
                values.push(rusqlite::types::Value::Text(host.clone()));
            }
            let mapped = stmt.query_map(rusqlite::params_from_iter(values), MinuteRow::from_row)?;
            let mut collected = Vec::new();
            for row in mapped {
                collected.push(row?);
            }
            Ok(collected)
        })?;
        Ok(rows.into_iter().map(MinuteRow::into_record).collect())
    }

    /// 24 小时基线：某目标最近 24 小时**分钟级 `rtt_p95`** 序列再取一次 P95（最近秩法）。
    ///
    /// 有效点 < 60 返回 `None`（冷启动，前端只用兜底阈值）。**不保存 24h 逐包**。
    pub fn baseline_p95_ms(&self, host: &str, since: i64) -> Result<Option<f64>, ProbeError> {
        let values: Vec<f64> = self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT rtt_p95 FROM minute_records \
                 WHERE host = ?1 AND minute_start >= ?2 AND rtt_p95 IS NOT NULL",
            )?;
            let mapped = stmt.query_map(params![host, since], |row| row.get::<_, f64>(0))?;
            let mut collected = Vec::new();
            for row in mapped {
                collected.push(row?);
            }
            Ok(collected)
        })?;
        if values.len() < BASELINE_MIN_POINTS {
            return Ok(None);
        }
        let mut values = values;
        Ok(crate::aggregate::nearest_rank(&mut values, 0.95))
    }

    /// 按天清理分钟记录，返回删除行数（失败不阻断主流程）。
    pub fn cleanup_minute_records(&self, retention_days: u32) -> Result<u32, ProbeError> {
        if retention_days == 0 {
            return self.with_conn(|conn| {
                let deleted = conn.execute("DELETE FROM minute_records", [])?;
                Ok(deleted as u32)
            });
        }
        let cutoff = now_epoch_ms() - i64::from(retention_days) * DAY_MS;
        self.with_conn(|conn| {
            let deleted = conn.execute(
                "DELETE FROM minute_records WHERE minute_start < ?1",
                params![cutoff],
            )?;
            Ok(deleted as u32)
        })
    }

    // -----------------------------------------------------------------------
    // 全部清空（设置页「清除所有历史统计信息」，R14-C）
    // -----------------------------------------------------------------------

    /// 一个事务内清空全部**采集到的统计**，返回各表删除行数。
    ///
    /// 顺序 `ticks` → `minute_records` → `targets` → `identity_changes` → `runs`：
    /// 先子表后主表，避免潜在的外键顺序问题（表本身没有声明 FK，顺序仍照契约固定）。
    ///
    /// **不删 `identity_state`**：当前网络身份是一次性判定结论，不属于"采集到的统计"，
    /// 清完不触发重新判定。
    pub fn clear_all(&self) -> Result<ClearAllResult, ProbeError> {
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let ticks = tx.execute("DELETE FROM ticks", [])?;
            let minute_records = tx.execute("DELETE FROM minute_records", [])?;
            let targets = tx.execute("DELETE FROM targets", [])?;
            let identity_changes = tx.execute("DELETE FROM identity_changes", [])?;
            let runs = tx.execute("DELETE FROM runs", [])?;
            tx.commit()?;
            Ok(ClearAllResult {
                minute_records: minute_records as u64,
                runs: runs as u64,
                ticks: ticks as u64,
                targets: targets as u64,
                identity_changes: identity_changes as u64,
            })
        })
    }
}

/// 24h 基线的有效点门槛（tech-spec §3.2.2 三之二：< 60 点视为冷启动）。
const BASELINE_MIN_POINTS: usize = 60;

/// 打开（并在必要时建表迁移）指定路径的数据库；测试与正式初始化共用。
pub fn open_at(path: &Path) -> Result<Connection, ProbeError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|err| {
                db_not_writable(format!("创建数据目录 {} 失败：{err}", parent.display()))
            })?;
        }
    }
    let conn = Connection::open(path)
        .map_err(|err| db_not_writable(format!("打开数据库 {} 失败：{err}", path.display())))?;
    migrate(&conn)?;
    Ok(conn)
}

/// 按 `PRAGMA user_version` 做迁移：`0 -> 1` 建表，`1 -> 2` 加常驻采集的 4 张表，
/// `2 -> 3` 给 `identity_state` 加 `evidence_json`（逐目标判定证据）。
/// 失败返回 `DB_NOT_WRITABLE`（不 panic）。
pub fn migrate(conn: &Connection) -> Result<(), ProbeError> {
    let version: i32 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|err| db_not_writable(format!("读取 user_version 失败：{err}")))?;
    if version == DB_SCHEMA_VERSION {
        return Ok(());
    }
    if version > DB_SCHEMA_VERSION {
        return Err(db_not_writable(format!(
            "数据库版本 {version} 高于本程序支持的 {DB_SCHEMA_VERSION}，请升级桌面端"
        )));
    }
    // 两段 DDL 都是 IF NOT EXISTS，重复执行安全；从 0 或 1 起步都能补齐。
    conn.execute_batch(DDL_V1)
        .map_err(|err| db_not_writable(format!("建表失败（v1）：{err}")))?;
    conn.execute_batch(DDL_V2)
        .map_err(|err| db_not_writable(format!("建表失败（v2）：{err}")))?;
    // v2 -> v3：旧库的 `identity_state` 没有 `evidence_json`，补一列（NULL = 没有逐目标日志）。
    // 新建库的建表语句已经带这列，所以先查列再 ALTER（SQLite 没有 ADD COLUMN IF NOT EXISTS）。
    if version < 3 {
        ensure_column(conn, "identity_state", "evidence_json", "TEXT")?;
    }
    conn.pragma_update(None, "user_version", DB_SCHEMA_VERSION)
        .map_err(|err| db_not_writable(format!("写入 user_version 失败：{err}")))?;
    Ok(())
}

/// 给已存在的表补一列（幂等：列已存在就什么都不做）。
fn ensure_column(conn: &Connection, table: &str, column: &str, decl: &str) -> Result<(), ProbeError> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(|err| db_not_writable(format!("读取 {table} 表结构失败：{err}")))?;
    let existing = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|err| db_not_writable(format!("读取 {table} 表结构失败：{err}")))?
        .collect::<rusqlite::Result<Vec<String>>>()
        .map_err(|err| db_not_writable(format!("读取 {table} 表结构失败：{err}")))?;
    if existing.iter().any(|name| name == column) {
        return Ok(());
    }
    conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl}"))
        .map_err(|err| db_not_writable(format!("给 {table} 加列 {column} 失败：{err}")))
}

/// 应用启动时调用：定位 `app_data_dir()/history.db` 并初始化。
///
/// 任何失败（目录不可写、打开失败、建表失败）都只让 `Db` 进入 `Broken` 态并打印一行日志，
/// **不 panic**；之后的 Command 会拿到 `DB_NOT_WRITABLE`。
pub fn init(app: &AppHandle) -> Db {
    let dir = match app.path().app_data_dir() {
        Ok(dir) => dir,
        Err(err) => {
            let probe_error = db_not_writable(format!("解析 app_data_dir 失败：{err}"));
            eprintln!("[db] {}", probe_error.message);
            return Db::broken(probe_error);
        }
    };
    let path = dir.join(DB_FILE_NAME);
    match open_at(&path) {
        Ok(conn) => {
            eprintln!("[db] 已就绪：{}", path.display());
            Db::ready(conn)
        }
        Err(err) => {
            eprintln!("[db] 初始化失败（历史功能降级为 DB_NOT_WRITABLE）：{}", err.message);
            Db::broken(err)
        }
    }
}

/// tick 批量写入器：自带一个写线程，按「攒 32 条或 500 ms，先到者触发」落库。
///
/// 调用方（sidecar 的主监控线程）在 run 结束时必须 `finish()`，它 drop sender 后
/// 写线程会处理完剩余缓冲再退出 —— 这就是「run 结束强制 flush」。
pub struct TickWriter {
    tx: Option<Sender<TickEvent>>,
    join: Option<thread::JoinHandle<()>>,
}

impl TickWriter {
    pub fn start(db: Db, app: AppHandle) -> Self {
        let (tx, rx) = mpsc::channel::<TickEvent>();
        let join = thread::spawn(move || {
            let mut buffer: Vec<TickEvent> = Vec::with_capacity(TICK_BATCH_SIZE);
            let mut last_flush = std::time::Instant::now();
            loop {
                // 到点就 flush（与“攒满 32 条”先到者触发）：按墙上时钟算，不是“静默 500 ms”。
                if !buffer.is_empty() && last_flush.elapsed() >= TICK_FLUSH_INTERVAL {
                    flush_ticks(&db, &app, &mut buffer);
                    last_flush = std::time::Instant::now();
                }
                let wait = if buffer.is_empty() {
                    TICK_FLUSH_INTERVAL
                } else {
                    TICK_FLUSH_INTERVAL.saturating_sub(last_flush.elapsed())
                };
                match rx.recv_timeout(wait) {
                    Ok(tick) => {
                        buffer.push(tick);
                        if buffer.len() >= TICK_BATCH_SIZE {
                            flush_ticks(&db, &app, &mut buffer);
                            last_flush = std::time::Instant::now();
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => {
                        flush_ticks(&db, &app, &mut buffer);
                        break;
                    }
                }
            }
        });
        Self {
            tx: Some(tx),
            join: Some(join),
        }
    }

    /// 送一条 tick 进缓冲（写线程退出后调用会被丢弃并记日志，不会 panic）。
    pub fn push(&self, tick: TickEvent) {
        if let Some(tx) = &self.tx {
            if let Err(err) = tx.send(tick) {
                eprintln!("[db] tick 缓冲发送失败：{err}");
            }
        }
    }

    /// 结束写入：关闭通道 → 写线程把剩余缓冲落库 → 等它退出（保证 run-finished 之前已 flush）。
    pub fn finish(mut self) {
        drop(self.tx.take());
        if let Some(handle) = self.join.take() {
            if handle.join().is_err() {
                eprintln!("[db] tick 写线程异常退出");
            }
        }
    }
}

impl Drop for TickWriter {
    fn drop(&mut self) {
        // 兜底：调用方忘了 finish 时也要把 sender 关掉，写线程会自己 flush 后退出。
        drop(self.tx.take());
    }
}

fn flush_ticks(db: &Db, app: &AppHandle, buffer: &mut Vec<TickEvent>) {
    if buffer.is_empty() {
        return;
    }
    let batch = std::mem::take(buffer);
    buffer.reserve(TICK_BATCH_SIZE);
    if let Err(err) = db.insert_ticks(&batch) {
        eprintln!("[db] tick 批量写入失败（{} 条）：{}", batch.len(), err.message);
        if let Err(emit_err) = app.emit(crate::sidecar::EVENT_ERROR, &err) {
            eprintln!("[db] 上报 DB_WRITE_FAILED 失败：{emit_err}");
        }
    }
}

fn clamp_page_size(page_size: u32) -> u32 {
    if page_size == 0 {
        DEFAULT_PAGE_SIZE
    } else {
        page_size.min(MAX_PAGE_SIZE)
    }
}

fn read_retention_settings(app: &AppHandle) -> (u32, u32) {
    use tauri_plugin_store::StoreExt;

    let mut retention_days = DEFAULT_RETENTION_DAYS;
    let mut max_runs = DEFAULT_MAX_RUNS;
    match app.store(SETTINGS_STORE) {
        Ok(store) => {
            if let Some(value) = read_store_u32(&store, &["retention_days", "retentionDays"]) {
                // 0 会让自动清理把历史清空，按“未设置”处理。
                if value > 0 {
                    retention_days = value;
                }
            }
            if let Some(value) = read_store_u32(&store, &["max_runs", "maxRuns"]) {
                if value > 0 {
                    max_runs = value;
                }
            }
        }
        Err(err) => eprintln!("[db] 读取设置失败，自动清理使用默认策略：{err}"),
    }
    (retention_days, max_runs)
}

fn read_store_u32(store: &tauri_plugin_store::Store<tauri::Wry>, keys: &[&str]) -> Option<u32> {
    for key in keys {
        if let Some(value) = store.get(*key) {
            if let Some(number) = value.as_u64() {
                return Some(number.min(u32::MAX as u64) as u32);
            }
        }
    }
    None
}

fn protocol_str(protocol: ProbeProtocol) -> &'static str {
    match protocol {
        ProbeProtocol::Icmp => "icmp",
        ProbeProtocol::Tcp => "tcp",
        ProbeProtocol::Udp => "udp",
    }
}

fn status_str(status: ProbeStatus) -> &'static str {
    match status {
        ProbeStatus::Ok => "ok",
        ProbeStatus::Timeout => "timeout",
        ProbeStatus::Unreachable => "unreachable",
        ProbeStatus::Error => "error",
    }
}

fn run_status_str(status: RunStatus) -> &'static str {
    match status {
        RunStatus::Completed => "completed",
        RunStatus::Cancelled => "cancelled",
        RunStatus::Aborted => "aborted",
        RunStatus::Failed => "failed",
    }
}

fn parse_protocol(raw: &str) -> Result<ProbeProtocol, ProbeError> {
    serde_json::from_value::<ProbeProtocol>(serde_json::Value::String(raw.to_string()))
        .map_err(|_| db_corrupt(format!("protocol 列出现未知值 {raw:?}")))
}

fn parse_status(raw: &str) -> Result<ProbeStatus, ProbeError> {
    serde_json::from_value::<ProbeStatus>(serde_json::Value::String(raw.to_string()))
        .map_err(|_| db_corrupt(format!("status 列出现未知值 {raw:?}")))
}

fn parse_run_status(raw: &str) -> Result<RunStatus, ProbeError> {
    serde_json::from_value::<RunStatus>(serde_json::Value::String(raw.to_string()))
        .map_err(|_| db_corrupt(format!("runs.status 列出现未知值 {raw:?}")))
}

fn db_not_writable(message: impl Into<String>) -> ProbeError {
    ProbeError::new_local("DB_NOT_WRITABLE", message, true)
}

fn db_write_failed(err: rusqlite::Error) -> ProbeError {
    db_write_failed_detail(format!("数据库操作失败：{err}"))
}

fn db_write_failed_detail(message: impl Into<String>) -> ProbeError {
    ProbeError::new_local("DB_WRITE_FAILED", message, true)
}

fn db_corrupt(message: impl Into<String>) -> ProbeError {
    ProbeError::new_local("DB_WRITE_FAILED", format!("历史记录解码失败：{}", message.into()), true)
}

/// `runs` 表的行映射中间结构（先按列取原样类型，再转成冻结类型）。
struct RunRow {
    run_id: String,
    target: String,
    protocol: String,
    status: String,
    created_at: i64,
    started_at: Option<i64>,
    finished_at: Option<i64>,
    min_ms: Option<f64>,
    avg_ms: Option<f64>,
    p95_ms: Option<f64>,
    loss_rate: f64,
    samples_sent: i64,
    samples_recv: i64,
    error_json: Option<String>,
}

impl RunRow {
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            run_id: row.get(0)?,
            target: row.get(1)?,
            protocol: row.get(2)?,
            status: row.get(3)?,
            created_at: row.get(4)?,
            started_at: row.get(5)?,
            finished_at: row.get(6)?,
            min_ms: row.get(7)?,
            avg_ms: row.get(8)?,
            p95_ms: row.get(9)?,
            loss_rate: row.get(10)?,
            samples_sent: row.get(11)?,
            samples_recv: row.get(12)?,
            error_json: row.get(13)?,
        })
    }

    fn to_summary(&self) -> Result<RunSummary, ProbeError> {
        let error = match &self.error_json {
            Some(json) => Some(
                serde_json::from_str::<ProbeError>(json)
                    .map_err(|err| db_corrupt(format!("error_json 解析失败：{err}")))?,
            ),
            None => None,
        };
        Ok(RunSummary {
            event_type: SummaryTag::Summary,
            schema_version: Some(SCHEMA_VERSION),
            run_id: self.run_id.clone(),
            target: self.target.clone(),
            protocol: parse_protocol(&self.protocol)?,
            status: parse_run_status(&self.status)?,
            created_at: self.created_at,
            started_at: self.started_at,
            finished_at: self.finished_at,
            min_ms: self.min_ms,
            avg_ms: self.avg_ms,
            p95_ms: self.p95_ms,
            loss_rate: self.loss_rate,
            samples_sent: self.samples_sent.max(0) as u64,
            samples_recv: self.samples_recv.max(0) as u64,
            error,
        })
    }
}

/// `ticks` 表的行映射中间结构。
struct TickRow {
    run_id: String,
    target: String,
    timestamp: i64,
    protocol: String,
    status: String,
    rtt_ms: Option<f64>,
    ttl: Option<i64>,
}

impl TickRow {
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            run_id: row.get(0)?,
            target: row.get(1)?,
            timestamp: row.get(2)?,
            protocol: row.get(3)?,
            status: row.get(4)?,
            rtt_ms: row.get(5)?,
            ttl: row.get(6)?,
        })
    }

    fn to_event(&self) -> Result<TickEvent, ProbeError> {
        Ok(TickEvent {
            event_type: TickTag::Tick,
            schema_version: Some(SCHEMA_VERSION),
            run_id: self.run_id.clone(),
            timestamp: self.timestamp,
            target: self.target.clone(),
            protocol: parse_protocol(&self.protocol)?,
            status: parse_status(&self.status)?,
            rtt_ms: self.rtt_ms,
            ttl: self.ttl.and_then(|v| u32::try_from(v).ok()),
        })
    }
}

/// `minute_records` 表的行映射中间结构。
struct MinuteRow {
    host: String,
    minute_start: i64,
    first_packet_at: i64,
    sent: i64,
    recv: i64,
    success_rate: f64,
    rtt_min: Option<f64>,
    rtt_avg: Option<f64>,
    rtt_p95: Option<f64>,
    identity: String,
}

impl MinuteRow {
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            host: row.get(0)?,
            minute_start: row.get(1)?,
            first_packet_at: row.get(2)?,
            sent: row.get(3)?,
            recv: row.get(4)?,
            success_rate: row.get(5)?,
            rtt_min: row.get(6)?,
            rtt_avg: row.get(7)?,
            rtt_p95: row.get(8)?,
            identity: row.get(9)?,
        })
    }

    /// 直接搬列值：`success_rate` 是写入路径算好的原值，读出不再重算（避免浮点二次舍入）。
    fn into_record(self) -> MinuteRecord {
        MinuteRecord {
            host: self.host,
            minute_start: self.minute_start,
            first_packet_at: self.first_packet_at,
            sent: self.sent.max(0) as u32,
            recv: self.recv.max(0) as u32,
            success_rate: self.success_rate,
            rtt_min: self.rtt_min,
            rtt_avg: self.rtt_avg,
            rtt_p95: self.rtt_p95,
            identity: self.identity,
        }
    }
}

/// 身份状态在 `identity_state.identity` 里的占位值（`IdentityVerdict.identity = None` 时）。
pub(crate) const IDENTITY_PENDING_DB: &str = "pending";

/// `identity_changes.evidence_json` 的存储形状：**只存三组计数**，不含 `hosts`。
///
/// tech-spec §3.2.2 五：历史切换记录只留计数（逐目标明细只保留最近一次，存进
/// `identity_state.evidence_json`），否则库会被写胖。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct EvidenceCounts {
    mainland_recv: u32,
    mainland_total: u32,
    overseas_recv: u32,
    overseas_total: u32,
    blocked_recv: u32,
    blocked_total: u32,
}

impl From<&IdentityEvidence> for EvidenceCounts {
    fn from(evidence: &IdentityEvidence) -> Self {
        Self {
            mainland_recv: evidence.mainland_recv,
            mainland_total: evidence.mainland_total,
            overseas_recv: evidence.overseas_recv,
            overseas_total: evidence.overseas_total,
            blocked_recv: evidence.blocked_recv,
            blocked_total: evidence.blocked_total,
        }
    }
}

impl Db {
    /// 读身份判定结果；从未判定返回 `Ok(None)`（表为空行）。
    ///
    /// `evidence_json` 为 `NULL`（v2 旧库）或解析失败时只让 `hosts` 为空，
    /// **不**让整条身份读失败 —— 三组计数在列里，照旧可用。
    pub fn load_identity(&self) -> Result<Option<IdentityVerdict>, ProbeError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT identity, decided_at, mainland_recv, mainland_total, \
                        overseas_recv, overseas_total, blocked_recv, blocked_total, mode, \
                        evidence_json \
                 FROM identity_state WHERE id = 1",
            )?;
            let mut rows = stmt.query([])?;
            match rows.next()? {
                Some(row) => {
                    let raw: String = row.get(0)?;
                    let evidence_json: Option<String> = row.get(9)?;
                    let hosts = match evidence_json {
                        Some(json) => match serde_json::from_str::<IdentityEvidence>(&json) {
                            Ok(stored) => stored.hosts,
                            Err(err) => {
                                eprintln!(
                                    "[db] 判定证据解析失败（忽略，只丢逐目标明细）：{err}"
                                );
                                Vec::new()
                            }
                        },
                        // v2 旧库：这次判定只存了分组计数。
                        None => Vec::new(),
                    };
                    Ok(Some(IdentityVerdict {
                        identity: (raw != IDENTITY_PENDING_DB).then_some(raw),
                        decided_at: Some(row.get(1)?),
                        evidence: IdentityEvidence {
                            mainland_recv: row.get::<_, i64>(2)?.max(0) as u32,
                            mainland_total: row.get::<_, i64>(3)?.max(0) as u32,
                            overseas_recv: row.get::<_, i64>(4)?.max(0) as u32,
                            overseas_total: row.get::<_, i64>(5)?.max(0) as u32,
                            blocked_recv: row.get::<_, i64>(6)?.max(0) as u32,
                            blocked_total: row.get::<_, i64>(7)?.max(0) as u32,
                            hosts,
                        },
                        mode: row.get(8)?,
                    }))
                }
                None => Ok(None),
            }
        })
    }

    /// 落一次判定结果：单行表覆盖 + 身份**变化时**追加一条 `identity_changes`。
    ///
    /// 返回上一次的身份（`None` = 首次判定或上次是待定），调用方据此决定是否发 `identity:changed`。
    ///
    /// `identity_state.evidence_json` 存**整个** `IdentityEvidence`（含 `hosts` 逐目标明细）；
    /// `identity_changes.evidence_json` 仍只存三组计数（tech-spec §3.2.2 五：历史只留计数，
    /// 存全量逐目标会把库写胖）。
    pub fn record_identity(&self, verdict: &IdentityVerdict) -> Result<Option<String>, ProbeError> {
        let state_evidence_json = serde_json::to_string(&verdict.evidence)
            .map_err(|err| db_write_failed_detail(format!("证据序列化失败：{err}")))?;
        let change_evidence_json = serde_json::to_string(&EvidenceCounts::from(&verdict.evidence))
            .map_err(|err| db_write_failed_detail(format!("证据序列化失败：{err}")))?;
        let identity = verdict
            .identity
            .clone()
            .unwrap_or_else(|| IDENTITY_PENDING_DB.to_string());
        let decided_at = verdict.decided_at.unwrap_or_else(now_epoch_ms);
        let evidence = verdict.evidence.clone();
        let mode = verdict.mode.clone();

        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let previous: Option<String> = tx
                .query_row("SELECT identity FROM identity_state WHERE id = 1", [], |row| {
                    row.get::<_, String>(0)
                })
                .ok();
            tx.execute(
                "INSERT INTO identity_state (\
                   id, identity, decided_at, mainland_recv, mainland_total, \
                   overseas_recv, overseas_total, blocked_recv, blocked_total, mode, \
                   evidence_json\
                 ) VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) \
                 ON CONFLICT(id) DO UPDATE SET \
                   identity = excluded.identity, decided_at = excluded.decided_at, \
                   mainland_recv = excluded.mainland_recv, mainland_total = excluded.mainland_total, \
                   overseas_recv = excluded.overseas_recv, overseas_total = excluded.overseas_total, \
                   blocked_recv = excluded.blocked_recv, blocked_total = excluded.blocked_total, \
                   mode = excluded.mode, evidence_json = excluded.evidence_json",
                rusqlite::params![
                    identity,
                    decided_at,
                    evidence.mainland_recv,
                    evidence.mainland_total,
                    evidence.overseas_recv,
                    evidence.overseas_total,
                    evidence.blocked_recv,
                    evidence.blocked_total,
                    mode,
                    state_evidence_json,
                ],
            )?;
            if previous.as_deref() != Some(identity.as_str()) {
                tx.execute(
                    "INSERT INTO identity_changes (changed_at, from_identity, to_identity, evidence_json) \
                     VALUES (?1, ?2, ?3, ?4)",
                    rusqlite::params![decided_at, previous, identity, change_evidence_json],
                )?;
            }
            tx.commit()?;
            Ok(previous.filter(|value| value != IDENTITY_PENDING_DB))
        })
    }

    /// 读身份变更历史（`changed_at DESC`）。R5 只被测试覆盖，R6 详情页接上时直接复用。
    #[allow(dead_code)]
    pub fn identity_changes(
        &self,
        limit: u32,
    ) -> Result<Vec<(i64, Option<String>, String)>, ProbeError> {
        let limit = limit.clamp(1, 500) as i64;
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT changed_at, from_identity, to_identity FROM identity_changes \
                 ORDER BY changed_at DESC LIMIT ?1",
            )?;
            let rows = stmt.query_map([limit], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?;
            rows.collect()
        })
    }
}

#[cfg(test)]
mod identity_tests {
    use crate::contract::{HostProbe, IdentityEvidence, IdentityVerdict};
    use crate::db::{open_at, Db, DB_FILE_NAME, DB_SCHEMA_VERSION};

    /// 独立临时库：身份相关用例自己建表、自己删目录，不依赖 `mod tests` 的私有助手。
    struct TempDb {
        dir: std::path::PathBuf,
        db: Db,
    }

    impl TempDb {
        fn new() -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let dir = std::env::temp_dir().join(format!("nqc-identity-{}-{nanos}", std::process::id()));
            std::fs::create_dir_all(&dir).expect("创建临时目录");
            let conn = open_at(&dir.join(DB_FILE_NAME)).expect("建库");
            Self {
                dir,
                db: Db::ready(conn),
            }
        }
    }

    impl Drop for TempDb {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// 逐目标明细样例（顺序固定：境内 → 海外 → 受限）。
    ///
    /// 这份 fixture 只为验证"JSON 原样往返"，不追求与三组计数自洽 —— 生产路径里
    /// 计数**由 hosts 汇总得出**（`identity::evidence_from_rounds`，那边有自洽性单测），
    /// DB 层只负责把它们存下来、读回去。
    fn sample_hosts() -> Vec<HostProbe> {
        vec![
            HostProbe {
                host: "mi.cn".to_string(),
                group: "mainland".to_string(),
                sent: 1,
                recv: 1,
                rtt_ms: Some(12.4),
            },
            HostProbe {
                host: "8.8.8.8".to_string(),
                group: "overseas".to_string(),
                sent: 1,
                recv: 1,
                rtt_ms: Some(210.5),
            },
            HostProbe {
                host: "x.com".to_string(),
                group: "blocked".to_string(),
                sent: 1,
                recv: 0,
                rtt_ms: None,
            },
        ]
    }

    fn verdict(identity: Option<&str>, mainland_recv: u32, blocked_recv: u32) -> IdentityVerdict {
        IdentityVerdict {
            identity: identity.map(str::to_string),
            decided_at: Some(1_797_645_600_000),
            evidence: IdentityEvidence {
                mainland_recv,
                mainland_total: 7,
                overseas_recv: 3,
                overseas_total: 3,
                blocked_recv,
                blocked_total: 3,
                hosts: sample_hosts(),
            },
            mode: "auto".to_string(),
        }
    }

    #[test]
    fn empty_db_reads_none() {
        let temp = TempDb::new();
        assert!(temp.db.load_identity().expect("读身份").is_none());
    }

    #[test]
    fn new_db_is_schema_version_three() {
        let temp = TempDb::new();
        let version = temp
            .db
            .with_conn(|conn| conn.query_row("PRAGMA user_version", [], |row| row.get::<_, i32>(0)))
            .expect("读 user_version");
        assert_eq!(version, 3, "R8 起 user_version = 3");
        assert_eq!(version, DB_SCHEMA_VERSION);
        let has_column = temp
            .db
            .with_conn(|conn| {
                let mut stmt = conn.prepare("PRAGMA table_info(identity_state)")?;
                let names = stmt
                    .query_map([], |row| row.get::<_, String>(1))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(names)
            })
            .expect("读表结构");
        assert!(
            has_column.iter().any(|name| name == "evidence_json"),
            "identity_state 必须有 evidence_json 列：{has_column:?}"
        );
    }

    /// v2 旧库（`identity_state` 没有 `evidence_json`）平滑升级到 v3。
    #[test]
    fn v2_database_upgrades_without_losing_rows() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("nqc-identity-v2-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("创建临时目录");
        let path = dir.join(DB_FILE_NAME);

        // 手工造一个 v2 库：旧结构 `identity_state`（9 列，无 evidence_json）+ 一行数据。
        {
            let conn = rusqlite::Connection::open(&path).expect("建 v2 库");
            conn.execute_batch(
                "CREATE TABLE identity_state (
                   id             INTEGER PRIMARY KEY CHECK (id = 1),
                   identity       TEXT NOT NULL,
                   decided_at     INTEGER NOT NULL,
                   mainland_recv  INTEGER NOT NULL, mainland_total INTEGER NOT NULL,
                   overseas_recv  INTEGER NOT NULL, overseas_total INTEGER NOT NULL,
                   blocked_recv   INTEGER NOT NULL, blocked_total  INTEGER NOT NULL,
                   mode           TEXT NOT NULL DEFAULT 'auto' CHECK (mode IN ('auto','manual'))
                 );
                 INSERT INTO identity_state (id, identity, decided_at, mainland_recv,
                   mainland_total, overseas_recv, overseas_total, blocked_recv, blocked_total, mode)
                 VALUES (1, 'mainland', 1797645600000, 7, 7, 3, 3, 0, 3, 'auto');",
            )
            .expect("写 v2 表");
            conn.pragma_update(None, "user_version", 2).expect("置 v2 版本");
        }

        // 打开即迁移。
        let conn = open_at(&path).expect("v2 库升级");
        let db = Db::ready(conn);
        let version = db
            .with_conn(|conn| conn.query_row("PRAGMA user_version", [], |row| row.get::<_, i32>(0)))
            .expect("读 user_version");
        assert_eq!(version, 3, "升级后 user_version 必须是 3");

        let evidence_json: Option<String> = db
            .with_conn(|conn| {
                conn.query_row("SELECT evidence_json FROM identity_state WHERE id = 1", [], |row| {
                    row.get(0)
                })
            })
            .expect("读 evidence_json");
        assert!(evidence_json.is_none(), "旧库升级后 evidence_json 必须是 NULL");

        let loaded = db.load_identity().expect("读身份").expect("旧行不能丢");
        assert_eq!(loaded.identity.as_deref(), Some("mainland"));
        assert_eq!(loaded.evidence.mainland_recv, 7, "三组计数照旧可用");
        assert_eq!(loaded.evidence.blocked_total, 3);
        assert!(loaded.evidence.hosts.is_empty(), "没有逐目标日志 → hosts 空 Vec");
        assert_eq!(loaded.mode, "auto");

        // 二次打开：已是 v3，重复迁移必须无害（列已存在时不再 ALTER）。
        let conn = open_at(&path).expect("二次打开");
        drop(Db::ready(conn));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn record_then_load_roundtrip() {
        let temp = TempDb::new();
        let previous = temp.db.record_identity(&verdict(Some("global"), 7, 3)).expect("写身份");
        assert_eq!(previous, None, "首次判定没有上一次身份");

        let loaded = temp.db.load_identity().expect("读身份").expect("应有行");
        assert_eq!(loaded.identity.as_deref(), Some("global"));
        assert_eq!(loaded.evidence.blocked_recv, 3);
        assert_eq!(loaded.mode, "auto");
        // 逐目标明细按写入顺序原样读回（含 None RTT）。
        assert_eq!(loaded.evidence.hosts, sample_hosts());

        let changes = temp.db.identity_changes(10).expect("读变更");
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].1, None, "首次判定 from_identity 为 NULL");
        assert_eq!(changes[0].2, "global");

        // 历史只留计数，不许塞 hosts。
        let change_evidence: String = temp
            .db
            .with_conn(|conn| {
                conn.query_row("SELECT evidence_json FROM identity_changes LIMIT 1", [], |row| {
                    row.get(0)
                })
            })
            .expect("读历史证据");
        assert!(!change_evidence.contains("hosts"), "identity_changes 不该存逐目标明细：{change_evidence}");
        assert!(change_evidence.contains("\"blocked_recv\":3"), "仍要带三组计数：{change_evidence}");

        // 单行表里的证据是**整份** IdentityEvidence（含 hosts）。
        let state_evidence: String = temp
            .db
            .with_conn(|conn| {
                conn.query_row("SELECT evidence_json FROM identity_state WHERE id = 1", [], |row| {
                    row.get(0)
                })
            })
            .expect("读单行表证据");
        assert!(state_evidence.contains("\"hosts\":["), "单行表必须存逐目标明细：{state_evidence}");
        assert!(state_evidence.contains("\"rtt_ms\":null"), "不回包的目标 RTT 必须是 null：{state_evidence}");
    }

    #[test]
    fn same_identity_does_not_append_change() {
        let temp = TempDb::new();
        temp.db.record_identity(&verdict(Some("mainland"), 7, 0)).expect("第一次");
        temp.db.record_identity(&verdict(Some("mainland"), 7, 0)).expect("第二次");
        let changes = temp.db.identity_changes(10).expect("读变更");
        assert_eq!(changes.len(), 1, "身份没变就不该追加变更行");
    }

    #[test]
    fn pending_identity_is_null_and_returns_previous() {
        let temp = TempDb::new();
        temp.db.record_identity(&verdict(Some("global"), 7, 2)).expect("先判全球");
        let previous = temp.db.record_identity(&verdict(None, 3, 0)).expect("再判待定");
        assert_eq!(previous.as_deref(), Some("global"), "返回值是上一次身份");
        let loaded = temp.db.load_identity().expect("读身份").expect("应有行");
        assert!(loaded.identity.is_none(), "待定在库里存 pending，读出来必须是 None");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::{ErrorTag, SummaryTag};

    /// 每个用例一个独立临时库，结束自行删除，避免污染用户目录与仓库。
    struct TempDb {
        dir: std::path::PathBuf,
        db: Db,
    }

    impl TempDb {
        fn new(tag: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let dir = std::env::temp_dir().join(format!(
                "nqc-w2-db-{tag}-{}-{nanos}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).expect("创建临时目录");
            let conn = open_at(&dir.join(DB_FILE_NAME)).expect("建库");
            Self {
                dir,
                db: Db::ready(conn),
            }
        }
    }

    impl Drop for TempDb {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn sample_summary(run_id: &str) -> RunSummary {
        RunSummary {
            event_type: SummaryTag::Summary,
            schema_version: Some(SCHEMA_VERSION),
            run_id: run_id.to_string(),
            target: "example.com".to_string(),
            protocol: ProbeProtocol::Icmp,
            status: RunStatus::Completed,
            created_at: now_epoch_ms(),
            started_at: Some(1_797_645_600_000),
            finished_at: Some(1_797_645_660_000),
            min_ms: Some(23.41),
            avg_ms: Some(24.14),
            p95_ms: Some(24.87),
            loss_rate: 0.25,
            samples_sent: 4,
            samples_recv: 3,
            error: None,
        }
    }

    fn sample_tick(run_id: &str, seq: i64, status: ProbeStatus, rtt: Option<f64>) -> TickEvent {
        TickEvent {
            event_type: TickTag::Tick,
            schema_version: Some(SCHEMA_VERSION),
            run_id: run_id.to_string(),
            timestamp: 1_797_645_600_000 + seq,
            target: "example.com".to_string(),
            protocol: ProbeProtocol::Icmp,
            status,
            rtt_ms: rtt,
            ttl: if status == ProbeStatus::Ok { Some(54) } else { None },
        }
    }

    #[test]
    fn schema_migration_creates_tables_and_sets_user_version() {
        let temp = TempDb::new("migrate");
        let version = temp
            .db
            .with_conn(|conn| conn.query_row("PRAGMA user_version", [], |row| row.get::<_, i32>(0)))
            .expect("读 user_version");
        assert_eq!(version, DB_SCHEMA_VERSION);
        let tables = temp
            .db
            .with_conn(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT name FROM sqlite_master WHERE type='table' ORDER BY name",
                )?;
                let names = stmt
                    .query_map([], |row| row.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(names)
            })
            .expect("读表名");
        assert!(tables.contains(&"runs".to_string()), "缺 runs 表：{tables:?}");
        assert!(tables.contains(&"ticks".to_string()), "缺 ticks 表：{tables:?}");
    }

    #[test]
    fn summary_and_ticks_round_trip_keeps_timeout_rtt_null() {
        let temp = TempDb::new("roundtrip");
        let run_id = "3f2b1f7e-9c4d-4a86-9b1e-0d5c7a2f4b31";
        temp.db.insert_summary(&sample_summary(run_id)).expect("写 summary");
        let ticks = vec![
            sample_tick(run_id, 0, ProbeStatus::Ok, Some(23.41)),
            sample_tick(run_id, 1000, ProbeStatus::Ok, Some(24.87)),
            sample_tick(run_id, 2000, ProbeStatus::Timeout, None),
        ];
        temp.db.insert_ticks(&ticks).expect("写 ticks");

        let page = temp.db.query_runs(1, 20).expect("查 runs");
        assert_eq!(page.total, 1);
        assert_eq!(page.items.len(), 1);
        let row = &page.items[0];
        assert_eq!(row.run_id, run_id);
        assert_eq!(row.status, RunStatus::Completed);
        assert_eq!(row.samples_sent, 4);
        assert!(row.error.is_none());

        let fetched = temp.db.query_run_ticks(run_id, "example.com").expect("查 ticks");
        assert_eq!(fetched.len(), 3);
        assert_eq!(fetched[0].status, ProbeStatus::Ok);
        assert_eq!(fetched[0].rtt_ms, Some(23.41));
        assert_eq!(fetched[2].status, ProbeStatus::Timeout);
        assert!(
            fetched[2].rtt_ms.is_none(),
            "超时行的 rtt_ms 读出必须是 NULL，而不是 0.0"
        );
        assert!(fetched[2].ttl.is_none());
    }

    #[test]
    fn insert_summary_is_idempotent_on_conflict() {
        let temp = TempDb::new("idempotent");
        let run_id = "dup-run";
        let mut summary = sample_summary(run_id);
        temp.db.insert_summary(&summary).expect("第一次写");
        summary.samples_recv = 1;
        summary.loss_rate = 0.75;
        temp.db.insert_summary(&summary).expect("第二次写（应覆盖）");
        let page = temp.db.query_runs(1, 20).expect("查 runs");
        assert_eq!(page.total, 1, "同一 (run_id, target) 不得产生两行");
        assert_eq!(page.items[0].samples_recv, 1);
        assert_eq!(page.items[0].loss_rate, 0.75);
    }

    #[test]
    fn tick_write_forces_null_rtt_for_non_ok_status() {
        let temp = TempDb::new("force-null");
        let run_id = "force-null-run";
        // 故意构造一个“超时却带 rtt=0.0”的脏样本，落库时必须被纠正成 NULL。
        let dirty = sample_tick(run_id, 0, ProbeStatus::Timeout, Some(0.0));
        temp.db.insert_ticks(&[dirty]).expect("写脏样本");
        let fetched = temp.db.query_run_ticks(run_id, "example.com").expect("查 ticks");
        assert_eq!(fetched.len(), 1);
        assert!(
            fetched[0].rtt_ms.is_none(),
            "非 ok 状态即使上游填了 0.0 也必须落 NULL"
        );
    }

    #[test]
    fn failed_summary_keeps_error_json() {
        let temp = TempDb::new("failed");
        let run_id = "failed-run";
        let mut summary = sample_summary(run_id);
        summary.target = "no-such-host.example".to_string();
        summary.status = RunStatus::Failed;
        summary.started_at = None;
        summary.min_ms = None;
        summary.avg_ms = None;
        summary.p95_ms = None;
        summary.loss_rate = 0.0;
        summary.samples_sent = 0;
        summary.samples_recv = 0;
        summary.error = Some(ProbeError {
            event_type: ErrorTag::Error,
            schema_version: Some(SCHEMA_VERSION),
            run_id: Some(run_id.to_string()),
            timestamp: 1_797_645_600_003,
            target: Some("no-such-host.example".to_string()),
            code: "DNS_RESOLVE_FAILED".to_string(),
            message: "lookup no-such-host.example: no such host".to_string(),
            recoverable: true,
        });
        temp.db.insert_summary(&summary).expect("写 failed summary");
        let page = temp.db.query_runs(1, 20).expect("查 runs");
        let row = &page.items[0];
        assert_eq!(row.status, RunStatus::Failed);
        let error = row.error.as_ref().expect("failed 行必须带 error");
        assert_eq!(error.code, "DNS_RESOLVE_FAILED");
        assert!(error.recoverable);
    }

    #[test]
    fn pagination_clamps_page_size_and_defaults_page() {
        let temp = TempDb::new("paging");
        for index in 0..3 {
            let mut summary = sample_summary(&format!("page-run-{index}"));
            summary.target = format!("host{index}.example");
            summary.created_at = 1_797_645_600_000 + i64::from(index);
            temp.db.insert_summary(&summary).expect("写 summary");
        }
        let page1 = temp.db.query_runs(0, 0).expect("默认分页");
        assert_eq!(page1.total, 3);
        assert_eq!(page1.items.len(), 3);
        assert_eq!(
            page1.items[0].target, "host2.example",
            "created_at DESC，最新在前"
        );
        let page2 = temp.db.query_runs(2, 2).expect("第二页");
        assert_eq!(page2.items.len(), 1);
        let huge = temp.db.query_runs(1, 10_000).expect("page_size 越界钳制");
        assert_eq!(huge.items.len(), 3, "page_size 上限 100 只影响上限，不报错");
    }

    #[test]
    fn cleanup_zero_days_clears_both_tables() {
        let temp = TempDb::new("cleanup");
        let run_id = "cleanup-run";
        temp.db.insert_summary(&sample_summary(run_id)).expect("写 summary");
        temp.db
            .insert_ticks(&[sample_tick(run_id, 0, ProbeStatus::Ok, Some(1.5))])
            .expect("写 ticks");
        let deleted = temp.db.cleanup(0, 1000).expect("清理");
        assert_eq!(deleted, 1);
        let page = temp.db.query_runs(1, 20).expect("查 runs");
        assert_eq!(page.total, 0);
        let ticks = temp.db.query_run_ticks(run_id, "example.com").expect("查 ticks");
        assert!(ticks.is_empty(), "级联删除必须清掉 ticks");
    }

    #[test]
    fn cleanup_keeps_newest_max_runs() {
        let temp = TempDb::new("cleanup-max");
        for index in 0..4 {
            let mut summary = sample_summary(&format!("keep-run-{index}"));
            summary.created_at = 1_797_645_600_000 + i64::from(index) * 1000;
            temp.db.insert_summary(&summary).expect("写 summary");
        }
        let deleted = temp.db.cleanup(90, 2).expect("按条数清理");
        assert_eq!(deleted, 2);
        let page = temp.db.query_runs(1, 20).expect("查 runs");
        assert_eq!(page.total, 2);
        assert_eq!(page.items[0].run_id, "keep-run-3");
        assert_eq!(page.items[1].run_id, "keep-run-2");
    }

    /// R14-C：`clear_all` 在一个事务里清空 5 张采集表并回各自行数，`identity_state` 必须保留。
    #[test]
    fn clear_all_empties_history_but_keeps_identity_state() {
        let temp = TempDb::new("clear-all");
        let run_id = "clear-all-run";
        temp.db.insert_summary(&sample_summary(run_id)).expect("写 summary");
        temp.db
            .insert_ticks(&[
                sample_tick(run_id, 0, ProbeStatus::Ok, Some(1.5)),
                sample_tick(run_id, 1000, ProbeStatus::Timeout, None),
            ])
            .expect("写 ticks");
        temp.db
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO targets (host, display_name, region, first_seen_at, last_seen_at) \
                     VALUES ('example.com', '示例', 'mainland', 1797645600000, 1797645600000)",
                    [],
                )?;
                conn.execute(
                    "INSERT INTO minute_records (host, minute_start, first_packet_at, sent, recv, \
                       success_rate, rtt_min, rtt_avg, rtt_p95, identity) \
                     VALUES ('example.com', 1797645600000, 1797645600000, 2, 1, 0.5, 1.5, 1.5, 1.5, \
                       'mainland')",
                    [],
                )?;
                conn.execute(
                    "INSERT INTO identity_changes (changed_at, from_identity, to_identity, \
                       evidence_json) VALUES (1797645600000, NULL, 'mainland', '{}')",
                    [],
                )?;
                conn.execute(
                    "INSERT INTO identity_state (id, identity, decided_at, mainland_recv, \
                       mainland_total, overseas_recv, overseas_total, blocked_recv, blocked_total, \
                       mode, evidence_json) \
                     VALUES (1, 'mainland', 1797645600000, 7, 7, 3, 3, 0, 3, 'auto', NULL)",
                    [],
                )?;
                Ok(())
            })
            .expect("造 5 张表的行 + 一条身份证状态");

        let before = temp.db.load_identity().expect("清库前读身份").expect("应有身份行");
        assert_eq!(before.identity.as_deref(), Some("mainland"));

        let result = temp.db.clear_all().expect("清空全部");
        assert_eq!(
            result,
            ClearAllResult {
                minute_records: 1,
                runs: 1,
                ticks: 2,
                targets: 1,
                identity_changes: 1,
            },
            "返回的计数必须是各表真实删除行数"
        );

        let counts = temp
            .db
            .with_conn(|conn| {
                let mut out = [0i64; 5];
                for (index, table) in ["ticks", "minute_records", "targets", "identity_changes", "runs"]
                    .iter()
                    .enumerate()
                {
                    out[index] =
                        conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                            row.get(0)
                        })?;
                }
                Ok(out)
            })
            .expect("数行");
        assert_eq!(counts, [0, 0, 0, 0, 0], "五张采集表都必须清空：{counts:?}");

        let after = temp.db.load_identity().expect("清库后读身份").expect("identity_state 必须保留");
        assert_eq!(after.identity.as_deref(), Some("mainland"), "身份结论不能被清掉");
        assert_eq!(after.evidence.mainland_recv, 7, "三组计数照旧");
        assert_eq!(after.mode, "auto");
    }

    /// R14-C：空库调 `clear_all` 全 0，不报错（幂等，重复点按钮安全）。
    #[test]
    fn clear_all_on_empty_db_returns_zeros() {
        let temp = TempDb::new("clear-all-empty");
        let result = temp.db.clear_all().expect("空库清空不报错");
        assert_eq!(result, ClearAllResult::default(), "空库各表行数都是 0");
        assert!(temp.db.load_identity().expect("读身份").is_none(), "从未判定仍是 None");
    }
}
