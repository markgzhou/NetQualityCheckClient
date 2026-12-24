//! 常驻采集进程登记表 `MonitorRegistry`（tech-spec §3.2.2 常驻采集契约）。
//!
//! 一个目标 = 一个常驻 `netprobe -t` 进程。本模块负责：
//! - 逐个 spawn 并登记 `host → { pid, run_id, child, 读线程 }`
//! - 复用 `sidecar::parse_line`：`tick` → `monitor:tick`，`summary` 一律忽略
//! - **逐包进 `Aggregator`**：跨分钟结算成 `MinuteRecord` → 落 `minute_records` + 发 `monitor:minute`
//! - 单目标失败不影响其他：spawn 失败 / 崩溃重试 3 次耗尽 / 致命码 → 标 `degraded`
//! - `pause` / `resume` / `stop` / `set_targets`：结束或重建进程树，幂等
//! - 退出回收：`stop()` 与 `shutdown_all()` 都杀进程树，不残留 `netprobe.exe`
//! - 进程总数上限 20，超限 `PARAM_INVALID`（message 带当前数与上限）
//! - 断流自动重连（R22）：目标成片降级且可能是网络问题时，**只留一个**恢复线程每 3 s 探
//!   `8.8.8.8` / `223.5.5.5`，连续 2 轮成功即重新 spawn 全部目标；探测不进任何统计
//!
//! **身份**：本模块不认识"网络身份"业务，只保存一个字符串快照写进 `minute_records.identity`
//! （R3 固定 `pending`，R5 由身份模块 `set_identity_snapshot` 覆盖）。

use crate::aggregate::{nearest_rank_owned, Aggregator, HostWindow, Window};
use crate::contract::{
    now_epoch_ms, Bucket, DegradedTarget, MinuteRecord, MonitorConfig, MonitorHandle, MonitorState,
    ProbeError, TargetStat, TickEvent, TimeoutRuns, WindowStats,
};
use crate::db::Db;
use crate::sidecar;
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

/// 前端监听的事件名（tech-spec §3.2.2 四；名字带冒号前缀，与 `probe:*` 并列）。
pub const EVENT_MONITOR_TICK: &str = "monitor:tick";
pub const EVENT_MONITOR_MINUTE: &str = "monitor:minute";
pub const EVENT_MONITOR_STATE: &str = "monitor:state";

/// 身份快照的未判定占位值（R5 身份模块接管后会被覆盖）。
pub const IDENTITY_PENDING: &str = "pending";

/// 合并统计在 `TargetStat.host` 上的占位名。
const TOTAL_HOST: &str = "total";

/// 进程总数上限（tech-spec §3.2.2 一：内置 14 个目标，上限 20）。
pub const MAX_PROCESSES: usize = 20;

/// 崩溃退避序列（tech-spec §3.2.2 一：1s / 2s / 5s，最多 3 次）。
const DEFAULT_BACKOFF: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
];

// 断流自动重连（R22，tech-spec §3.2.2 三之四）。全部是初值，待实测校准。

/// 断流自动重连：探测节奏（用户口径：每 3 秒一次）。
const RECOVERY_INTERVAL: Duration = Duration::from_secs(3);
/// 断流自动重连：单次探测超时（ms）。
const RECOVERY_TIMEOUT_MS: u32 = 2000;
/// 断流自动重连：连续多少轮成功才判"网络已恢复"。
const RECOVERY_CONFIRM_ROUNDS: u32 = 2;
/// 断流自动重连：探测目标（任一成功即算该轮成功；只用 8.8.8.8 会在"境外被封、境内正常"的网上永不恢复）。
const RECOVERY_HOSTS: [&str; 2] = ["8.8.8.8", "223.5.5.5"];
/// 触发自动重连的最小降级目标数（与前端"≥3 个目标数据中断"同一门槛）。
const RECOVERY_MIN_DEGRADED: usize = 3;
/// 只有这些错误码才认为"可能是网络问题"，值得重连；权限/参数类错误重试也没用。
const RECOVERY_ELIGIBLE_CODES: [&str; 3] = [
    "SIDECAR_CRASHED",
    "DNS_RESOLVE_FAILED",
    "SIDECAR_SPAWN_FAILED",
];

/// 停进程后等待其退出的上限（与 run 路径的 `SHUTDOWN_WAIT` 同口径）。
const DRAIN_WAIT: Duration = Duration::from_secs(2);

// ---------------------------------------------------------------------------
// 1) 事件发射抽象：生产走 `AppHandle`，测试用收集器，保证核心逻辑可离线单测
// ---------------------------------------------------------------------------

pub(crate) trait MonitorEvents: Send + Sync {
    fn emit_tick(&self, tick: &TickEvent);
    fn emit_minute(&self, record: &MinuteRecord);
    fn emit_error(&self, error: &ProbeError);
    fn emit_state(&self, state: &MonitorState);
}

struct AppEmitter {
    app: AppHandle,
}

impl AppEmitter {
    /// 主窗口可见才发事件：隐藏到托盘时 WebView2 不收消息，emit 必失败，
    /// 每包刷一行 stderr 只是噪音。隐藏期间丢的包由前端 1 Hz 窗口统计查询自愈
    /// （`useMonitorData` 的 1 Hz `queryWindowStats`），不靠 tick 补历史。
    ///
    /// 每次调用都重新读一次可见性，**不缓存**：缓存会让「隐藏 → 显示」那一次读不到新状态，
    /// 隐藏期间该发的补发不出去、显示后又要等下一次判定才能恢复。
    fn visible(&self) -> bool {
        self.app
            .get_webview_window("main")
            .and_then(|w| w.is_visible().ok())
            .unwrap_or(true) // 读不到状态时按"可见"处理，不要静默丢事件
    }
}

impl MonitorEvents for AppEmitter {
    fn emit_tick(&self, tick: &TickEvent) {
        if !self.visible() {
            return;
        }
        if let Err(err) = self.app.emit(EVENT_MONITOR_TICK, tick) {
            eprintln!("[monitor] 发送 monitor:tick 失败：{err}");
        }
    }

    fn emit_minute(&self, record: &MinuteRecord) {
        if !self.visible() {
            return;
        }
        if let Err(err) = self.app.emit(EVENT_MONITOR_MINUTE, record) {
            eprintln!("[monitor] 发送 monitor:minute 失败：{err}");
        }
    }

    fn emit_error(&self, error: &ProbeError) {
        if !self.visible() {
            return;
        }
        if let Err(err) = self.app.emit(sidecar::EVENT_ERROR, error) {
            eprintln!("[monitor] 发送 probe:error 失败：{err}");
        }
    }

    fn emit_state(&self, state: &MonitorState) {
        if !self.visible() {
            return;
        }
        if let Err(err) = self.app.emit(EVENT_MONITOR_STATE, state) {
            eprintln!("[monitor] 发送 monitor:state 失败：{err}");
        }
    }
}

// ---------------------------------------------------------------------------
// 2) 纯函数层：命令行拼装（可单测）
// ---------------------------------------------------------------------------

/// 拼常驻采集命令行（tech-spec §3.2.2 一：`-t` 连续，`-w` / `-l` / `--interval` 取 config）。
///
/// 每个进程只有 `<host>` 与 `<run_id>` 不同；`interval_ms` / `timeout_ms` / `size`
/// 来自同一份 `MonitorConfig`（默认值 **500** / 4000 / 32 与契约固定命令行逐字一致；
/// v2 起 `--interval` 从 1000 收紧到 500，内核自身默认仍是 1000，只由这里显式覆盖）。
pub fn build_monitor_args(config: &MonitorConfig, host: &str, run_id: &str) -> Vec<String> {
    vec![
        "--target".to_string(),
        host.to_string(),
        "--format".to_string(),
        "ndjson".to_string(),
        "--mode".to_string(),
        "icmp".to_string(),
        "-t".to_string(),
        "--interval".to_string(),
        config.interval_ms.to_string(),
        "-w".to_string(),
        config.timeout_ms.to_string(),
        "-l".to_string(),
        config.size.to_string(),
        "--run-id".to_string(),
        run_id.to_string(),
    ]
}

/// 校验目标列表：非空、无空串、不超过上限；返回 trim 后的列表。
fn validate_targets(targets: &[String], limit: usize) -> Result<Vec<String>, ProbeError> {
    if targets.is_empty() {
        return Err(ProbeError::new_local(
            "PARAM_INVALID",
            "目标列表为空",
            true,
        ));
    }
    if targets.len() > limit {
        return Err(ProbeError::new_local(
            "PARAM_INVALID",
            format!("目标数 {} 超过上限 {limit}", targets.len()),
            true,
        ));
    }
    let mut trimmed = Vec::with_capacity(targets.len());
    for target in targets {
        let host = target.trim().to_string();
        if host.is_empty() {
            return Err(ProbeError::new_local(
                "PARAM_INVALID",
                "目标列表包含空目标",
                true,
            ));
        }
        trimmed.push(host);
    }
    Ok(trimmed)
}

// ---------------------------------------------------------------------------
// 2b) 断流自动重连（R22）：纯函数层（可单测）
// ---------------------------------------------------------------------------

/// 是否该进入自动重连：降级目标 ≥ 3 个，且其中至少一个属于"可能是网络问题"的错误码。
///
/// 入参是 `(code, host)`；**只看 `code`**。`code` 为空串（降级了但没登记原因，理论上不该出现）
/// 不算资格——宁可不动，也不要为"参数错误 / 解析失败"这种重试无用的降级起探测线程。
fn should_start_recovery(degraded: &[(String, String)]) -> bool {
    degraded.len() >= RECOVERY_MIN_DEGRADED
        && degraded
            .iter()
            .any(|(code, _host)| RECOVERY_ELIGIBLE_CODES.contains(&code.as_str()))
}

/// 连续成功计数推进：成功 +1，失败清零（供恢复确认用）。
fn advance_confirm(success: bool, confirmed: u32) -> u32 {
    if success {
        confirmed.saturating_add(1)
    } else {
        0
    }
}

/// 单发探测命令行（`--count 1`、`--timeout 2000`，**不传 `-t`**，路径固定为 netprobe 单发模式）。
///
/// 与 `build_monitor_args` 的区别是这里的探测**只是一次性 `-n 1`**：不连续、不进统计。
/// `--run-id` 每发一个唯一值（内核按 run 记账，重发同一个 id 会被当成同一轮）。
fn recovery_args(host: &str, timeout_ms: u32) -> Vec<String> {
    vec![
        "--target".to_string(),
        host.to_string(),
        "--format".to_string(),
        "ndjson".to_string(),
        "--mode".to_string(),
        "icmp".to_string(),
        "-n".to_string(),
        "1".to_string(),
        "-w".to_string(),
        timeout_ms.to_string(),
        "-l".to_string(),
        "32".to_string(),
        "--run-id".to_string(),
        format!("recovery-{}-{host}", uuid::Uuid::new_v4()),
    ]
}

// ---------------------------------------------------------------------------
// 3) 进程层：登记项 / 会话 / 读线程生命周期
// ---------------------------------------------------------------------------

/// 单个目标的运行登记项（`host → { pid, run_id, child, 读线程 }`）。
struct TargetEntry {
    host: String,
    run_id: Mutex<String>,
    pid: AtomicU32,
    child: Mutex<Option<Child>>,
    /// 主动停止标记（pause / stop / set_targets 移除 / 退出），置位后读线程不重启。
    stop: AtomicBool,
    /// 单目标降级标记（spawn 失败 / 崩溃重试耗尽 / 致命码）。
    degraded: AtomicBool,
    /// 降级详情（`code` + `reason`），供 `MonitorState.degraded` 上报。
    degrade_info: Mutex<Option<DegradedTarget>>,
    /// 内核 stderr 里读到的**致命码**（如 DNS 解析失败）：一旦有值就不重启，直接降级。
    fatal: Mutex<Option<(String, String)>>,
    thread: Mutex<Option<JoinHandle<()>>>,
    /// 串行化「spawn + 登记 pid/child」与「stop 读 pid + 杀进程」两个临界区，
    /// 消除 stop 读到 pid=0 而漏杀一个 `-t` 常驻进程、进而让读线程永久阻塞的竞态。
    spawn_lock: Mutex<()>,
}

impl TargetEntry {
    fn new(host: String) -> Self {
        Self {
            host,
            run_id: Mutex::new(uuid::Uuid::new_v4().to_string()),
            pid: AtomicU32::new(0),
            child: Mutex::new(None),
            stop: AtomicBool::new(false),
            degraded: AtomicBool::new(false),
            degrade_info: Mutex::new(None),
            fatal: Mutex::new(None),
            thread: Mutex::new(None),
            spawn_lock: Mutex::new(()),
        }
    }

    fn run_id(&self) -> String {
        self.run_id.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// 崩溃重启前换新 UUID（tech-spec §3.2.2 一：重启该进程换新 `--run-id`）。
    fn regenerate_run_id(&self) {
        let mut guard = self.run_id.lock().unwrap_or_else(|p| p.into_inner());
        *guard = uuid::Uuid::new_v4().to_string();
    }

    fn set_pid(&self, pid: u32) {
        self.pid.store(pid, Ordering::SeqCst);
    }

    fn pid(&self) -> u32 {
        self.pid.load(Ordering::SeqCst)
    }

    fn set_child(&self, child: Child) {
        *self.child.lock().unwrap_or_else(|p| p.into_inner()) = Some(child);
    }

    fn take_child(&self) -> Option<Child> {
        self.child.lock().unwrap_or_else(|p| p.into_inner()).take()
    }

    fn mark_degraded(&self, code: &str, reason: impl Into<String>) {
        self.degraded.store(true, Ordering::SeqCst);
        let mut guard = self.degrade_info.lock().unwrap_or_else(|p| p.into_inner());
        if guard.is_none() {
            *guard = Some(DegradedTarget {
                host: self.host.clone(),
                reason: truncate_reason(reason.into()),
                code: code.to_string(),
            });
        }
    }

    fn degrade_info(&self) -> Option<DegradedTarget> {
        self.degrade_info
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// 内核 stderr 报告了致命码：记下来，读完 stdout 后不再重启。
    fn set_fatal(&self, code: String, message: String) {
        let mut guard = self.fatal.lock().unwrap_or_else(|p| p.into_inner());
        if guard.is_none() {
            *guard = Some((code, message));
        }
    }

    fn take_fatal(&self) -> Option<(String, String)> {
        self.fatal.lock().unwrap_or_else(|p| p.into_inner()).take()
    }

    fn is_degraded(&self) -> bool {
        self.degraded.load(Ordering::SeqCst)
    }

    fn set_thread(&self, handle: JoinHandle<()>) {
        *self.thread.lock().unwrap_or_else(|p| p.into_inner()) = Some(handle);
    }

    fn take_thread(&self) -> Option<JoinHandle<()>> {
        self.thread.lock().unwrap_or_else(|p| p.into_inner()).take()
    }

    fn lock_spawn(&self) -> std::sync::MutexGuard<'_, ()> {
        self.spawn_lock.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// 置停止标记并杀当前进程树；与读线程的 spawn 临界区互斥，保证不会漏杀刚 spawn 的进程。
    fn stop_and_kill(&self) {
        let _spawn = self.lock_spawn();
        self.stop.store(true, Ordering::SeqCst);
        let pid = self.pid();
        if pid != 0 {
            if let Err(err) = sidecar::kill_tree(pid) {
                eprintln!("[monitor {}] 杀进程树 {} 失败：{err}", self.host, pid);
            }
        }
    }
}

/// 读线程的结局：`Stopped` 表示主动停止，`Degraded` 表示 spawn 失败或重试耗尽。
type SessionSlot = Arc<Mutex<Option<Session>>>;

struct Session {
    started_at: i64,
    paused: bool,
    targets: Vec<String>,
    exe: PathBuf,
    config: MonitorConfig,
    entries: HashMap<String, Arc<TargetEntry>>,
}

/// 会话级共享上下文：逐包聚合器 + 数据库 + 事件发射器 + 身份快照。
///
/// 读线程逐包 `ingest`，跨分钟时直接落库并发 `monitor:minute`；
/// 聚合器**跨暂停保留**（前端还能看 30 分钟图），`stop` 时清空。
struct MonitorCtx {
    agg: Mutex<Aggregator>,
    db: Db,
    emitter: Arc<dyn MonitorEvents>,
    identity: Mutex<String>,
    /// 每个目标最近一次 tick 的时间戳（epoch ms）；引擎只读用来算 `silent_ms`
    last_tick: Mutex<HashMap<String, i64>>,
}

impl MonitorCtx {
    fn identity_snapshot(&self) -> String {
        self.identity
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// 读线程每收到一条 tick 就盖一次时间戳。
    fn mark_tick(&self, host: &str, at: i64) {
        let mut guard = self.last_tick.lock().unwrap_or_else(|p| p.into_inner());
        guard.insert(host.to_string(), at);
    }

    /// 结算一条分钟记录：落库 → 上报；失败只报错不打断采集。
    fn persist_minute(&self, record: &MinuteRecord) {
        if let Err(err) = self.db.insert_minute_records(std::slice::from_ref(record)) {
            eprintln!(
                "[monitor {}] 分钟记录落库失败（{}）：{}",
                record.host, record.minute_start, err.message
            );
            self.emitter.emit_error(&err);
        }
        self.emitter.emit_minute(record);
    }
}

/// 内核 stderr 摘要截断到 200 字节以内（契约要求，避免前端状态条被塞爆）。
fn truncate_reason(mut reason: String) -> String {
    const LIMIT: usize = 200;
    if reason.len() > LIMIT {
        let mut cut = LIMIT;
        while cut > 0 && !reason.is_char_boundary(cut) {
            cut -= 1;
        }
        reason.truncate(cut);
        reason.push('…');
    }
    reason
}

fn lock_session(slot: &SessionSlot) -> std::sync::MutexGuard<'_, Option<Session>> {
    match slot.lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            eprintln!("[monitor] 会话锁曾被 panic 打断，恢复使用");
            poisoned.into_inner()
        }
    }
}

fn snapshot_state(slot: &SessionSlot) -> MonitorState {
    let guard = lock_session(slot);
    match guard.as_ref() {
        Some(session) => {
            // 目标顺序按 `session.targets`，保证前端列表顺序稳定。
            let mut degraded = Vec::new();
            for host in &session.targets {
                if let Some(entry) = session.entries.get(host) {
                    if entry.is_degraded() {
                        if let Some(info) = entry.degrade_info() {
                            degraded.push(info);
                        }
                    }
                }
            }
            MonitorState {
                running: !session.paused,
                paused: session.paused,
                started_at: Some(session.started_at),
                targets: session.targets.clone(),
                degraded,
            }
        }
        None => MonitorState {
            running: false,
            paused: false,
            started_at: None,
            targets: Vec::new(),
            degraded: Vec::new(),
        },
    }
}

fn emit_current_state(slot: &SessionSlot, emitter: &Arc<dyn MonitorEvents>) {
    let state = snapshot_state(slot);
    emitter.emit_state(&state);
}

fn probe_error(
    run_id: Option<&str>,
    target: Option<&str>,
    code: &str,
    message: String,
    recoverable: bool,
) -> ProbeError {
    let mut err = ProbeError::new_local(code, message, recoverable);
    err.run_id = run_id.map(str::to_string);
    err.target = target.map(str::to_string);
    err
}

/// 逐行读 stdout：`tick` → 聚合 → `monitor:tick`，跨分钟再落库 + `monitor:minute`；
/// `summary` 忽略，`error` / 非法行 → `probe:error`。
fn read_stdout(pipe: ChildStdout, ctx: &Arc<MonitorCtx>, host: &str, run_id: &str) {
    let reader = BufReader::new(pipe);
    for line in reader.lines() {
        let line = match line {
            Ok(line) => line,
            Err(err) => {
                let error = probe_error(
                    Some(run_id),
                    Some(host),
                    "STREAM_PARSE_FAILED",
                    format!("读取 stdout 失败：{err}"),
                    true,
                );
                ctx.emitter.emit_error(&error);
                return;
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        match sidecar::parse_line(&line) {
            sidecar::ParsedLine::Tick(tick) => {
                ctx.mark_tick(host, tick.timestamp);
                ctx.emitter.emit_tick(&tick);
                let identity = ctx.identity_snapshot();
                let settled = {
                    let mut agg = ctx.agg.lock().unwrap_or_else(|p| p.into_inner());
                    agg.ingest(host, tick.timestamp, tick.rtt_ms, &identity)
                };
                if let Some(record) = settled {
                    ctx.persist_minute(&record);
                }
            }
            // 进程退出时的收尾 summary 是半截数据，一律忽略，不入统计。
            sidecar::ParsedLine::Summary(_) => {}
            sidecar::ParsedLine::Error(error) => ctx.emitter.emit_error(&error),
            sidecar::ParsedLine::Hop => {}
            sidecar::ParsedLine::Invalid(reason) => {
                let error = probe_error(
                    Some(run_id),
                    Some(host),
                    "STREAM_PARSE_FAILED",
                    format!("NDJSON 行无法解析（已跳过）：{reason} | 原始行：{line}"),
                    true,
                );
                ctx.emitter.emit_error(&error);
            }
        }
    }
}

/// 排空 stderr，避免管道满阻塞子进程；致命 JSON 转 `probe:error` **并登记到该目标**，
/// 让读线程在进程退出后直接降级（不再白等 3 次退避重启）。
fn drain_stderr(
    pipe: ChildStderr,
    ctx: &Arc<MonitorCtx>,
    entry: &Arc<TargetEntry>,
    host: &str,
    run_id: &str,
) {
    let reader = BufReader::new(pipe);
    for line in reader.lines() {
        let line = match line {
            Ok(line) => line,
            Err(_) => return,
        };
        if line.trim().is_empty() {
            continue;
        }
        match sidecar::parse_stderr_fatal(&line) {
            Some((code, message)) => {
                entry.set_fatal(code.clone(), message.clone());
                let error = probe_error(Some(run_id), Some(host), &code, message, false);
                ctx.emitter.emit_error(&error);
            }
            None => eprintln!("[monitor {host}] {line}"),
        }
    }
}

/// 有界、可中断的睡眠；返回 `true` 表示期间被要求停止。
fn interruptible_sleep(duration: Duration, stop: &AtomicBool) -> bool {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        if stop.load(Ordering::SeqCst) {
            return true;
        }
        thread::sleep(Duration::from_millis(50));
    }
    false
}

// ---------------------------------------------------------------------------
// 3b) 断流自动重连（R22）：单发探测——不进统计、不发事件、不碰 last_tick
// ---------------------------------------------------------------------------

/// `summary` 行里只关心收包数。
///
/// 内核 schema 的判别字段是 `type`（`shared/protocol/ndjson.schema.json`）；
/// `kind` 只是别名兼容，免得解析口径跟 `identity.rs` 的宽松解析悄悄分叉。
#[derive(Deserialize)]
struct RecoverySummaryLine {
    #[serde(rename = "type", alias = "kind")]
    kind: String,
    #[serde(default)]
    samples_recv: u32,
}

/// stdout 里出现 `summary` 且 `samples_recv >= 1` → 这一发通了。
fn recovery_stdout_reached(stdout: &str) -> bool {
    stdout.lines().any(|line| {
        line.contains("\"summary\"")
            && serde_json::from_str::<RecoverySummaryLine>(line)
                .map(|parsed| parsed.kind == "summary" && parsed.samples_recv >= 1)
                .unwrap_or(false)
    })
}

/// 等子进程自己退出，最长 `limit`；超时 `kill()` 并返回 `None`。
///
/// **不能用 `output()`**：断网时内核可能卡在系统 DNS / ICMP 调用上很久不返回，
/// 一个永不返回的探测会把"唯一恢复线程"永久占住。
fn run_probe_with_timeout(mut child: Child, limit: Duration) -> Option<String> {
    // stdout 交给读线程收，主线程只负责 `try_wait` 轮询超时：两条路互不阻塞。
    let (tx, rx) = mpsc::channel::<String>();
    let reader = child.stdout.take().map(|pipe| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            if let Err(err) = BufReader::new(pipe).read_to_end(&mut buf) {
                eprintln!("[monitor] 读取重连探测 stdout 失败：{err}");
            }
            let _ = tx.send(String::from_utf8_lossy(&buf).into_owned());
        })
    });

    let deadline = Instant::now() + limit;
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    break;
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(err) => {
                eprintln!("[monitor] 等待重连探测进程失败：{err}");
                timed_out = true;
                break;
            }
        }
    }
    if timed_out {
        // 只 kill 父进程不够：`ping` 之类的孙进程会继续占着 stdout 管道，
        // 读线程得等它自己退出（实测能拖满整轮 ping）。这里按进程树收。
        let pid = child.id();
        if let Err(err) = sidecar::kill_tree(pid) {
            eprintln!("[monitor] 结束超时重连探测进程树 {pid} 失败：{err}");
        }
        if let Err(err) = child.kill() {
            eprintln!("[monitor] 结束超时重连探测进程失败：{err}");
        }
    }
    let _ = child.wait();

    // 读线程**有界**等待：管道万一还被没杀干净的孙进程占着，也不能把恢复线程挂在这里。
    let stdout = reader.and_then(|handle| match rx.recv_timeout(Duration::from_millis(500)) {
        Ok(text) => {
            let _ = handle.join();
            Some(text)
        }
        Err(_) => {
            drop(handle); // detach：读线程随管道 EOF 自行结束
            None
        }
    });
    if timed_out {
        None
    } else {
        stdout
    }
}

/// 一次单发探测：成功（收到 ≥1 个回包）返回 true。
///
/// **不进统计**：不写 ticks / minute_records，不发 monitor:tick / monitor:error，
/// 不动 Aggregator，也**不更新 MonitorCtx.last_tick**（否则静默判据会被自己的健康检查喂活）。
fn probe_reachable(exe: &Path, host: &str, timeout_ms: u32) -> bool {
    let args = recovery_args(host, timeout_ms);
    let mut command = Command::new(exe);
    command
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // 与 `sidecar::spawn_child` 同口径：断流期间每 3 秒弹一个黑窗，比断流本身还刺眼。
    crate::sidecar::hide_console(&mut command);
    let child = match command.spawn() {
        Ok(child) => child,
        Err(err) => {
            eprintln!("[monitor] 启动重连探测进程失败（{host}）：{err}");
            return false;
        }
    };
    // 自己兜一层超时：`-w` 管的是单包，进程可能还要多花时间做解析 / 退出。
    let limit = Duration::from_millis(u64::from(timeout_ms) + 3000);
    match run_probe_with_timeout(child, limit) {
        Some(stdout) => recovery_stdout_reached(&stdout),
        None => false,
    }
}

/// 单次 spawn 的结局：进程可能起成功、被 stop 拦下，或 spawn 失败。
enum SpawnOutcome {
    Started {
        stdout: Option<ChildStdout>,
        stderr: Option<ChildStderr>,
    },
    /// stop / pause / 退出已在 spawn 前置位，本轮不再起进程。
    Stopped,
    Failed(ProbeError),
}

/// 单个目标的生命周期：spawn → 读 stdout → 崩溃退避重启（1/2/5s，最多 3 次）→ degraded / 停止。
fn run_target_loop<S>(
    entry: Arc<TargetEntry>,
    config: MonitorConfig,
    session: SessionSlot,
    ctx: Arc<MonitorCtx>,
    backoff: Vec<Duration>,
    spawn: S,
) where
    S: Fn(&MonitorConfig, &str, &str) -> std::io::Result<Child>,
{
    let mut restarts: usize = 0;
    loop {
        let run_id = entry.run_id();
        let host = entry.host.clone();

        // 进入 spawn 临界区：与 stop / pause / set_targets 的「置 stop + 读 pid + 杀进程」互斥。
        // 关键点：先查 stop 再 spawn，并把 pid/child 的登记放在同一把锁里；否则 stop 可能在
        // spawn 与 set_pid 之间读到 pid=0，漏杀一个 `-t` 常驻进程，读线程会永久阻塞。
        let outcome = {
            let _spawn = entry.lock_spawn();
            if entry.stop.load(Ordering::SeqCst) {
                SpawnOutcome::Stopped
            } else {
                match spawn(&config, &host, &run_id) {
                    Ok(mut child) => {
                        let pid = child.id();
                        let stdout = child.stdout.take();
                        let stderr = child.stderr.take();
                        entry.set_pid(pid);
                        entry.set_child(child);
                        SpawnOutcome::Started { stdout, stderr }
                    }
                    Err(err) => SpawnOutcome::Failed(probe_error(
                        Some(&run_id),
                        Some(&host),
                        "SIDECAR_SPAWN_FAILED",
                        format!("启动 netprobe 失败：{err}"),
                        false,
                    )),
                }
            }
        }; // 此处已释放 spawn 锁；下面再碰 session 锁，避免锁序反转。

        let (stdout, stderr) = match outcome {
            SpawnOutcome::Stopped => return,
            SpawnOutcome::Failed(error) => {
                entry.mark_degraded(&error.code, error.message.clone());
                ctx.emitter.emit_error(&error);
                emit_current_state(&session, &ctx.emitter);
                trigger_recovery(&ctx.emitter);
                return;
            }
            SpawnOutcome::Started { stdout, stderr } => (stdout, stderr),
        };

        let stderr_thread = stderr.map(|pipe| {
            let ctx = ctx.clone();
            let entry = entry.clone();
            let host = host.clone();
            let run_id = run_id.clone();
            thread::spawn(move || drain_stderr(pipe, &ctx, &entry, &host, &run_id))
        });

        if let Some(pipe) = stdout {
            read_stdout(pipe, &ctx, &host, &run_id);
        } else {
            let error = probe_error(
                Some(&run_id),
                Some(&host),
                "STREAM_PARSE_FAILED",
                "stdout 不可用，无法读取 NDJSON".to_string(),
                true,
            );
            ctx.emitter.emit_error(&error);
        }

        if let Some(mut child) = entry.take_child() {
            match child.wait() {
                Ok(status) => eprintln!("[monitor {host}] 进程退出：{:?}", status.code()),
                Err(err) => eprintln!("[monitor {host}] 等待进程退出失败：{err}"),
            }
        }
        if let Some(handle) = stderr_thread {
            let _ = handle.join();
        }

        // 主动停止：不重启。
        if entry.stop.load(Ordering::SeqCst) {
            return;
        }

        // 内核报了致命码（DNS 解析失败等）：直接降级，不浪费 3 次退避（R2 决策 ③）。
        if let Some((code, message)) = entry.take_fatal() {
            entry.mark_degraded(&code, message);
            emit_current_state(&session, &ctx.emitter);
            trigger_recovery(&ctx.emitter);
            return;
        }

        // 崩溃：退避重启，最多 3 次；耗尽后标 degraded。
        if restarts >= backoff.len() {
            let error = probe_error(
                Some(&entry.run_id()),
                Some(&host),
                "SIDECAR_CRASHED",
                format!("连续探测进程异常退出，已重试 {restarts} 次，停止重试"),
                true,
            );
            entry.mark_degraded(&error.code, error.message.clone());
            ctx.emitter.emit_error(&error);
            emit_current_state(&session, &ctx.emitter);
            trigger_recovery(&ctx.emitter);
            return;
        }

        let delay = backoff[restarts];
        restarts += 1;
        if interruptible_sleep(delay, &entry.stop) {
            return;
        }
        entry.regenerate_run_id();
    }
}

fn spawn_target_thread(
    entry: Arc<TargetEntry>,
    config: MonitorConfig,
    session: SessionSlot,
    ctx: Arc<MonitorCtx>,
    backoff: Vec<Duration>,
    exe: PathBuf,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let spawn = move |cfg: &MonitorConfig, host: &str, run_id: &str| {
            let args = build_monitor_args(cfg, host, run_id);
            sidecar::spawn_child(&exe, &args)
        };
        run_target_loop(entry, config, session, ctx, backoff, spawn);
    })
}

/// 目标被标 `degraded` 之后的统一出口：请模块级登记表判断要不要进断流自动重连。
///
/// `run_target_loop` 是自由函数，手里的 `session` / `ctx` 都是模块级 registry 的克隆，
/// 所以这里走 `registry()` 同一入口即可。本地 `MonitorRegistry::new()` 只出现在单测里，
/// 那些用例的模块级 registry 没有会话，`ensure_recovery` 直接空转。
fn trigger_recovery(emitter: &Arc<dyn MonitorEvents>) {
    registry().ensure_recovery(emitter);
}


/// 有界等待所有进程树退出，并回收读线程句柄（不残留 `netprobe.exe`）。
fn join_and_drain(entries: Vec<Arc<TargetEntry>>) {
    let pids: Vec<u32> = entries
        .iter()
        .map(|entry| entry.pid())
        .filter(|pid| *pid != 0)
        .collect();
    for entry in &entries {
        if let Some(handle) = entry.take_thread() {
            let _ = handle.join();
        }
    }
    let deadline = Instant::now() + DRAIN_WAIT;
    while Instant::now() < deadline {
        if pids.iter().all(|pid| !sidecar::process_alive(*pid)) {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

// ---------------------------------------------------------------------------
// 3c) 断流自动重连（R22）：恢复线程（全局唯一）与恢复动作
// ---------------------------------------------------------------------------

/// 断流自动重连线程句柄；`stop` 置位后线程最多 50 ms 内从 `interruptible_sleep` 出来。
struct RecoveryHandle {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

/// 恢复动作：重新为**当前会话的全部目标** spawn 采集线程（照 `resume` 那段 spawn 写）。
///
/// 只换 `session.entries`：**不动** `session.paused`、不清窗口统计、不动 `last_tick`、不动
/// `started_at`。新 entry 的 `degraded` 天然是 `false`，所以旧降级标记随旧 entry 一起消失。
/// 旧条目先 `stop_and_kill()`：正常断流路径下它们已经降级退出，但"只有 3 个目标断、其余还活着"
/// 时若不先杀，覆盖 `entries` 会漏成孤儿 `netprobe -t` 进程。
fn respawn_all_targets(
    session: &SessionSlot,
    ctx_slot: &Arc<Mutex<Option<Arc<MonitorCtx>>>>,
    backoff: &[Duration],
    emitter: &Arc<dyn MonitorEvents>,
) -> bool {
    let mut retired: Vec<Arc<TargetEntry>> = Vec::new();
    {
        // 锁序与 `start` / `resume` 一致：先 session 后 ctx。
        let mut guard = lock_session(session);
        let Some(state) = guard.as_mut() else {
            return false;
        };
        if state.paused {
            return false;
        }
        let targets = state.targets.clone();
        let exe = state.exe.clone();
        let config = state.config.clone();
        let ctx = ctx_slot
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let Some(ctx) = ctx else {
            return false;
        };
        for host in &targets {
            if let Some(prev) = state.entries.remove(host) {
                prev.stop_and_kill();
                retired.push(prev);
            }
            let entry = Arc::new(TargetEntry::new(host.clone()));
            let handle = spawn_target_thread(
                entry.clone(),
                config.clone(),
                session.clone(),
                ctx.clone(),
                backoff.to_vec(),
                exe.clone(),
            );
            entry.set_thread(handle);
            state.entries.insert(host.clone(), entry);
        }
    } // 会话锁在这里释放，再回收旧进程树（`join_and_drain` 最多等 2 s）。
    join_and_drain(retired);
    emit_current_state(session, emitter);
    true
}

/// 恢复线程主体：每 `RECOVERY_INTERVAL` 探一轮，连续 `RECOVERY_CONFIRM_ROUNDS` 轮成功即恢复。
///
/// 退出条件（任一）：`stop` 被置位 / 会话不存在 / 会话 `paused` / 已恢复。退出前自清
/// `recovery` 字段，让 `ensure_recovery` 之后还能再起。
fn run_recovery(
    session: SessionSlot,
    ctx_slot: Arc<Mutex<Option<Arc<MonitorCtx>>>>,
    backoff: Vec<Duration>,
    emitter: Arc<dyn MonitorEvents>,
    recovery: Arc<Mutex<Option<RecoveryHandle>>>,
    stop: Arc<AtomicBool>,
) {
    let mut confirmed = 0u32;
    loop {
        if interruptible_sleep(RECOVERY_INTERVAL, &stop) {
            break;
        }
        // 每轮现读会话：不存在 / 已暂停（含 stop 把会话清掉）→ 立刻退出。
        // 探测最长 5 s，这段**不持**会话锁，否则 pause / stop 会被探测拖住。
        let exe = {
            let guard = lock_session(&session);
            match guard.as_ref() {
                Some(state) if !state.paused => state.exe.clone(),
                _ => break,
            }
        };
        // 本轮：先 8.8.8.8，失败再试 223.5.5.5；任一成功即该轮成功。
        let round_ok = RECOVERY_HOSTS
            .iter()
            .any(|host| probe_reachable(&exe, host, RECOVERY_TIMEOUT_MS));
        confirmed = advance_confirm(round_ok, confirmed);
        // 探测期间可能已经被 stop / pause：不要拿旧决定去动新会话。
        if stop.load(Ordering::SeqCst) {
            break;
        }
        if confirmed >= RECOVERY_CONFIRM_ROUNDS
            && respawn_all_targets(&session, &ctx_slot, &backoff, &emitter)
        {
            break;
        }
    }
    // 自清：只清自己这一份（已被 pause / stop 取走时这里看到的就是 `None`）。
    let mut guard = recovery.lock().unwrap_or_else(|p| p.into_inner());
    let mine = guard
        .as_ref()
        .map(|handle| Arc::ptr_eq(&handle.stop, &stop))
        .unwrap_or(false);
    if mine {
        let _ = guard.take();
    }
}

// ---------------------------------------------------------------------------
// 4) 注册表
// ---------------------------------------------------------------------------

pub(crate) struct MonitorRegistry {
    session: SessionSlot,
    backoff: Vec<Duration>,
    /// 会话级上下文（聚合器 / DB / 发射器）；`stop` 后仍保留 DB 与空聚合器，供 24h 查询。
    /// 用 `Arc<Mutex<..>>` 是为了让恢复线程拿到**同一个**槽（而不是一份快照）。
    ctx: Arc<Mutex<Option<Arc<MonitorCtx>>>>,
    /// 断流自动重连线程（全局唯一）；`Some` 表示当前正处于断流态在探测。
    /// 用 `Arc<Mutex<..>>` 是为了让恢复线程能自己把自己摘掉（`pause` / `stop` 也会摘）。
    recovery: Arc<Mutex<Option<RecoveryHandle>>>,
}

impl MonitorRegistry {
    fn new() -> Self {
        Self {
            session: Arc::new(Mutex::new(None)),
            backoff: DEFAULT_BACKOFF.to_vec(),
            ctx: Arc::new(Mutex::new(None)),
            recovery: Arc::new(Mutex::new(None)),
        }
    }

    fn ctx_slot(&self) -> std::sync::MutexGuard<'_, Option<Arc<MonitorCtx>>> {
        self.ctx.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn recovery_slot(&self) -> std::sync::MutexGuard<'_, Option<RecoveryHandle>> {
        self.recovery.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// 断流自动重连的触发点：降级目标 ≥3 且其中至少一个是"可能是网络问题"的错误码时起线程。
    ///
    /// 幂等：已有线程在跑就直接返回，**任何时刻最多一个**。必须在**不持**会话锁的地方调用
    /// （`run_target_loop` 的 `mark_degraded` 之后、`emit_current_state` 之后）。
    fn ensure_recovery(&self, emitter: &Arc<dyn MonitorEvents>) {
        if self.recovery_slot().is_some() {
            return;
        }
        let degraded = {
            let guard = lock_session(&self.session);
            let Some(state) = guard.as_ref() else {
                return;
            };
            state
                .entries
                .values()
                .filter(|entry| entry.is_degraded())
                .map(|entry| {
                    let code = entry
                        .degrade_info()
                        .map(|info| info.code)
                        .unwrap_or_default();
                    (code, entry.host.clone())
                })
                .collect::<Vec<(String, String)>>()
        };
        if !should_start_recovery(&degraded) {
            return;
        }
        let mut guard = self.recovery_slot();
        // 两个目标在同一瞬间降级时，两边都会走到这里：谁先拿到锁谁起线程。
        if guard.is_some() {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let session = self.session.clone();
        let ctx_slot = self.ctx.clone();
        let backoff = self.backoff.clone();
        let thread_emitter = emitter.clone();
        let recovery = self.recovery.clone();
        let thread_stop = stop.clone();
        let handle = thread::spawn(move || {
            run_recovery(
                session,
                ctx_slot,
                backoff,
                thread_emitter,
                recovery,
                thread_stop,
            )
        });
        *guard = Some(RecoveryHandle {
            stop,
            thread: Some(handle),
        });
        eprintln!(
            "[monitor] {} 个目标降级且可能是网络问题，进入断流自动重连（每 {} s 探一次 {} / {}）",
            degraded.len(),
            RECOVERY_INTERVAL.as_secs(),
            RECOVERY_HOSTS[0],
            RECOVERY_HOSTS[1]
        );
    }

    /// 停掉恢复线程（`pause` / `stop` / 退出 / 新会话）：置 `stop` 并摘掉句柄。
    ///
    /// join 交给后台（`JoinHandle` drop 即 detach）：`pause` / `stop` 不能被一轮 5 s 的
    /// 探测阻塞。线程自己在 50 ms 内从 `interruptible_sleep` 出来。
    fn stop_recovery(&self) {
        let handle = self.recovery_slot().take();
        if let Some(handle) = handle {
            handle.stop.store(true, Ordering::SeqCst);
            drop(handle.thread);
        }
    }

    fn start(
        &self,
        config: MonitorConfig,
        exe: PathBuf,
        db: Db,
        emitter: &Arc<dyn MonitorEvents>,
    ) -> Result<MonitorHandle, ProbeError> {
        let targets = validate_targets(&config.targets, MAX_PROCESSES)?;

        let ctx = Arc::new(MonitorCtx {
            agg: Mutex::new(Aggregator::new()),
            db,
            emitter: emitter.clone(),
            // 身份判定跑在会话之前（启动时就判），所以这里必须读模块级缓存，
            // 不能一律写 pending —— 否则第一分钟的记录永远是 pending。
            identity: Mutex::new(current_identity_snapshot()),
            last_tick: Mutex::new(HashMap::new()),
        });

        let mut guard = lock_session(&self.session);
        if guard.is_some() {
            return Err(ProbeError::new_local(
                "RUN_BUSY",
                "已有体检正在进行，请先停止当前监控会话",
                true,
            ));
        }
        // 起新会话前先摘掉可能残留的断流重连线程（它探到"网络恢复"会重新 spawn，
        // 不能让它把新会话刚起的进程再顶掉一次）。
        self.stop_recovery();

        let monitor_id = uuid::Uuid::new_v4().to_string();
        let started_at = now_epoch_ms();
        let session = Session {
            started_at,
            paused: false,
            targets: targets.clone(),
            exe: exe.clone(),
            config: config.clone(),
            entries: HashMap::new(),
        };
        // 先落地会话与上下文，再起线程：读线程 degrade / 落库时看到的才是同一份状态。
        *guard = Some(session);
        *self.ctx_slot() = Some(ctx.clone());

        {
            let session = guard.as_mut().expect("刚刚写入的会话");
            for host in &targets {
                let entry = Arc::new(TargetEntry::new(host.clone()));
                let handle = spawn_target_thread(
                    entry.clone(),
                    config.clone(),
                    self.session.clone(),
                    ctx.clone(),
                    self.backoff.clone(),
                    exe.clone(),
                );
                entry.set_thread(handle);
                session.entries.insert(host.clone(), entry);
            }
        }
        drop(guard);

        let state = MonitorState {
            running: true,
            paused: false,
            started_at: Some(started_at),
            targets: targets.clone(),
            degraded: Vec::new(),
        };
        emitter.emit_state(&state);

        Ok(MonitorHandle {
            monitor_id,
            started_at,
            targets,
        })
    }

    fn pause(&self, emitter: &Arc<dyn MonitorEvents>) -> Result<(), ProbeError> {
        // 断流态下 pause：先把恢复线程停掉，别让它继续每 3 s 探一次（也避免它探到"恢复"
        // 把刚被 pause 的目标又 spawn 回来）。
        self.stop_recovery();
        let entries = {
            let mut guard = lock_session(&self.session);
            let Some(session) = guard.as_mut() else {
                return Ok(());
            };
            if session.paused {
                return Ok(());
            }
            session.paused = true;
            let entries: Vec<Arc<TargetEntry>> =
                session.entries.drain().map(|(_, entry)| entry).collect();
            for entry in &entries {
                entry.stop_and_kill();
            }
            entries
        };
        join_and_drain(entries);
        // 暂停：未满一分钟的桶丢弃（不写收尾行），逐包保留供前端继续看图。
        if let Some(ctx) = self.ctx_slot().as_ref() {
            ctx.agg
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .discard_partial();
        }
        emit_current_state(&self.session, emitter);
        Ok(())
    }

    fn resume(&self, emitter: &Arc<dyn MonitorEvents>) -> Result<(), ProbeError> {
        // resume 自己会把全部目标 spawn 回来，恢复线程留着只会重复干活。
        self.stop_recovery();
        let mut guard = lock_session(&self.session);
        let Some(session) = guard.as_mut() else {
            return Ok(());
        };
        if !session.paused {
            return Ok(());
        }
        session.paused = false;
        let targets = session.targets.clone();
        let exe = session.exe.clone();
        let config = session.config.clone();
        let Some(ctx) = self.ctx_slot().clone() else {
            return Err(ProbeError::new_local(
                "RUN_BUSY",
                "监控会话上下文已丢失，请重新启动监控",
                true,
            ));
        };
        for host in &targets {
            let entry = Arc::new(TargetEntry::new(host.clone()));
            let handle = spawn_target_thread(
                entry.clone(),
                config.clone(),
                self.session.clone(),
                ctx.clone(),
                self.backoff.clone(),
                exe.clone(),
            );
            entry.set_thread(handle);
            session.entries.insert(host.clone(), entry);
        }
        drop(guard);
        emit_current_state(&self.session, emitter);
        Ok(())
    }

    fn stop(&self, emitter: &Arc<dyn MonitorEvents>) -> Result<(), ProbeError> {
        // 会话结束就不该再有探测流量：先停恢复线程，再杀进程树。
        self.stop_recovery();
        let entries = {
            let mut guard = lock_session(&self.session);
            let Some(session) = guard.as_mut() else {
                return Ok(());
            };
            let entries: Vec<Arc<TargetEntry>> =
                session.entries.drain().map(|(_, entry)| entry).collect();
            for entry in &entries {
                entry.stop_and_kill();
            }
            *guard = None;
            entries
        };
        join_and_drain(entries);
        // 停止：会话结束，逐包与未结算的桶一起丢弃（tech-spec §3.2.2 五：不写收尾行）。
        if let Some(ctx) = self.ctx_slot().as_ref() {
            ctx.agg.lock().unwrap_or_else(|p| p.into_inner()).reset();
        }
        emit_current_state(&self.session, emitter);
        Ok(())
    }

    fn set_targets(
        &self,
        hosts: Vec<String>,
        emitter: &Arc<dyn MonitorEvents>,
    ) -> Result<(), ProbeError> {
        let new_targets = validate_targets(&hosts, MAX_PROCESSES)?;

        let removed = {
            let mut guard = lock_session(&self.session);
            let Some(session) = guard.as_mut() else {
                return Ok(());
            };

            let old: HashSet<String> = session.targets.iter().cloned().collect();
            let new: HashSet<String> = new_targets.iter().cloned().collect();
            let to_remove: Vec<String> = old.difference(&new).cloned().collect();
            let to_add: Vec<String> = new.difference(&old).cloned().collect();

            let mut removed: Vec<Arc<TargetEntry>> = Vec::new();
            for host in &to_remove {
                if let Some(entry) = session.entries.remove(host) {
                    entry.stop_and_kill();
                    removed.push(entry);
                }
            }
            session.targets = new_targets;

            if !session.paused {
                let exe = session.exe.clone();
                let config = session.config.clone();
                let Some(ctx) = self.ctx_slot().clone() else {
                    return Err(ProbeError::new_local(
                        "RUN_BUSY",
                        "监控会话上下文已丢失，请重新启动监控",
                        true,
                    ));
                };
                for host in &to_add {
                    let entry = Arc::new(TargetEntry::new(host.clone()));
                    let handle = spawn_target_thread(
                        entry.clone(),
                        config.clone(),
                        self.session.clone(),
                        ctx.clone(),
                        self.backoff.clone(),
                        exe.clone(),
                    );
                    entry.set_thread(handle);
                    session.entries.insert(host.clone(), entry);
                }
            }
            removed
        };

        join_and_drain(removed);
        emit_current_state(&self.session, emitter);
        Ok(())
    }

    fn state(&self) -> MonitorState {
        snapshot_state(&self.session)
    }

    /// 身份模块（R5）调用：更新写进 `minute_records.identity` 的快照。
    #[allow(dead_code)]
    fn set_identity_snapshot(&self, identity: &str) {
        if let Some(ctx) = self.ctx_slot().as_ref() {
            let mut guard = ctx.identity.lock().unwrap_or_else(|p| p.into_inner());
            *guard = identity.to_string();
        }
    }
    /// 会话当前目标（无会话返回空）。
    fn targets(&self) -> Vec<String> {
        lock_session(&self.session)
            .as_ref()
            .map(|session| session.targets.clone())
            .unwrap_or_default()
    }

    /// 聚合器快照（查询用）；无会话时为 `None`。
    fn with_agg<T>(&self, f: impl FnOnce(&Aggregator) -> T) -> Option<T> {
        let guard = self.ctx_slot();
        let ctx = guard.as_ref()?;
        let agg = ctx.agg.lock().unwrap_or_else(|p| p.into_inner());
        Some(f(&agg))
    }

    /// 多目标里"最近一次 tick"离 `now` 的最小间隔；一个都没出过包 → `None`。
    ///
    /// tech-spec 三之三规则 4：采集未运行（暂停 / 已停止 / 无会话）一律 `None`，
    /// 否则停止后 `last_tick` 还留在 ctx 里，会算出一个越来越大的静默值。
    fn silent_ms(&self, hosts: &[String], now: i64) -> Option<u64> {
        // 先读会话状态再取 ctx：`set_targets` / `resume` 是"先 session 后 ctx"的顺序，
        // 这里反过来嵌套两把锁会成环，故分开取。
        let running = lock_session(&self.session)
            .as_ref()
            .map(|session| !session.paused)
            .unwrap_or(false);
        if !running {
            return None;
        }
        let guard = self.ctx_slot();
        let ctx = guard.as_ref()?;
        let latest = {
            let ticks = ctx.last_tick.lock().unwrap_or_else(|p| p.into_inner());
            hosts
                .iter()
                .filter_map(|host| ticks.get(host).copied())
                .max()
        };
        silent_from(latest, now)
    }

    fn shutdown_all(&self) {
        // 应用退出：恢复线程必须先停，否则它可能在窗口销毁后再 spawn 一批 `netprobe -t`。
        self.stop_recovery();
        let entries = {
            let mut guard = lock_session(&self.session);
            let Some(session) = guard.as_mut() else {
                return;
            };
            let entries: Vec<Arc<TargetEntry>> =
                session.entries.drain().map(|(_, entry)| entry).collect();
            for entry in &entries {
                entry.stop_and_kill();
            }
            *guard = None;
            entries
        };
        let pids: Vec<u32> = entries
            .iter()
            .map(|entry| entry.pid())
            .filter(|pid| *pid != 0)
            .collect();
        let deadline = Instant::now() + DRAIN_WAIT;
        while Instant::now() < deadline {
            if pids.iter().all(|pid| !sidecar::process_alive(*pid)) {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
    }
}

static REGISTRY: OnceLock<MonitorRegistry> = OnceLock::new();

/// 由"最近一次 tick 时间"算静默毫秒；时间戳在未来（时钟回拨）按 0 处理。
fn silent_from(last_tick: Option<i64>, now: i64) -> Option<u64> {
    last_tick.map(|t| (now - t).max(0) as u64)
}

fn registry() -> &'static MonitorRegistry {
    REGISTRY.get_or_init(MonitorRegistry::new)
}

// ---------------------------------------------------------------------------
// 5) 对外 API（commands.rs / lib.rs 调用）
// ---------------------------------------------------------------------------

pub(crate) fn start_monitor(
    config: MonitorConfig,
    app: AppHandle,
    db: Db,
) -> Result<MonitorHandle, ProbeError> {
    let exe = sidecar::resolve_sidecar_path(&app).ok_or_else(|| {
        ProbeError::new_local(
            "SIDECAR_SPAWN_FAILED",
            "未找到 netprobe 可执行文件（已查找 exe 同目录、resource_dir、binaries/）",
            false,
        )
    })?;
    let emitter: Arc<dyn MonitorEvents> = Arc::new(AppEmitter { app });
    registry().start(config, exe, db, &emitter)
}

pub(crate) fn pause_monitor(app: AppHandle) -> Result<(), ProbeError> {
    let emitter: Arc<dyn MonitorEvents> = Arc::new(AppEmitter { app });
    registry().pause(&emitter)
}

pub(crate) fn resume_monitor(app: AppHandle) -> Result<(), ProbeError> {
    let emitter: Arc<dyn MonitorEvents> = Arc::new(AppEmitter { app });
    registry().resume(&emitter)
}

pub(crate) fn stop_monitor(app: AppHandle) -> Result<(), ProbeError> {
    let emitter: Arc<dyn MonitorEvents> = Arc::new(AppEmitter { app });
    registry().stop(&emitter)
}

pub(crate) fn set_monitor_targets(
    hosts: Vec<String>,
    app: AppHandle,
) -> Result<(), ProbeError> {
    let emitter: Arc<dyn MonitorEvents> = Arc::new(AppEmitter { app });
    registry().set_targets(hosts, &emitter)
}

pub(crate) fn get_monitor_state() -> Result<MonitorState, ProbeError> {
    Ok(registry().state())
}

/// 清空内存聚合（清库后必须同步，否则 1 Hz 的 `window_stats` 会从内存读回旧数字）。
///
/// 返回是否清理了一个正在运行的会话；没有会话时返回 `false`（不算错）。
/// 只换掉 `agg`：**不结束任何进程、不动 `identity` 快照、不 `stop_monitor`**，
/// 采集会话继续按当前目标跑，只是从空聚合重新开始累计。
pub fn reset_stats() -> bool {
    let mut guard = registry().ctx_slot();
    let Some(ctx) = guard.as_mut() else {
        return false;
    };
    {
        let mut agg = ctx.agg.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        *agg = Aggregator::new();
    }
    true
}

/// 身份快照的模块级缓存：判定可能在会话建立**之前**就完成（启动时判定），
/// 那时 `ctx` 还不存在，不能把结果丢掉 —— 后面 `start` 建 ctx 时从这里取初值。
static LAST_IDENTITY: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// 当前身份快照：有判过就用判过的，没判过用 `pending`。
fn current_identity_snapshot() -> String {
    LAST_IDENTITY
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
        .unwrap_or_else(|| IDENTITY_PENDING.to_string())
}

/// 身份模块（R5）在判定完成后调用，把身份写进后续分钟记录的 `identity` 列。
pub(crate) fn set_identity_snapshot(identity: &str) {
    {
        let mut guard = LAST_IDENTITY
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some(identity.to_string());
    }
    registry().set_identity_snapshot(identity);
}

/// 目标列表去重（保序），空串剔除。
fn normalize_hosts(hosts: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(hosts.len());
    for host in hosts {
        let host = host.trim().to_string();
        if host.is_empty() || !seen.insert(host.clone()) {
            continue;
        }
        out.push(host);
    }
    out
}

/// `query_window_stats`：`hosts = Some(..)` 只算合并结果（`targets` 为空）。
///
/// 1m/10m/30m 优先用内存逐包（重启后退化为分钟记录，粒度 1 分钟）；24h 一律读分钟记录。
pub(crate) fn window_stats(
    window: Window,
    hosts: Option<Vec<String>>,
    db: &Db,
) -> Result<WindowStats, ProbeError> {
    let now = now_epoch_ms();
    let merged_only = hosts.is_some();
    let host_list = match hosts {
        Some(list) => normalize_hosts(list),
        None => registry().targets(),
    };

    let mut targets = Vec::new();
    if !merged_only {
        for host in &host_list {
            targets.push(host_stat(host, window, now, db)?);
        }
    }
    let total = merged_stat(&host_list, window, now, db)?;
    Ok(WindowStats { targets, total })
}

fn host_stat(
    host: &str,
    window: Window,
    now: i64,
    db: &Db,
) -> Result<TargetStat, ProbeError> {
    // 基线始终是"最近 24 小时的分钟级 rtt_p95 再取 P95"，与展示窗口无关。
    let baseline = db.baseline_p95_ms(host, now - 86_400_000)?;
    // 内存分支：窗口内有逐包才用，否则退到分钟记录（重启后 / 无会话）。
    let from_memory = if window.from_memory() {
        registry()
            .with_agg(|agg| agg.window_for(host, window, now))
            .filter(|hw| hw.sent > 0)
    } else {
        None
    };
    // 两条分支各自产出 `stat`，新鲜度字段在出口统一补一次（不在每个 return 里重复）。
    let mut stat = match from_memory {
        Some(hw) => {
            let runs = hw.runs;
            stat_from_window(host, &hw, baseline, Some(runs))
        }
        None => {
            let rows =
                db.query_minute_rows(&[host.to_string()], now - window.duration_ms(), now)?;
            stat_from_rows(host, &rows, baseline, None)
        }
    };
    stat.consecutive_fail = registry()
        .with_agg(|agg| agg.consecutive_fail(host))
        .unwrap_or(0);
    stat.silent_ms = registry().silent_ms(&[host.to_string()], now);
    Ok(stat)
}

fn merged_stat(
    hosts: &[String],
    window: Window,
    now: i64,
    db: &Db,
) -> Result<TargetStat, ProbeError> {
    if hosts.is_empty() {
        return Ok(empty_stat(TOTAL_HOST));
    }
    let from_memory = if window.from_memory() {
        registry()
            .with_agg(|agg| agg.merged_window(hosts, window, now))
            .filter(|hw| hw.sent > 0)
    } else {
        None
    };
    let mut stat = match from_memory {
        Some(hw) => {
            let runs = hw.runs;
            // 合并口径没有"一个目标"的基线，返回 None（前端退回方向兜底值）。
            stat_from_window(TOTAL_HOST, &hw, None, Some(runs))
        }
        None => {
            let rows = db.query_minute_rows(hosts, now - window.duration_ms(), now)?;
            stat_from_rows(TOTAL_HOST, &rows, None, None)
        }
    };
    stat.consecutive_fail = registry()
        .with_agg(|agg| agg.max_consecutive_fail(hosts))
        .unwrap_or(0);
    stat.silent_ms = registry().silent_ms(hosts, now);
    Ok(stat)
}

fn stat_from_window(
    host: &str,
    hw: &HostWindow,
    baseline: Option<f64>,
    runs: Option<TimeoutRuns>,
) -> TargetStat {
    if hw.sent == 0 {
        return TargetStat {
            host: host.to_string(),
            sent: 0,
            recv: 0,
            success_rate: None,
            rtt_p50: None,
            rtt_p95: None,
            baseline_p95_ms: baseline,
            timeout_runs: runs,
            // 新鲜度字段由 `host_stat` / `merged_stat` 出口统一补；这里只为通过编译。
            consecutive_fail: 0,
            silent_ms: None,
        };
    }
    TargetStat {
        host: host.to_string(),
        sent: hw.sent,
        recv: hw.recv,
        success_rate: hw.success_rate(),
        rtt_p50: nearest_rank_owned(hw.rtts.clone(), 0.5),
        rtt_p95: nearest_rank_owned(hw.rtts.clone(), 0.95),
        baseline_p95_ms: baseline,
        timeout_runs: runs,
        consecutive_fail: 0,
        silent_ms: None,
    }
}

/// 从分钟记录聚合。
///
/// 24h 无法还原逐包分布，分位用**近似**：`rtt_p50` 取各分钟 `rtt_avg` 的 P50，
/// `rtt_p95` 取各分钟 `rtt_p95` 的 P95（上限估计）。已在 tech-spec §3.2.2 三之二 记录。
fn stat_from_rows(
    host: &str,
    rows: &[MinuteRecord],
    baseline: Option<f64>,
    runs: Option<TimeoutRuns>,
) -> TargetStat {
    let sent: u64 = rows.iter().map(|row| u64::from(row.sent)).sum();
    let recv: u64 = rows.iter().map(|row| u64::from(row.recv)).sum();
    if sent == 0 {
        return TargetStat {
            host: host.to_string(),
            sent: 0,
            recv: 0,
            success_rate: None,
            rtt_p50: None,
            rtt_p95: None,
            baseline_p95_ms: baseline,
            timeout_runs: runs,
            consecutive_fail: 0,
            silent_ms: None,
        };
    }
    let mut p50_samples: Vec<f64> = rows.iter().filter_map(|row| row.rtt_avg).collect();
    let mut p95_samples: Vec<f64> = rows.iter().filter_map(|row| row.rtt_p95).collect();
    TargetStat {
        host: host.to_string(),
        sent,
        recv,
        success_rate: Some(recv as f64 / sent as f64),
        rtt_p50: crate::aggregate::nearest_rank(&mut p50_samples, 0.5),
        rtt_p95: crate::aggregate::nearest_rank(&mut p95_samples, 0.95),
        baseline_p95_ms: baseline,
        timeout_runs: runs,
        consecutive_fail: 0,
        silent_ms: None,
    }
}

fn empty_stat(host: &str) -> TargetStat {
    TargetStat {
        host: host.to_string(),
        sent: 0,
        recv: 0,
        success_rate: None,
        rtt_p50: None,
        rtt_p95: None,
        baseline_p95_ms: None,
        timeout_runs: None,
        consecutive_fail: 0,
        silent_ms: None,
    }
}

/// `query_timeline`：1m/10m/30m 出逐包分桶点，24h 出分钟点（`rtt_p50` 用分钟 `rtt_avg` 近似）。
pub(crate) fn timeline(host: &str, window: Window, db: &Db) -> Result<Vec<Bucket>, ProbeError> {
    let now = now_epoch_ms();
    let since = now - window.duration_ms();
    if window.from_memory() {
        if let Some(samples) = registry().with_agg(|agg| agg.samples_for(host, since, now)) {
            if !samples.is_empty() {
                return Ok(bucketize(&samples, window.bucket_ms()));
            }
        }
    }
    let rows = db.query_minute_records(host, since, now, 1440)?;
    let mut buckets: Vec<Bucket> = rows
        .iter()
        .map(|row| Bucket {
            t: row.minute_start,
            rtt_p50: row.rtt_avg,
            lost: row.sent.saturating_sub(row.recv),
            sent: row.sent,
        })
        .collect();
    buckets.sort_by_key(|bucket| bucket.t);
    Ok(buckets)
}

fn bucketize(samples: &[crate::aggregate::Sample], bucket_ms: i64) -> Vec<Bucket> {
    let mut grouped: BTreeMap<i64, (Vec<f64>, u32, u32)> = BTreeMap::new();
    for sample in samples {
        let slot = sample.t.div_euclid(bucket_ms) * bucket_ms;
        let entry = grouped.entry(slot).or_insert_with(|| (Vec::new(), 0, 0));
        entry.1 += 1;
        if let Some(rtt) = sample.rtt {
            entry.2 += 1;
            entry.0.push(rtt);
        }
    }
    grouped
        .into_iter()
        .map(|(t, (mut rtts, sent, recv))| Bucket {
            t,
            rtt_p50: nearest_rank_owned(std::mem::take(&mut rtts), 0.5),
            lost: sent - recv,
            sent,
        })
        .collect()
}

/// `query_minute_records`：时间机器与 24h 健康条。
pub(crate) fn minute_records(
    host: &str,
    from: i64,
    to: i64,
    limit: u32,
    db: &Db,
) -> Result<Vec<MinuteRecord>, ProbeError> {
    db.query_minute_records(host, from, to, limit)
}

/// 仅由窗口关闭 / 应用退出钩子（lib.rs）调用。
pub(crate) fn shutdown_all() {
    registry().shutdown_all();
}

// ---------------------------------------------------------------------------
// 6) 单测（纯函数 + 真进程冒烟，不依赖图形界面）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use std::sync::atomic::AtomicUsize;

    #[derive(Default)]
    struct TestEmitter {
        ticks: Mutex<Vec<TickEvent>>,
        minutes: Mutex<Vec<MinuteRecord>>,
        errors: Mutex<Vec<ProbeError>>,
        states: Mutex<Vec<MonitorState>>,
    }

    impl TestEmitter {
        fn new() -> Self {
            Self::default()
        }

        fn ticks(&self) -> Vec<TickEvent> {
            self.ticks.lock().unwrap_or_else(|p| p.into_inner()).clone()
        }

        fn minutes(&self) -> Vec<MinuteRecord> {
            self.minutes.lock().unwrap_or_else(|p| p.into_inner()).clone()
        }

        fn errors(&self) -> Vec<ProbeError> {
            self.errors.lock().unwrap_or_else(|p| p.into_inner()).clone()
        }

        fn states(&self) -> Vec<MonitorState> {
            self.states.lock().unwrap_or_else(|p| p.into_inner()).clone()
        }
    }

    impl MonitorEvents for TestEmitter {
        fn emit_tick(&self, tick: &TickEvent) {
            self.ticks
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(tick.clone());
        }

        fn emit_minute(&self, record: &MinuteRecord) {
            self.minutes
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(record.clone());
        }

        fn emit_error(&self, error: &ProbeError) {
            self.errors
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(error.clone());
        }

        fn emit_state(&self, state: &MonitorState) {
            self.states
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(state.clone());
        }
    }

    /// 每个用例一个临时库，返回 (Db, 目录) —— 目录由调用方清理。
    fn test_db(tag: &str) -> (Db, std::path::PathBuf) {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "nqc-monitor-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("创建临时目录");
        let conn = crate::db::open_at(&dir.join("history.db")).expect("建库");
        (Db::ready(conn), dir)
    }

    fn test_ctx(db: Db, events: Arc<TestEmitter>) -> Arc<MonitorCtx> {
        Arc::new(MonitorCtx {
            agg: Mutex::new(Aggregator::new()),
            db,
            emitter: events,
            identity: Mutex::new(IDENTITY_PENDING.to_string()),
            last_tick: Mutex::new(HashMap::new()),
        })
    }

    fn test_config(targets: Vec<String>) -> MonitorConfig {
        MonitorConfig {
            targets,
            interval_ms: 200,
            timeout_ms: 1000,
            size: 32,
        }
    }

    fn sidecar_exe() -> Option<PathBuf> {
        let exe = sidecar::dev_sidecar_path();
        if exe.is_file() {
            Some(exe)
        } else {
            eprintln!("[skip] 未找到 {}，跳过真实进程用例", exe.display());
            None
        }
    }

    fn wait_until<F>(mut condition: F, timeout: Duration) -> bool
    where
        F: FnMut() -> bool,
    {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if condition() {
                return true;
            }
            thread::sleep(Duration::from_millis(50));
        }
        condition()
    }

    fn entry_pids(reg: &MonitorRegistry) -> Vec<u32> {
        let guard = lock_session(&reg.session);
        let mut pids: Vec<u32> = guard
            .as_ref()
            .map(|s| s.entries.values().map(|e| e.pid()).collect())
            .unwrap_or_default();
        pids.sort_unstable();
        pids
    }

    fn entry_count(reg: &MonitorRegistry) -> usize {
        let guard = lock_session(&reg.session);
        guard
            .as_ref()
            .map(|s| s.entries.len())
            .unwrap_or_default()
    }

    /// 统计系统里当前 `netprobe.exe` 进程数（Windows：tasklist 按映像名过滤）。
    fn netprobe_process_count() -> usize {
        match Command::new("tasklist")
            .args(["/FI", "IMAGENAME eq netprobe.exe", "/NH"])
            .stdin(Stdio::null())
            .output()
        {
            Ok(output) => String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter(|line| line.trim_start().starts_with("netprobe.exe"))
                .count(),
            Err(_) => 0,
        }
    }

    // T3.1：生成的参数逐项断言。
    #[test]
    fn build_monitor_args_matches_frozen_command() {
        let _serial = sidecar::TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let config = MonitorConfig {
            targets: vec!["mi.cn".to_string()],
            interval_ms: 500,
            timeout_ms: 4000,
            size: 32,
        };
        let args = build_monitor_args(&config, "mi.cn", "run-1");
        assert_eq!(
            args,
            vec![
                "--target", "mi.cn",
                "--format", "ndjson",
                "--mode", "icmp",
                "-t",
                "--interval", "500",
                "-w", "4000",
                "-l", "32",
                "--run-id", "run-1",
            ]
        );
        assert!(args.contains(&"-t".to_string()), "必须传 -t 连续模式");
        assert!(args.contains(&"-w".to_string()), "必须显式传 -w");
        assert!(args.contains(&"4000".to_string()), "默认超时 4000");
        assert!(args.contains(&"500".to_string()), "默认间隔 500");
        assert_eq!(
            args.iter().filter(|a| a.as_str() == "--target").count(),
            1,
            "只能有一个 --target"
        );
    }

    // T3.1b：契约默认间隔必须是 500（v2 从 1000 收紧），漏传 interval_ms 时也一样。
    #[test]
    fn monitor_config_default_interval_is_500() {
        let config: MonitorConfig = serde_json::from_str(r#"{"targets":["mi.cn"]}"#)
            .expect("缺省 interval_ms 应可反序列化");
        assert_eq!(config.interval_ms, 500, "默认采集间隔 500 ms");
        assert_eq!(config.timeout_ms, 4000);
        assert_eq!(config.size, 32);
        let args = build_monitor_args(&config, "mi.cn", "run-1");
        assert!(
            args.windows(2)
                .any(|pair| pair[0] == "--interval" && pair[1] == "500"),
            "未显式传默认值时也要下发 --interval 500：{args:?}"
        );
    }

    // T3.2：真进程冒烟——2 个目标，3 秒内每目标至少 1 条 tick，stop 后无残留。
    #[test]
    fn monitor_two_targets_smoke_and_stop_leaves_no_process() {
        let _serial = sidecar::TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let Some(exe) = sidecar_exe() else { return };
        let reg = MonitorRegistry::new();
        let emitter = Arc::new(TestEmitter::new());
        let events: Arc<dyn MonitorEvents> = emitter.clone();
        let (db, db_dir) = test_db("smoke");
        let config = test_config(vec!["127.0.0.1".to_string(), "127.0.0.2".to_string()]);

        let handle = reg.start(config, exe, db, &events).expect("起会话");
        assert_eq!(handle.targets.len(), 2);
        assert!(
            emitter.states().iter().any(|s| s.running),
            "start 后应 emit monitor:state(running=true)"
        );

        // 等每个目标至少一条 tick。
        let got_ticks = wait_until(
            || {
                let ticks = emitter.ticks();
                let has = |host: &str| ticks.iter().any(|t| t.target == host);
                has("127.0.0.1") && has("127.0.0.2")
            },
            Duration::from_secs(3),
        );
        assert!(got_ticks, "3 秒内每目标至少收到 1 条 tick");

        let pids = entry_pids(&reg);
        assert_eq!(pids.len(), 2, "应有 2 个进程在跑");

        reg.stop(&events).expect("停止");
        let all_dead = wait_until(
            || pids.iter().all(|pid| !sidecar::process_alive(*pid)),
            Duration::from_secs(3),
        );
        assert!(all_dead, "stop 后不得残留 netprobe 进程：{pids:?}");
        // T2 硬断言：stop 后全系统 netprobe.exe 进程数为 0（零残留）。
        let zero_residue = wait_until(|| netprobe_process_count() == 0, Duration::from_secs(3));
        assert!(
            zero_residue,
            "stop 后不得残留任何 netprobe.exe 进程，当前剩余 {} 个",
            netprobe_process_count()
        );
        assert!(
            emitter
                .states()
                .last()
                .map(|s| !s.running && !s.paused)
                .unwrap_or(false),
            "stop 后应 emit monitor:state(running=false)"
        );
        let _ = std::fs::remove_dir_all(db_dir);
    }

    // T3.3：崩溃重启——spawn 一个立刻退出的假命令，退避 3 次后停止重试。
    #[test]
    fn crash_restart_backoff_exhausted_after_three_retries() {
        let _serial = sidecar::TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let entry = Arc::new(TargetEntry::new("fake.example".to_string()));
        let session: SessionSlot = Arc::new(Mutex::new(None));
        let emitter = Arc::new(TestEmitter::new());
        let spawn_count = Arc::new(AtomicUsize::new(0));

        let spawn = {
            let spawn_count = spawn_count.clone();
            move |_config: &MonitorConfig, _host: &str, _run_id: &str| {
                spawn_count.fetch_add(1, Ordering::SeqCst);
                Command::new("cmd.exe")
                    .args(["/c", "exit", "1"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
            }
        };

        let backoff = vec![
            Duration::from_millis(10),
            Duration::from_millis(10),
            Duration::from_millis(10),
        ];
        let (db, db_dir) = test_db("crash");
        let ctx = test_ctx(db, emitter.clone());
        run_target_loop(
            entry.clone(),
            test_config(vec!["fake.example".to_string()]),
            session,
            ctx,
            backoff,
            spawn,
        );

        assert_eq!(
            spawn_count.load(Ordering::SeqCst),
            4,
            "1 次初始 spawn + 3 次退避重启"
        );
        assert!(entry.is_degraded(), "重试耗尽后应标 degraded");
        assert!(
            emitter
                .errors()
                .iter()
                .any(|e| e.code == "SIDECAR_CRASHED"),
            "应上报 SIDECAR_CRASHED"
        );
        let _ = std::fs::remove_dir_all(db_dir);
    }

    // T3.4：set_targets 差集——2 目标改到 3，只新增 1 个进程，原 2 个 pid 不变。
    #[test]
    fn set_targets_diff_adds_only_new_process() {
        let _serial = sidecar::TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let Some(exe) = sidecar_exe() else { return };
        let reg = MonitorRegistry::new();
        let emitter: Arc<dyn MonitorEvents> = Arc::new(TestEmitter::new());
        let (db, db_dir) = test_db("set-targets");

        reg.start(
            test_config(vec!["127.0.0.1".to_string(), "127.0.0.2".to_string()]),
            exe,
            db,
            &emitter,
        )
        .expect("起会话");

        let ready = wait_until(|| entry_pids(&reg).len() == 2 && entry_pids(&reg).iter().all(|p| *p != 0), Duration::from_secs(3));
        assert!(ready, "2 个目标应已 spawn");
        let before = entry_pids(&reg);
        assert_eq!(before.len(), 2);

        reg.set_targets(
            vec![
                "127.0.0.1".to_string(),
                "127.0.0.2".to_string(),
                "127.0.0.3".to_string(),
            ],
            &emitter,
        )
        .expect("差集更新");

        let grew = wait_until(|| entry_count(&reg) == 3, Duration::from_secs(3));
        assert!(grew, "应新增到 3 个进程");
        let after = entry_pids(&reg);
        assert_eq!(after.len(), 3, "差集后应有 3 个进程");

        for pid in &before {
            assert!(after.contains(pid), "原进程 pid {pid} 不应被重启");
        }
        let new_pids: Vec<u32> = after.iter().copied().filter(|p| !before.contains(p)).collect();
        assert_eq!(new_pids.len(), 1, "只新增 1 个进程");

        reg.stop(&emitter).expect("清理");
        let _ = std::fs::remove_dir_all(db_dir);
    }

    // T3.6：聚合 → 落库 → monitor:minute —— 跨分钟结算一条，库里能查到、事件也发了。
    #[test]
    fn minute_record_is_persisted_and_emitted() {
        let _serial = sidecar::TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let (db, db_dir) = test_db("minute");
        let emitter = Arc::new(TestEmitter::new());
        let ctx = test_ctx(db.clone(), emitter.clone());

        let base = 1_797_645_600_000i64; // 整分钟
        let identity = ctx.identity_snapshot();
        let settled = {
            let mut agg = ctx.agg.lock().unwrap_or_else(|p| p.into_inner());
            assert!(agg.ingest("mi.cn", base, Some(12.0), &identity).is_none());
            assert!(agg.ingest("mi.cn", base + 1_000, None, &identity).is_none());
            agg.ingest("mi.cn", base + 60_000, Some(30.0), &identity)
        }
        .expect("跨分钟应结算上一分钟");
        ctx.persist_minute(&settled);

        let rows = db
            .query_minute_records("mi.cn", base, base + 59_999, 10)
            .expect("查分钟记录");
        assert_eq!(rows.len(), 1, "应落 1 行");
        assert_eq!(rows[0].sent, 2);
        assert_eq!(rows[0].recv, 1);
        assert_eq!(rows[0].success_rate, 0.5);
        assert_eq!(rows[0].first_packet_at, base);
        assert_eq!(rows[0].identity, IDENTITY_PENDING);
        assert_eq!(emitter.minutes().len(), 1, "应发 1 条 monitor:minute");
        let _ = std::fs::remove_dir_all(db_dir);
    }

    // T3.7：基线——59 个点返回 None（冷启动），60 个点有值。
    #[test]
    fn baseline_needs_sixty_points() {
        let _serial = sidecar::TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let (db, db_dir) = test_db("baseline");
        let base = 1_797_645_600_000i64;
        let mut rows = Vec::new();
        for index in 0..59 {
            rows.push(MinuteRecord {
                host: "mi.cn".to_string(),
                minute_start: base + index * 60_000,
                first_packet_at: base + index * 60_000,
                sent: 60,
                recv: 60,
                success_rate: 1.0,
                rtt_min: Some(10.0),
                rtt_avg: Some(12.0),
                rtt_p95: Some(20.0),
                identity: IDENTITY_PENDING.to_string(),
            });
        }
        db.insert_minute_records(&rows).expect("写 59 行");
        assert!(
            db.baseline_p95_ms("mi.cn", base - 86_400_000)
                .expect("查基线")
                .is_none(),
            "59 个点不足以形成基线"
        );

        let extra = MinuteRecord {
            minute_start: base + 59 * 60_000,
            first_packet_at: base + 59 * 60_000,
            ..rows[0].clone()
        };
        db.insert_minute_records(&[extra]).expect("写第 60 行");
        let baseline = db
            .baseline_p95_ms("mi.cn", base - 86_400_000)
            .expect("查基线")
            .expect("60 个点应有基线");
        assert!((baseline - 20.0).abs() < 1e-9, "基线应为 20.0，实际 {baseline}");
        let _ = std::fs::remove_dir_all(db_dir);
    }

    // T3.8：本模式（内存逐包）统计与合并统计的边界。
    #[test]
    fn window_stats_from_memory_reports_success_rate_exactly() {
        let _serial = sidecar::TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let (db, db_dir) = test_db("window");
        let emitter = Arc::new(TestEmitter::new());
        let ctx = test_ctx(db, emitter);
        let now = now_epoch_ms();
        {
            let mut agg = ctx.agg.lock().unwrap_or_else(|p| p.into_inner());
            agg.ingest("a.cn", now - 3_000, Some(10.0), IDENTITY_PENDING);
            agg.ingest("a.cn", now - 2_000, Some(20.0), IDENTITY_PENDING);
            agg.ingest("b.cn", now - 1_000, None, IDENTITY_PENDING);
        }
        let stat = ctx.agg.lock().unwrap_or_else(|p| p.into_inner()).window_for("a.cn", Window::M10, now);
        let built = stat_from_window("a.cn", &stat, None, Some(stat.runs));
        assert_eq!(built.success_rate, Some(1.0), "全收必须正好 1.0");
        assert_eq!(built.rtt_p50, Some(10.0));
        assert_eq!(built.timeout_runs, Some(TimeoutRuns { count: 0, max_len: 0 }));

        let merged = ctx
            .agg
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .merged_window(&["a.cn".to_string(), "b.cn".to_string()], Window::M10, now);
        let total = stat_from_window(TOTAL_HOST, &merged, None, Some(merged.runs));
        assert_eq!(total.sent, 3);
        assert_eq!(total.recv, 2);
        assert!((total.success_rate.unwrap() - 2.0 / 3.0).abs() < 1e-12);
        let _ = std::fs::remove_dir_all(db_dir);
    }

    // T3.5：上限——21 个目标 → PARAM_INVALID，message 带当前数与上限。
    #[test]
    fn targets_over_limit_rejected() {
        let _serial = sidecar::TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let reg = MonitorRegistry::new();
        let emitter: Arc<dyn MonitorEvents> = Arc::new(TestEmitter::new());
        let targets: Vec<String> = (0..21).map(|i| format!("t{i}.example")).collect();
        let config = test_config(targets);
        let (db, db_dir) = test_db("over-limit");

        let err = reg
            .start(config, sidecar::dev_sidecar_path(), db, &emitter)
            .expect_err("21 个目标应被拒绝");
        assert_eq!(err.code, "PARAM_INVALID");
        assert!(err.message.contains("21"), "message 应带当前数：{}", err.message);
        assert!(err.message.contains("20"), "message 应带上限：{}", err.message);
        let _ = std::fs::remove_dir_all(db_dir);
    }

    // v0.11：静默毫秒的边界——无 tick → None；正常间隔；时钟回拨按 0。
    #[test]
    fn silent_from_edges() {
        let now = 1_797_645_600_000i64;
        assert_eq!(silent_from(None, now), None, "从未出过包 → None");
        assert_eq!(silent_from(Some(now - 6_500), now), Some(6_500));
        assert_eq!(silent_from(Some(now), now), Some(0));
        assert_eq!(silent_from(Some(now + 100), now), Some(0), "时间戳在未来按 0");
    }

    // v0.11：读线程每包盖一次时间戳，同目标只留最近一次。
    #[test]
    fn mark_tick_records_latest_per_host() {
        let (db, db_dir) = test_db("mark-tick");
        let ctx = test_ctx(db, Arc::new(TestEmitter::new()));
        ctx.mark_tick("a.cn", 1_000);
        ctx.mark_tick("a.cn", 2_000);
        ctx.mark_tick("b.cn", 1_500);
        {
            let ticks = ctx.last_tick.lock().unwrap_or_else(|p| p.into_inner());
            assert_eq!(ticks.get("a.cn").copied(), Some(2_000), "只留最近一次 tick");
            assert_eq!(ticks.get("b.cn").copied(), Some(1_500));
            assert_eq!(ticks.len(), 2);
        }
        let _ = std::fs::remove_dir_all(db_dir);
    }

    // v0.11：没有会话（本用例走模块级 registry，测试里从不起会话）→ `silent_ms` 必须为 None。
    #[test]
    fn host_stat_without_session_has_no_silent_ms() {
        let (db, db_dir) = test_db("silent-none");
        let now = now_epoch_ms();
        let stat = host_stat("mi.cn", Window::M10, now, &db).expect("空库也应出统计");
        assert_eq!(stat.sent, 0);
        assert!(stat.silent_ms.is_none(), "无会话时静默必须为 None");
        assert_eq!(stat.consecutive_fail, 0, "无会话时连续失败为 0");
        let _ = std::fs::remove_dir_all(db_dir);
    }

    // -----------------------------------------------------------------------
    // R22：断流自动重连
    // -----------------------------------------------------------------------

    fn recovery_running(reg: &MonitorRegistry) -> bool {
        reg.recovery_slot().is_some()
    }

    fn recovery_stop_flag(reg: &MonitorRegistry) -> Option<Arc<AtomicBool>> {
        reg.recovery_slot().as_ref().map(|handle| handle.stop.clone())
    }

    /// 造一个"已经有 N 个目标降级"的登记表。
    ///
    /// `exe` 故意指向一条不存在的路径：恢复线程的探测必然失败（`spawn` 直接报错），
    /// 用例不会真的起 `netprobe`，也就不会污染"零残留"那条断言。
    fn registry_with_degraded(codes: &[&str]) -> MonitorRegistry {
        let reg = MonitorRegistry::new();
        let mut entries = HashMap::new();
        let mut targets = Vec::new();
        for (index, code) in codes.iter().enumerate() {
            let host = format!("t{index}.example");
            let entry = Arc::new(TargetEntry::new(host.clone()));
            entry.mark_degraded(code, "模拟断流");
            entries.insert(host.clone(), entry);
            targets.push(host);
        }
        *lock_session(&reg.session) = Some(Session {
            started_at: now_epoch_ms(),
            paused: false,
            targets: targets.clone(),
            exe: PathBuf::from("Z:\\nq-recovery-test\\netprobe.exe"),
            config: test_config(targets),
            entries,
        });
        reg
    }

    // R22：单发探测命令行逐项断言——`-n 1` / `-w <timeout>`，**不得**带 `-t`。
    #[test]
    fn recovery_args_match_frozen_single_shot_command() {
        let args = recovery_args("8.8.8.8", RECOVERY_TIMEOUT_MS);
        let head: Vec<&str> = args[..13].iter().map(String::as_str).collect();
        assert_eq!(
            head,
            vec![
                "--target",
                "8.8.8.8",
                "--format",
                "ndjson",
                "--mode",
                "icmp",
                "-n",
                "1",
                "-w",
                "2000",
                "-l",
                "32",
                "--run-id",
            ]
        );
        assert_eq!(args.len(), 14, "命令行只有 14 项：{args:?}");
        assert!(
            !args.contains(&"-t".to_string()),
            "单发模式不得传 -t：{args:?}"
        );
        assert!(
            !args.contains(&"--interval".to_string()),
            "单发模式不带采集间隔：{args:?}"
        );
        let run_id = &args[13];
        assert!(
            run_id.starts_with("recovery-") && run_id.len() > "recovery-".len(),
            "run-id 必须是非空唯一值：{run_id}"
        );
        assert_ne!(
            recovery_args("8.8.8.8", RECOVERY_TIMEOUT_MS)[13],
            *run_id,
            "每次探测的 run-id 必须不同"
        );
    }

    // R22：触发门槛——≥3 个降级目标，且其中至少一个是"可能是网络问题"的错误码。
    #[test]
    fn should_start_recovery_needs_three_targets_and_network_code() {
        let pair = |code: &str, host: &str| (code.to_string(), host.to_string());

        assert!(!should_start_recovery(&[]), "空降级列表不触发");
        assert!(
            !should_start_recovery(&[
                pair("SIDECAR_CRASHED", "a"),
                pair("SIDECAR_CRASHED", "b"),
            ]),
            "只有 2 个降级目标不触发（与前端「≥3 个目标数据中断」同门槛）"
        );
        assert!(
            should_start_recovery(&[
                pair("SIDECAR_CRASHED", "a"),
                pair("SIDECAR_CRASHED", "b"),
                pair("SIDECAR_CRASHED", "c"),
            ]),
            "断网时 3 个目标全 SIDECAR_CRASHED 必须触发"
        );
        assert!(
            should_start_recovery(&[
                pair("STREAM_PARSE_FAILED", "a"),
                pair("STREAM_PARSE_FAILED", "b"),
                pair("DNS_RESOLVE_FAILED", "c"),
            ]),
            "3 个降级里只要有一个网络类错误就触发"
        );
        assert!(
            !should_start_recovery(&[
                pair("STREAM_PARSE_FAILED", "a"),
                pair("PARAM_INVALID", "b"),
                pair("DB_WRITE_FAILED", "c"),
            ]),
            "全是重试也没用的错误码，不触发"
        );
        assert!(
            !should_start_recovery(&[pair("", "a"), pair("", "b"), pair("", "c")]),
            "降级但没登记 code（空串）不触发"
        );
    }

    // R22：连续成功计数——2 轮确认，中间任意一轮失败清零，且不溢出。
    #[test]
    fn advance_confirm_counts_two_rounds_and_resets() {
        assert_eq!(advance_confirm(true, 0), 1);
        assert_eq!(advance_confirm(true, 1), 2, "连续 2 轮即达确认门槛");
        assert_eq!(advance_confirm(false, 1), 0, "任意一轮失败把连续计数清零");
        assert_eq!(advance_confirm(false, 0), 0);
        assert_eq!(advance_confirm(true, u32::MAX), u32::MAX, "不得溢出");
        let mut confirmed = 0;
        for _ in 0..RECOVERY_CONFIRM_ROUNDS {
            confirmed = advance_confirm(true, confirmed);
        }
        assert!(confirmed >= RECOVERY_CONFIRM_ROUNDS, "2 轮成功即确认恢复");
    }

    // R22：成判据只认 summary + samples_recv ≥ 1；`kind` 别名、无 summary、recv=0 一律不算通。
    #[test]
    fn recovery_stdout_requires_summary_with_one_recv() {
        let reached = concat!(
            r#"{"type":"tick","status":"ok","rtt_ms":23.4}"#,
            "\n",
            r#"{"type":"summary","samples_sent":1,"samples_recv":1}"#
        );
        assert!(recovery_stdout_reached(reached), "有回包必须判通");
        assert!(
            !recovery_stdout_reached(r#"{"type":"summary","samples_sent":1,"samples_recv":0}"#),
            "samples_recv = 0 不算通"
        );
        assert!(
            !recovery_stdout_reached(r#"{"type":"tick","status":"ok","rtt_ms":9.0}"#),
            "只有 tick、没有 summary 不算通"
        );
        assert!(!recovery_stdout_reached(""), "空输出不算通");
        assert!(
            recovery_stdout_reached(r#"{"kind":"summary","samples_recv":2}"#),
            "`kind` 作为 `type` 的兼容别名也要认"
        );
    }

    // R22：探测自带超时——挂住的子进程必须被 kill 掉、并很快返回 None（不能把线程卡死）。
    #[test]
    fn run_probe_with_timeout_kills_hung_child() {
        let hung = Command::new("cmd.exe")
            .args(["/c", "ping -n 6 127.0.0.1 >nul"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("起一个慢命令");
        let started = Instant::now();
        let out = run_probe_with_timeout(hung, Duration::from_millis(300));
        assert!(out.is_none(), "超时必须返回 None");
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "超时后必须立刻返回，实际耗时 {:?}",
            started.elapsed()
        );

        // 正常退出：stdout 要能读全，交给成判据能认出 summary。
        // 用 `type` 打一个临时文件而不是 `echo`：Rust 传给 cmd.exe 的引号会被反斜杠转义，
        // `echo {"type":..}` 打出来是带 `\"` 的，正好把这条解析路径测歪。
        let dir = std::env::temp_dir().join(format!(
            "nqc-recovery-stdout-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("创建临时目录");
        let sample = dir.join("summary.ndjson");
        std::fs::write(&sample, "{\"type\":\"summary\",\"samples_recv\":1}\n").expect("写样例");
        let quick = Command::new("cmd.exe")
            .args(["/c", "type", &sample.to_string_lossy()])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("起一个快命令");
        let stdout = run_probe_with_timeout(quick, Duration::from_secs(5)).expect("正常退出应有 stdout");
        assert!(recovery_stdout_reached(&stdout), "应能从 stdout 认出 summary：{stdout}");
        let _ = std::fs::remove_dir_all(dir);
    }

    // R22：可执行文件不存在时探测返回 false，不能 panic、不能等满超时。
    #[test]
    fn probe_reachable_false_for_missing_binary() {
        let started = Instant::now();
        let ok = probe_reachable(
            Path::new("Z:\\nq-recovery-test\\netprobe.exe"),
            RECOVERY_HOSTS[0],
            RECOVERY_TIMEOUT_MS,
        );
        assert!(!ok, "可执行文件不存在时必须返回 false");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "spawn 失败应立即返回，实际 {:?}",
            started.elapsed()
        );
    }

    // R22：无会话 / 只有 2 个降级 / 3 个但全是非网络类错误 → 都不起恢复线程。
    #[test]
    fn ensure_recovery_ignores_missing_session_and_unqualified_degraded() {
        let events: Arc<dyn MonitorEvents> = Arc::new(TestEmitter::new());

        let no_session = MonitorRegistry::new();
        no_session.ensure_recovery(&events);
        assert!(!recovery_running(&no_session), "无会话不得起恢复线程");

        let two = registry_with_degraded(&["SIDECAR_CRASHED", "SIDECAR_CRASHED"]);
        two.ensure_recovery(&events);
        assert!(!recovery_running(&two), "只有 2 个降级目标不得起恢复线程");

        let parse_only =
            registry_with_degraded(&["STREAM_PARSE_FAILED", "PARAM_INVALID", "DB_WRITE_FAILED"]);
        parse_only.ensure_recovery(&events);
        assert!(
            !recovery_running(&parse_only),
            "3 个降级但全是非网络类错误，不得起恢复线程"
        );
    }

    // R22：≥3 个降级且含网络类错误 → 起线程；重复触发复用同一个；可被 stop_recovery 摘掉。
    #[test]
    fn ensure_recovery_is_singleton_and_stoppable() {
        let reg = registry_with_degraded(&[
            "SIDECAR_CRASHED",
            "DNS_RESOLVE_FAILED",
            "SIDECAR_CRASHED",
        ]);
        let events: Arc<dyn MonitorEvents> = Arc::new(TestEmitter::new());

        reg.ensure_recovery(&events);
        assert!(recovery_running(&reg), "3 个降级且含网络类错误应起恢复线程");
        let first = recovery_stop_flag(&reg).expect("应有 stop 句柄");

        // 同一瞬间多个目标降级会重复触发：不得起第二个线程。
        reg.ensure_recovery(&events);
        let second = recovery_stop_flag(&reg).expect("句柄不应被换掉");
        assert!(Arc::ptr_eq(&first, &second), "任何时刻最多一个恢复线程");
        assert!(!first.load(Ordering::SeqCst), "重连进行中 stop 不应被置位");

        // 探测不进统计：停掉之后 degraded 上报与暂停状态都不受影响。
        reg.stop_recovery();
        assert!(!recovery_running(&reg), "stop_recovery 后句柄应被摘掉");
        assert!(first.load(Ordering::SeqCst), "stop_recovery 必须置 stop 标记");
        assert_eq!(
            reg.state().degraded.len(),
            3,
            "停掉重连不改动 degraded 上报"
        );
    }
}
