//! 网络身份判定（`docs/tech-spec.md` §3.2.2 第六节）。
//!
//! 一句话：**启动时对三个目标组各跑一轮单包 ICMP，按"哪些组通"判定用户出口在哪**。
//! 只在启动判定一次；用户可在设置页手动重判（`recheck_identity`）。
//!
//! 三条硬约定（来自与用户的确认，改动前必须先改文档）：
//! - **身份不进 core**：判定结果不传给 `netprobe`，内核永远只知道"ping 哪个 host"；
//! - **内核不接受多目标**：14 个目标 = 14 个短命进程，由本模块并发拉起，不是一次多目标探测；
//! - **判定轮不写 `minute_records`**：它只回答"现在是什么网络"，不是质量样本，
//!   否则一次判定会在健康条上伪造出一分钟的"100% 丢包"。
//!
//! 判定表（tech-spec §3.2.2 六 v0.7 / ui-spec §6.2 v0.15，**按顺序判断，第一条命中即返回**）：
//!
//! | # | 条件 | 结果 |
//! | :--- | :--- | :--- |
//! | 1 | 大陆组一个都没测出，或大陆组回包 < 4 / 7 | 待定（`None`） |
//! | 2 | 大陆组「境外特征」异常目标 ≥ 2 个 | `global`（境外） |
//! | 3 | 受限组一个都没测出 | 待定（`None`） |
//! | 4 | 受限组 = 4 / 4（全通） | `global`（全球畅通） |
//! | 5 | 其余（受限组 ≤ 3 / 4） | `mainland`（中国境内畅通） |
//!
//! **「境外特征」（v0.15 新增）**：大陆组 7 个目标里，**单包超时（`recv == 0`）** 或
//! **单包 RTT ≥ 140 ms** 的各记 1 个异常；一个目标最多记 1 次，有回包但拿不到 RTT
//! 的（`rtt_ms == None`）**不算异常**。异常 ≥ 2 个即判 `global` —— 大陆内部互 ping
//! 常态 10–60 ms、跨境 150–350 ms，两个目标同时慢或超时，基本只能是出口在境外。
//!
//! 这条规则**不需要受限组回包**：`chatgpt.com` 之类在国内可能连 ICMP 都不回，旧表
//! 只能一路走到"受限组 0/4 → 境内"，把境外用户判成了境内；v0.15 改用大陆组自身的
//! RTT 形状补上这个盲区，同时「大陆组一个都没测出」仍由第 1 条兜住，不会被误读成境外。
//!
//! 一句话：**先看大陆组自己的线路形状（有境外特征就判境外），再看受限组是否全通**；
//! 大陆组 4/7 只作"本地线路是否可信"的卫生检查。旧的 `≥ 2 / 3` 与"1 / 3 灰区"两条
//! 口径已作废。受限组现为 4 个（2026-12-21：`meta.com` 换成 `youtube.com`，新增
//! `chatgpt.com`）。

use crate::contract::{
    now_epoch_ms, HostProbe, IdentityEvidence, IdentityVerdict, ProbeError, RoundResult,
};
use crate::db::Db;
use crate::monitor;
use crate::sidecar;
use serde::Deserialize;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;
use tauri::{AppHandle, Emitter};

/// 内部身份值（与 `contract.ts` 的 `MonitorIdentity` 一致）。
pub const IDENTITY_MAINLAND: &str = "mainland";
pub const IDENTITY_GLOBAL: &str = "global";

/// 身份变化事件（§3.2.2 四）。
pub const EVENT_IDENTITY_CHANGED: &str = "identity:changed";

/// 大陆组：7 个目标，判定门槛 ≥ 4 通。
pub const MAINLAND_HOSTS: [&str; 7] = [
    "mi.cn",
    "360.cn",
    "weibo.com",
    "alipay.com",
    "www.10010.com",
    "223.5.5.5",
    "119.29.29.29",
];

/// 海外组：3 个公共 DNS。**不参与判定表**，只作为证据展示。
pub const OVERSEAS_HOSTS: [&str; 3] = ["8.8.8.8", "9.9.9.9", "1.1.1.1"];

/// 封锁组：4 个在大陆应不可达的站点；**必须 4/4 全通才判全球畅通**（v2 收紧）。
pub const BLOCKED_HOSTS: [&str; 4] = ["google.com", "youtube.com", "x.com", "chatgpt.com"];

/// 判定轮固定参数（§3.2.2 六：`-n 1 -w 1500`）。
const ROUND_TIMEOUT_MS: u32 = 1500;
/// 并发拉起时的错开间隔（避免同一瞬间 14 个进程抢 DNS）。
const ROUND_STAGGER: Duration = Duration::from_millis(20);
/// 单轮整体兜底：14 个进程最坏 ~1.5 s，超过这个时间视为异常（防某进程僵住卡死 UI）。
const ROUND_DEADLINE: Duration = Duration::from_secs(20);

/// 判定门槛（改这里必须同步改 ui-spec §6.2 与前端 `judgeTarget` 的注释）。
/// 大陆组 4/7 只是"本地线路是否可信"的卫生检查。
const MAINLAND_MIN_OK: u32 = 4;
/// 受限组必须**全通**才判 `global`（= 4 个目标全回包）。
const BLOCKED_ALL_OK: u32 = BLOCKED_HOSTS.len() as u32;
/// 大陆组里允许出现的境外特征上限（v0.7）：异常目标数 ≥ 2 即判境外。
const MAINLAND_BAD_MIN: u32 = 2;
/// 「慢」的门槛（ms）：大陆内部互 ping 常态 10–60 ms，跨境 150–350 ms。
/// 140 是压在常态上沿的保守下限。改它要同步 ui-spec §6.2 / tech-spec §3.2.2 六。
const MAINLAND_SLOW_RTT_MS: f64 = 140.0;

/// NDJSON `summary` 行里我们只关心两个计数。
#[derive(Debug, Deserialize)]
struct SummaryLine {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    samples_sent: u32,
    #[serde(default)]
    samples_recv: u32,
}

/// NDJSON `tick` 行里我们只关心 RTT 与状态（字段名与 `contract.rs::TickEvent` 一致：
/// `type` / `status` / `rtt_ms`）。这里**故意宽松解析**：tick 行还带 `schema_version`
/// / `run_id` / `timestamp` / `target` / `protocol` / `ttl`，而 `TickEvent` 是
/// `deny_unknown_fields` 的冻结类型，不该为了捞一个 RTT 去承担契约校验的风险。
#[derive(Debug, Deserialize)]
struct TickLine {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    rtt_ms: Option<f64>,
}

/// host → 组名（`"mainland"` / `"overseas"` / `"blocked"`）；不在三组里的 host 返回 `None`。
fn group_of(host: &str) -> Option<&'static str> {
    if MAINLAND_HOSTS.contains(&host) {
        Some("mainland")
    } else if OVERSEAS_HOSTS.contains(&host) {
        Some("overseas")
    } else if BLOCKED_HOSTS.contains(&host) {
        Some("blocked")
    } else {
        None
    }
}

/// 对一组 host 各跑一次单包探测（并发、互不影响），只返回冻结形状的 `Vec<RoundResult>`。
///
/// 单个 host 的失败**不**让整轮失败：进程起不来 / 解析失败 / 无 summary 一律记成
/// `sent = 1, recv = 0`，让它老老实实当作"这个组少通一个"，而不是抛错把判定打断。
///
/// 需要逐目标 RTT（身份判定用）请走 `probe_round_with_rtt`。
pub(crate) fn probe_round(
    exe: &Path,
    hosts: &[String],
    timeout_ms: u32,
) -> Result<Vec<RoundResult>, ProbeError> {
    Ok(probe_round_with_rtt(exe, hosts, timeout_ms)?
        .into_iter()
        .map(|(result, _rtt_ms)| result)
        .collect())
}

/// 同 `probe_round`，但每个目标多带一个单包 RTT（拿不到就是 `None`，**不写 0**）。
///
/// `probe_round` 的公开形状被 tech-spec 冻结（`{host, sent, recv}`），所以 RTT 只走这条
/// 内部通道：`recheck` 用它拼 `IdentityEvidence.hosts`。
pub(crate) fn probe_round_with_rtt(
    exe: &Path,
    hosts: &[String],
    timeout_ms: u32,
) -> Result<Vec<(RoundResult, Option<f64>)>, ProbeError> {
    if hosts.is_empty() {
        return Ok(Vec::new());
    }
    let (tx, rx) = mpsc::channel::<(RoundResult, Option<f64>)>();
    let mut spawned = 0usize;

    for (index, host) in hosts.iter().enumerate() {
        // 内核一次只吃一个 --target；这里每个 host 一个短命进程。
        let exe = exe.to_path_buf();
        let host = host.clone();
        let tx = tx.clone();
        thread::spawn(move || {
            let result = run_single(&exe, &host, timeout_ms);
            let _ = tx.send(result);
        });
        spawned += 1;
        if index + 1 < hosts.len() {
            thread::sleep(ROUND_STAGGER);
        }
    }
    drop(tx);

    let deadline = std::time::Instant::now() + ROUND_DEADLINE;
    let mut results = Vec::with_capacity(spawned);
    while results.len() < spawned {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match rx.recv_timeout(remaining) {
            Ok(result) => results.push(result),
            Err(_) => break,
        }
    }
    // 保持入参顺序，判定表的"第几个"才好对齐（前端也按这个顺序展示证据）。
    results.sort_by_key(|(result, _rtt)| hosts.iter().position(|host| host == &result.host));
    Ok(results)
}

/// 单个 host 的一次探测：`-n 1 -w <timeout>`，从 NDJSON 里取 summary 计数 + tick 的 RTT。
fn run_single(exe: &Path, host: &str, timeout_ms: u32) -> (RoundResult, Option<f64>) {
    let timeout = timeout_ms.to_string();
    let mut command = Command::new(exe);
    command
        .args([
            "--target",
            host,
            "--format",
            "ndjson",
            "--mode",
            "icmp",
            "-n",
            "1",
            "-w",
            &timeout,
            "-l",
            "32",
            "--run-id",
            &format!("identity-{}-{}", now_epoch_ms(), host),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // 启动时会并发起 14 个短命进程；不隐藏控制台就是"14 个黑窗一闪而过"。
    crate::sidecar::hide_console(&mut command);
    let output = command.output();

    let stdout = match output {
        Ok(output) => String::from_utf8_lossy(&output.stdout).to_string(),
        Err(err) => {
            eprintln!("[identity] 启动探测进程失败（{host}）：{err}");
            return (
                RoundResult {
                    host: host.to_string(),
                    sent: 1,
                    recv: 0,
                },
                None,
            );
        }
    };

    let mut counts: Option<RoundResult> = None;
    let mut rtt_ms: Option<f64> = None;
    for line in stdout.lines() {
        if counts.is_none() && line.contains("\"summary\"") {
            if let Ok(parsed) = serde_json::from_str::<SummaryLine>(line) {
                if parsed.kind == "summary" {
                    counts = Some(RoundResult {
                        host: host.to_string(),
                        sent: parsed.samples_sent.max(1),
                        recv: parsed.samples_recv.min(parsed.samples_sent),
                    });
                }
            }
            continue;
        }
        // 取第一个"status = ok 且 rtt_ms 非 null"的 tick；超时包的 rtt_ms 是 null，跳过。
        if rtt_ms.is_none() && line.contains("\"tick\"") {
            if let Ok(parsed) = serde_json::from_str::<TickLine>(line) {
                if parsed.kind == "tick" && parsed.status == "ok" {
                    rtt_ms = parsed.rtt_ms;
                }
            }
        }
    }

    (
        counts.unwrap_or(RoundResult {
            host: host.to_string(),
            sent: 1,
            recv: 0,
        }),
        rtt_ms,
    )
}

/// 把一轮结果连同逐目标 RTT 压成证据：**先建 `hosts`，再由 `hosts` 汇总三组计数**。
///
/// 计数与明细只走一条路径，避免"明细说通了 7 个、计数说 6 个"这种自相矛盾。
/// 不在三组名单里的 host（`probe_round` 命令允许用户自选目标）不参与证据。
pub(crate) fn evidence_from_rounds(rounds: &[(RoundResult, Option<f64>)]) -> IdentityEvidence {
    let mut hosts: Vec<HostProbe> = Vec::with_capacity(rounds.len());
    for (round, rtt_ms) in rounds {
        let Some(group) = group_of(&round.host) else {
            continue;
        };
        let ok = round.recv > 0;
        hosts.push(HostProbe {
            host: round.host.clone(),
            group: group.to_string(),
            sent: round.sent,
            recv: round.recv,
            // 没有回包就不给"耗时"，绝不写 0。
            rtt_ms: if ok { *rtt_ms } else { None },
        });
    }

    let mut evidence = IdentityEvidence {
        hosts,
        ..IdentityEvidence::default()
    };
    for probe in &evidence.hosts {
        let ok = u32::from(probe.recv > 0);
        match probe.group.as_str() {
            "mainland" => {
                evidence.mainland_total += 1;
                evidence.mainland_recv += ok;
            }
            "overseas" => {
                evidence.overseas_total += 1;
                evidence.overseas_recv += ok;
            }
            _ => {
                evidence.blocked_total += 1;
                evidence.blocked_recv += ok;
            }
        }
    }
    evidence
}

/// 大陆组里的「境外特征」异常目标数（v0.7 / ui-spec §6.2）。
///
/// 逐个 `group == "mainland"` 的目标判定，**一个目标最多记 1 次**：
/// - `recv == 0`（单包超时）→ 异常，并且**不再看 RTT**（没回包就没有耗时可言）；
/// - `recv > 0` 且 `rtt_ms == Some(v)` 且 `v >= MAINLAND_SLOW_RTT_MS` → 异常；
/// - `recv > 0` 但 `rtt_ms == None` → **不异常**（无法证明它慢，不许猜）。
fn mainland_anomalies(evidence: &IdentityEvidence) -> u32 {
    evidence
        .hosts
        .iter()
        .filter(|probe| probe.group == "mainland")
        .filter(|probe| {
            if probe.recv == 0 {
                return true;
            }
            matches!(probe.rtt_ms, Some(rtt_ms) if rtt_ms >= MAINLAND_SLOW_RTT_MS)
        })
        .count() as u32
}

/// 判定表：只输出 `Some("global")` / `Some("mainland")` / `None`（待定）。
///
/// **按顺序判断，第一条命中即返回**（tech-spec §3.2.2 六 v0.7 / ui-spec §6.2 v0.15）：
/// 1. 大陆组回包不足 4/7 → 待定（本地线路本身有问题，判什么都不可信）；
/// 2. 大陆组「境外特征」异常 ≥ 2 个 → `global`（不需要受限组回包）；
/// 3. 受限组一个都没测出 → 待定（没有受限组证据）；
/// 4. 受限组 4/4 全通 → `global`；
/// 5. 其余 → `mainland`。
pub(crate) fn decide(evidence: &IdentityEvidence) -> Option<&'static str> {
    // 1. 大陆组不到 4/7：本地线路本身有问题，判什么都不可信 → 待定。
    if evidence.mainland_total == 0 || evidence.mainland_recv < MAINLAND_MIN_OK {
        return None;
    }
    // 2. 大陆组里「单包超时」或「单包 ≥ 140 ms」的目标 ≥ 2 个 → 境外特征（v0.15）。
    if mainland_anomalies(evidence) >= MAINLAND_BAD_MIN {
        return Some(IDENTITY_GLOBAL);
    }
    // 3. 受限组一个都没测出：没有"受限组是否可达"的证据，同样不下结论。
    if evidence.blocked_total == 0 {
        return None;
    }
    // 4. 受限组 4/4 全通 → 全球畅通。
    if evidence.blocked_recv >= BLOCKED_ALL_OK {
        return Some(IDENTITY_GLOBAL);
    }
    // 5. 其余（受限组 ≤ 3/4）→ 境内畅通。
    Some(IDENTITY_MAINLAND)
}

/// 跑一轮并落库；身份变化时写 `identity_changes`、发 `identity:changed`、更新采集快照。
pub(crate) fn recheck(app: &AppHandle, db: &Db) -> Result<IdentityVerdict, ProbeError> {
    let exe = sidecar::resolve_sidecar_path(app).ok_or_else(|| {
        ProbeError::new_local(
            "SIDECAR_SPAWN_FAILED",
            "未找到 netprobe 可执行文件，无法判定网络身份",
            false,
        )
    })?;

    let mut hosts: Vec<String> = Vec::with_capacity(14);
    hosts.extend(MAINLAND_HOSTS.iter().map(|host| host.to_string()));
    hosts.extend(OVERSEAS_HOSTS.iter().map(|host| host.to_string()));
    hosts.extend(BLOCKED_HOSTS.iter().map(|host| host.to_string()));

    let rounds = probe_round_with_rtt(&exe, &hosts, ROUND_TIMEOUT_MS)?;
    let evidence = evidence_from_rounds(&rounds);
    let identity = decide(&evidence).map(str::to_string);
    let verdict = IdentityVerdict {
        identity: identity.clone(),
        decided_at: Some(now_epoch_ms()),
        evidence,
        mode: "auto".to_string(),
    };

    let previous = db.record_identity(&verdict)?;
    if let Some(value) = &identity {
        // 后续分钟记录带上身份快照；待定时不覆盖（宁可留 pending 也不写假值）。
        monitor::set_identity_snapshot(value);
    }
    if previous != identity {
        if let Err(err) = app.emit(EVENT_IDENTITY_CHANGED, &verdict) {
            eprintln!("[identity] 广播身份变化失败（忽略）：{err}");
        }
    }
    Ok(verdict)
}

/// 读上次判定（未判定时返回 `identity = None`，前端显示"身份待定"）。
pub(crate) fn current(db: &Db) -> Result<IdentityVerdict, ProbeError> {
    Ok(db.load_identity()?.unwrap_or(IdentityVerdict {
        identity: None,
        decided_at: None,
        evidence: IdentityEvidence::default(),
        mode: "auto".to_string(),
    }))
}

/// 启动阶段：读历史身份（用于恢复分钟记录的 `identity` 快照），再异步判定一轮。
///
/// 判定放后台线程：14 个进程最坏 1.5 s，不能让窗口白屏等它。
pub(crate) fn bootstrap(app: AppHandle, db: Db) {
    if let Ok(Some(saved)) = db.load_identity() {
        if let Some(identity) = saved.identity {
            monitor::set_identity_snapshot(&identity);
        }
    }
    thread::spawn(move || match recheck(&app, &db) {
        Ok(verdict) => eprintln!(
            "[identity] 判定完成：{:?}（大陆 {}/{}, 海外 {}/{}, 封锁 {}/{})",
            verdict.identity,
            verdict.evidence.mainland_recv,
            verdict.evidence.mainland_total,
            verdict.evidence.overseas_recv,
            verdict.evidence.overseas_total,
            verdict.evidence.blocked_recv,
            verdict.evidence.blocked_total,
        ),
        Err(err) => eprintln!("[identity] 判定失败（忽略）：{}", err.message),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round(host: &str, recv: u32) -> RoundResult {
        RoundResult {
            host: host.to_string(),
            sent: 1,
            recv,
        }
    }

    /// 造一轮完整探测结果（14 个目标，顺序与 `recheck` 一致：境内 7 → 海外 3 → 受限 4）。
    /// 前 N 个目标回包 → `recv = 1` 并带一个假 RTT；其余 `recv = 0` 且 `rtt_ms = None`。
    fn rounds(mainland_recv: u32, overseas_recv: u32, blocked_recv: u32) -> Vec<(RoundResult, Option<f64>)> {
        let mut results = Vec::new();
        for (index, host) in MAINLAND_HOSTS.iter().enumerate() {
            let ok = (index as u32) < mainland_recv;
            results.push((round(host, u32::from(ok)), ok.then_some(10.0 + index as f64)));
        }
        for (index, host) in OVERSEAS_HOSTS.iter().enumerate() {
            let ok = (index as u32) < overseas_recv;
            results.push((round(host, u32::from(ok)), ok.then_some(200.0 + index as f64)));
        }
        for (index, host) in BLOCKED_HOSTS.iter().enumerate() {
            let ok = (index as u32) < blocked_recv;
            results.push((round(host, u32::from(ok)), ok.then_some(300.0 + index as f64)));
        }
        results
    }

    fn evidence(mainland_recv: u32, overseas_recv: u32, blocked_recv: u32) -> IdentityEvidence {
        evidence_from_rounds(&rounds(mainland_recv, overseas_recv, blocked_recv))
    }

    /// 同 `rounds`，但**逐个大陆目标**指定 `(recv, rtt_ms)`。
    ///
    /// `rounds(mainland_recv, ..)` 只能造"前 N 个通、RTT = 10 + index"，造不出
    /// 「第 5 个超时」和「慢目标」，境外特征那几条用例必须走这里；海外/受限两组仍沿用
    /// `rounds` 的造法（`mainland` 传 `&[]` 就等于原样）。
    fn rounds_with_mainland(
        mainland: &[(u32, Option<f64>)],
        overseas_recv: u32,
        blocked_recv: u32,
    ) -> Vec<(RoundResult, Option<f64>)> {
        let mut results = rounds(0, overseas_recv, blocked_recv);
        for (index, (recv, rtt_ms)) in mainland.iter().enumerate() {
            results[index] = (round(MAINLAND_HOSTS[index], *recv), if *recv > 0 { *rtt_ms } else { None });
        }
        results
    }

    fn evidence_with_mainland(
        mainland: &[(u32, Option<f64>)],
        blocked_recv: u32,
    ) -> IdentityEvidence {
        evidence_from_rounds(&rounds_with_mainland(mainland, 0, blocked_recv))
    }

    /// 7 个大陆目标全通、RTT 全为 `rtt_ms`。
    fn all_mainland_at(rtt_ms: f64) -> Vec<(u32, Option<f64>)> {
        vec![(1, Some(rtt_ms)); MAINLAND_HOSTS.len()]
    }

    // ---- 判定表 v2：只有受限组 4/4 全通才判全球畅通 ----

    #[test]
    fn global_only_when_all_four_blocked_hosts_reachable() {
        let ev = evidence(7, 3, 4);
        assert_eq!(ev.blocked_recv, 4);
        assert_eq!(ev.blocked_total, 4);
        assert_eq!(decide(&ev), Some(IDENTITY_GLOBAL), "受限组 4/4 全通 → 全球畅通");
    }

    #[test]
    fn mainland_when_three_of_four_blocked_hosts_reachable() {
        let ev = evidence(7, 3, 3);
        assert_eq!(decide(&ev), Some(IDENTITY_MAINLAND), "受限组 3/4（有一个不通）→ 境内");
    }

    #[test]
    fn mainland_when_one_of_four_blocked_hosts_reachable() {
        // v2 关键变化：不足全通就不落灰区，直接判境内。
        let ev = evidence(7, 3, 1);
        assert_eq!(decide(&ev), Some(IDENTITY_MAINLAND), "受限组 1/4 → 境内，不再是待定");
    }

    #[test]
    fn mainland_when_no_blocked_host_reachable() {
        let ev = evidence(7, 3, 0);
        assert_eq!(decide(&ev), Some(IDENTITY_MAINLAND), "受限组 0/4 → 境内");
    }

    #[test]
    fn pending_when_mainland_only_three_of_seven() {
        let ev = evidence(3, 3, 4);
        assert_eq!(ev.mainland_recv, 3);
        assert_eq!(decide(&ev), None, "大陆组 3/7 说明本地线路本身有问题，连境内都不判");
    }

    #[test]
    fn pending_when_nothing_probed() {
        let ev = evidence_from_rounds(&[]);
        assert_eq!(ev.mainland_total, 0);
        assert!(ev.hosts.is_empty());
        assert_eq!(decide(&ev), None, "一个目标都没测出来时不能瞎判");
    }

    #[test]
    fn overseas_group_does_not_change_verdict() {
        // 海外组全灭：判定表只吃大陆组与受限组，结论不变。
        let ev = evidence(7, 0, 4);
        assert_eq!(ev.overseas_recv, 0);
        assert_eq!(decide(&ev), Some(IDENTITY_GLOBAL), "海外组不参与判定");
        let ev = evidence(7, 0, 0);
        assert_eq!(decide(&ev), Some(IDENTITY_MAINLAND), "海外组不参与判定");
    }

    #[test]
    fn pending_when_blocked_group_not_probed_at_all() {
        // 只测了大陆组：没有"是否在境外"的证据，不下结论。
        let results: Vec<(RoundResult, Option<f64>)> = MAINLAND_HOSTS
            .iter()
            .map(|host| (round(host, 1), Some(12.0)))
            .collect();
        let ev = evidence_from_rounds(&results);
        assert_eq!(ev.mainland_recv, 7);
        assert_eq!(ev.blocked_total, 0);
        assert_eq!(decide(&ev), None);
    }

    // ---- 逐目标证据 ----

    #[test]
    fn hosts_keep_probe_order_and_counts_are_summed_from_hosts() {
        let ev = evidence(6, 2, 1);
        let hosts: Vec<(&str, &str)> = ev
            .hosts
            .iter()
            .map(|probe| (probe.host.as_str(), probe.group.as_str()))
            .collect();
        assert_eq!(hosts.len(), 14, "14 个目标都要留明细");
        assert_eq!(
            hosts.iter().map(|(host, _)| *host).collect::<Vec<_>>(),
            MAINLAND_HOSTS
                .iter()
                .chain(OVERSEAS_HOSTS.iter())
                .chain(BLOCKED_HOSTS.iter())
                .copied()
                .collect::<Vec<_>>(),
            "顺序固定为 境内 7 → 海外 3 → 受限 4"
        );
        assert_eq!(&hosts[0..7].iter().map(|(_, g)| *g).collect::<Vec<_>>(), &vec!["mainland"; 7]);
        assert_eq!(&hosts[7..10].iter().map(|(_, g)| *g).collect::<Vec<_>>(), &vec!["overseas"; 3]);
        assert_eq!(&hosts[10..14].iter().map(|(_, g)| *g).collect::<Vec<_>>(), &vec!["blocked"; 4]);

        // 计数必须等于 hosts 的汇总，不能各算一遍。
        let counted = |group: &str| ev.hosts.iter().filter(|p| p.group == group && p.recv > 0).count() as u32;
        assert_eq!((ev.mainland_recv, ev.mainland_total), (counted("mainland"), 7));
        assert_eq!((ev.overseas_recv, ev.overseas_total), (counted("overseas"), 3));
        assert_eq!((ev.blocked_recv, ev.blocked_total), (counted("blocked"), 4));
        assert_eq!((ev.mainland_recv, ev.overseas_recv, ev.blocked_recv), (6, 2, 1));
    }

    #[test]
    fn unreachable_host_has_no_rtt() {
        let ev = evidence(7, 3, 0);
        let blocked: Vec<&HostProbe> = ev.hosts.iter().filter(|p| p.group == "blocked").collect();
        assert_eq!(blocked.len(), 4);
        for probe in blocked {
            assert_eq!(probe.recv, 0);
            assert!(probe.rtt_ms.is_none(), "不回包时 rtt_ms 必须是 None，不许写 0");
        }
        let reachable = &ev.hosts[0];
        assert_eq!(reachable.recv, 1);
        assert_eq!(reachable.rtt_ms, Some(10.0));
    }

    #[test]
    fn hosts_outside_the_three_groups_are_ignored() {
        let results = vec![
            (round("203.0.113.9", 1), Some(5.0)),
            (round(MAINLAND_HOSTS[0], 1), Some(9.0)),
        ];
        let ev = evidence_from_rounds(&results);
        assert_eq!(ev.hosts.len(), 1, "自选目标不参与身份证据");
        assert_eq!(ev.hosts[0].host, MAINLAND_HOSTS[0]);
        assert_eq!(ev.mainland_total, 1);
    }

    // ---- 判定表 v0.15：大陆组「境外特征」（超时或 ≥ 140 ms）≥ 2 个就判境外 ----

    #[test]
    fn global_when_every_mainland_target_is_slow_even_with_one_blocked_host() {
        // 境外特征不靠受限组：受限组 1/4 也照样判境外。
        let ev = evidence_with_mainland(&all_mainland_at(300.0), 1);
        assert_eq!(ev.mainland_recv, 7);
        assert_eq!(ev.blocked_recv, 1);
        assert_eq!(
            mainland_anomalies(&ev),
            7,
            "7 个目标全 300 ms，每个都要记 1 个异常"
        );
        assert_eq!(
            decide(&ev),
            Some(IDENTITY_GLOBAL),
            "7 个大陆目标全 300 ms 已满额境外特征，不许因为受限组只通 1 个就判境内"
        );
    }

    #[test]
    fn global_when_two_mainland_targets_time_out() {
        // 5 通 + 2 超时（超时的是第 6、7 个，`rounds` 造不出这个形状）。
        let mainland = [
            (1, Some(20.0)),
            (1, Some(21.0)),
            (1, Some(22.0)),
            (1, Some(23.0)),
            (1, Some(24.0)),
            (0, None),
            (0, None),
        ];
        let ev = evidence_with_mainland(&mainland, 0);
        assert_eq!(ev.mainland_recv, 5);
        assert_eq!(
            mainland_anomalies(&ev),
            2,
            "两个超时各记 1 个异常，合计 2"
        );
        assert_eq!(
            decide(&ev),
            Some(IDENTITY_GLOBAL),
            "异常 2 个已达门槛，受限组 0/4 也不影响判境外"
        );
    }

    #[test]
    fn global_when_one_slow_and_one_timeout_add_up_to_two() {
        // 6 通（第 4 个 150 ms）+ 1 个超时：慢与超时必须合并计数。
        let mainland = [
            (1, Some(20.0)),
            (1, Some(20.0)),
            (1, Some(20.0)),
            (1, Some(150.0)),
            (1, Some(20.0)),
            (1, Some(20.0)),
            (0, None),
        ];
        let ev = evidence_with_mainland(&mainland, 0);
        assert_eq!(ev.mainland_recv, 6);
        assert_eq!(
            mainland_anomalies(&ev),
            2,
            "150 ms 记 1 个 + 超时记 1 个 = 2，不能只算其中一类"
        );
        assert_eq!(
            decide(&ev),
            Some(IDENTITY_GLOBAL),
            "慢和超时合起来到 2 个就判境外"
        );
    }

    #[test]
    fn mainland_when_only_one_mainland_target_is_slow() {
        // 7/7 全通：只有 1 个 200 ms，另有 1 个拿不到 RTT（不许算异常）。
        let mainland = [
            (1, Some(20.0)),
            (1, Some(20.0)),
            (1, None),
            (1, Some(200.0)),
            (1, Some(20.0)),
            (1, Some(20.0)),
            (1, Some(20.0)),
        ];
        let ev = evidence_with_mainland(&mainland, 0);
        assert_eq!(ev.mainland_recv, 7);
        assert_eq!(
            mainland_anomalies(&ev),
            1,
            "只有 1 个目标慢 → 只记 1 个异常；有回包但 rtt_ms=None 的目标不许记异常"
        );
        assert_eq!(
            decide(&ev),
            Some(IDENTITY_MAINLAND),
            "1 个异常不到 2 的门槛，受限组 0/4 时判境内，不许误判境外"
        );
    }

    #[test]
    fn global_when_mainland_rtt_is_exactly_140() {
        let ev = evidence_with_mainland(&all_mainland_at(140.0), 0);
        assert_eq!(
            mainland_anomalies(&ev),
            7,
            "140.0 属于 >= 140，7 个目标都要记异常"
        );
        assert_eq!(
            decide(&ev),
            Some(IDENTITY_GLOBAL),
            "140.0 属于 >= 140，必须判境外（边界含等于）"
        );
    }

    #[test]
    fn mainland_when_mainland_rtt_is_139_9() {
        let ev = evidence_with_mainland(&all_mainland_at(139.9), 0);
        assert_eq!(
            mainland_anomalies(&ev),
            0,
            "139.9 < 140，一个异常都不能记"
        );
        assert_eq!(
            decide(&ev),
            Some(IDENTITY_MAINLAND),
            "差 0.1 ms 不算慢，判境内"
        );
    }

    #[test]
    fn pending_beats_global_feature_when_mainland_recv_is_only_three() {
        // 大陆只回 3 个（其余 4 个超时），受限组却是 4/4：待定必须优先。
        let mainland = [
            (1, Some(20.0)),
            (1, Some(20.0)),
            (1, Some(20.0)),
            (0, None),
            (0, None),
            (0, None),
            (0, None),
        ];
        let ev = evidence_with_mainland(&mainland, 4);
        assert_eq!(ev.mainland_recv, 3);
        assert_eq!(ev.blocked_recv, 4);
        assert!(mainland_anomalies(&ev) >= MAINLAND_BAD_MIN);
        assert_eq!(
            decide(&ev),
            None,
            "大陆组 3/7 不够卫生门槛，待定优先于境外特征，也不许因受限组 4/4 判全球"
        );
    }

    #[test]
    fn global_via_blocked_group_when_mainland_is_all_fast() {
        let ev = evidence_with_mainland(&all_mainland_at(20.0), 4);
        assert_eq!(mainland_anomalies(&ev), 0);
        assert_eq!(
            decide(&ev),
            Some(IDENTITY_GLOBAL),
            "旧兜底路径没坏：大陆全快且受限组 4/4 全通仍判全球畅通"
        );
    }

    #[test]
    fn mainland_via_blocked_group_when_mainland_is_all_fast() {
        let ev = evidence_with_mainland(&all_mainland_at(20.0), 3);
        assert_eq!(
            decide(&ev),
            Some(IDENTITY_MAINLAND),
            "旧兜底路径没坏：大陆全快、受限组 3/4 判境内"
        );
    }
}
