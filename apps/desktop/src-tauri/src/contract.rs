//! 冻结的跨层类型 —— `docs/tech-spec.md` **3.4** 的 Rust / serde 镜像。
//!
//! 契约规则（违反即视为契约变更）：
//! - 字段名、类型、枚举值、可空性**必须**与 tech-spec 3.4、《`shared/protocol/ndjson.schema.json`》逐字一致；
//! - 增删字段或改可空性 → 先改 tech-spec 3.4 与 Schema，再改本文件（tech-spec 第 7 节自查第 ① 条）；
//! - RTT 类字段一律 `Option<f64>`，**禁止用 `0.0` 填充超时 / 不可达**；
//! - `timestamp` / `created_at` / `started_at` / `finished_at` 均为 Unix epoch **毫秒**（`i64`），不使用 RFC3339。
//!
//! 当前状态：M1 契约文件（仓库尚无 Cargo 工程，未编译验证；M2 建 `apps/desktop/src-tauri` 骨架后
//! 以 `cargo test -p netqualitycheck-desktop contract` 验证本文件的单测）。

use serde::{Deserialize, Serialize};

/// 契约版本，当前固定为 1（缺省视为 1）。
pub const SCHEMA_VERSION: u8 = 1;

/// 探测协议；MVP 只产出 `icmp`，`tcp` / `udp` 为后续版本预留值。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProbeProtocol {
    Icmp,
    Tcp,
    Udp,
}

/// 单次采样 / 单跳结果状态；枚举只允许扩展，不删改已有值。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProbeStatus {
    Ok,
    Timeout,
    Unreachable,
    Error,
}

/// run / 目标级权威终态，由 Rust 侧判定（Go 的 `summary` 到达时记为 `Completed`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunStatus {
    Completed,
    Cancelled,
    Aborted,
    Failed,
}

/// NDJSON 行判别标签（每个类型只接受自己的标签，防止错拼）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TickTag {
    Tick,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HopTag {
    Hop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SummaryTag {
    Summary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ErrorTag {
    Error,
}

impl Default for TickTag {
    fn default() -> Self {
        Self::Tick
    }
}

impl Default for HopTag {
    fn default() -> Self {
        Self::Hop
    }
}

impl Default for SummaryTag {
    fn default() -> Self {
        Self::Summary
    }
}

impl Default for ErrorTag {
    fn default() -> Self {
        Self::Error
    }
}

/// 1) 单次探测采样 —— NDJSON `type:"tick"`，经 `probe:tick` 转发，批量写入时序表。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TickEvent {
    #[serde(rename = "type", default)]
    pub event_type: TickTag,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schema_version: Option<u8>,
    pub run_id: String,
    /// Unix epoch ms（UTC）
    pub timestamp: i64,
    /// 目标域名 / IP，与 Go 收到的输入保持一致
    pub target: String,
    pub protocol: ProbeProtocol,
    pub status: ProbeStatus,
    /// `status != Ok` 时必须为 `None`（序列化为 `null`）
    pub rtt_ms: Option<f64>,
    /// 仅 icmp 有意义；tcp / udp 普通探测恒为 `None`
    pub ttl: Option<u32>,
}

/// 2) 路由逐跳明细 —— NDJSON `type:"hop"`；**MVP 不产出**，定义仅为避免后续改 Schema。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HopEvent {
    #[serde(rename = "type", default)]
    pub event_type: HopTag,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schema_version: Option<u8>,
    pub run_id: String,
    pub timestamp: i64,
    pub target: String,
    /// trace 底层发包协议；与 `TickEvent::protocol` 同枚举
    pub protocol: ProbeProtocol,
    /// 跳序号，从 1 开始
    pub hop: u32,
    /// 超时跳无响应 IP 时为 `None`
    pub ip: Option<String>,
    pub status: ProbeStatus,
    /// 超时跳为 `None`，禁止填 `0.0`
    pub rtt_ms: Option<f64>,
    /// 预留字段：MVP 恒为 `None`（允许缺省该键）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asn: Option<String>,
    /// 预留字段：MVP 恒为 `None`（允许缺省该键）；启用富化前不冻结子结构
    #[serde(skip_serializing_if = "Option::is_none")]
    pub geo: Option<serde_json::Value>,
}

/// 3) 单目标汇总 / 历史记录核心行。
///
/// 粒度：一行 = 一个 `(run_id, target)`，SQLite 主键为复合键 `(run_id, target)`。
/// 一次 run 有 N 个目标、正常结束时落 N 行；取消 / 中止时仅已产生采样的目标落真实汇总
/// （`status` 取 Rust 权威终态），未开始或未完成的目标**不落行**。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunSummary {
    #[serde(rename = "type", default)]
    pub event_type: SummaryTag,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schema_version: Option<u8>,
    pub run_id: String,
    pub target: String,
    pub protocol: ProbeProtocol,
    pub status: RunStatus,
    /// 落库时间：历史列表排序与自动清理字段
    pub created_at: i64,
    /// 该目标首次采样时间；无采样为 `None`
    pub started_at: Option<i64>,
    /// 汇总生成 / run 终态时间
    pub finished_at: Option<i64>,
    /// 仅统计 `status = Ok` 的样本
    pub min_ms: Option<f64>,
    /// ok 样本的算术平均
    pub avg_ms: Option<f64>,
    /// ok 样本 RTT 的最近秩法（nearest-rank）第 95 百分位；ok 样本数为 0 时 `None`
    pub p95_ms: Option<f64>,
    /// 0..1（0.125 = 12.5%）；分母为 `samples_sent`，`samples_sent = 0` 时记 `0.0`
    pub loss_rate: f64,
    pub samples_sent: u64,
    pub samples_recv: u64,
    /// `status = Failed` 时填写，其余为 `None`
    pub error: Option<ProbeError>,
}

/// 4) 标准化错误 —— NDJSON `type:"error"`；Rust 本地错误经 Command 返回同一结构。
///
/// `code` 取值限于 `shared/protocol/error-codes.md`（由 tech-spec 3.5 派生）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProbeError {
    #[serde(rename = "type", default)]
    pub event_type: ErrorTag,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schema_version: Option<u8>,
    /// Sidecar 启动前的错误允许为 `None`
    pub run_id: Option<String>,
    pub timestamp: i64,
    /// 与具体目标无关的全局错误为 `None`
    pub target: Option<String>,
    /// 稳定机器码，前端按 code 映射中文文案
    pub code: String,
    /// 技术细节，仅用于日志与“详情”，不作为正式 UI 文案契约
    pub message: String,
    pub recoverable: bool,
}

impl ProbeError {
    /// 构造一个“无 run 上下文”的本地错误（如启动失败、参数校验）。
    pub fn new_local(code: impl Into<String>, message: impl Into<String>, recoverable: bool) -> Self {
        Self {
            event_type: ErrorTag::Error,
            schema_version: Some(SCHEMA_VERSION),
            run_id: None,
            timestamp: now_epoch_ms(),
            target: None,
            code: code.into(),
            message: message.into(),
            recoverable,
        }
    }
}

/// 当前时间（Unix epoch 毫秒）；`std` 环境使用系统时钟。
pub fn now_epoch_ms() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// 应用层类型（tech-spec §3.2.2 常驻采集契约）。
//
// 这些类型**不进 NDJSON Schema**（它们从不出现在 netprobe stdout），只镜像在
// `contract.rs` / `contract.ts`。新增时不得改动上方的 `TickEvent` / `HopEvent` /
// `RunSummary` / `ProbeError` 四个冻结类型。
// ---------------------------------------------------------------------------

/// `start_monitor` 的入参（tech-spec §3.2.2 二）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorConfig {
    /// 纯 host 列表（"mi.cn" / "8.8.8.8"）；不带 region、不带身份。
    pub targets: Vec<String>,
    /// 200..=60000，默认 500（tech-spec §3.2.2 二；v2 从 1000 收紧）
    #[serde(default = "default_monitor_interval_ms")]
    pub interval_ms: u32,
    /// 100..=60000，默认 4000
    #[serde(default = "default_monitor_timeout_ms")]
    pub timeout_ms: u32,
    /// 0..=65500，默认 32
    #[serde(default = "default_monitor_size")]
    pub size: u32,
}

/// 常驻采集默认间隔（tech-spec §3.2.2 二：默认 500 ms，合法 200–60000；v2 从 1000 收紧）。
fn default_monitor_interval_ms() -> u32 {
    500
}

fn default_monitor_timeout_ms() -> u32 {
    4000
}

fn default_monitor_size() -> u32 {
    32
}

/// `start_monitor` 的返回（tech-spec §3.2.2 三：`{ monitor_id, started_at, targets }`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorHandle {
    pub monitor_id: String,
    /// Unix epoch ms
    pub started_at: i64,
    pub targets: Vec<String>,
}

/// 监控会话状态（tech-spec §3.2.2 三：`{ running, paused, started_at, targets, degraded }`）。
///
/// 无会话时 `started_at = null`、`targets = []`、`degraded = []`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorState {
    pub running: bool,
    pub paused: bool,
    pub started_at: Option<i64>,
    pub targets: Vec<String>,
    /// 当前处于降级态的目标（重试 3 次仍崩溃 / 解析失败）；恢复后自动移除。
    #[serde(default)]
    pub degraded: Vec<DegradedTarget>,
}

/// 单目标降级原因（tech-spec §3.2.2 三：`{ host, reason, code }`）。
///
/// `code` 取自冻结错误码表，`reason` 为内核 stderr 摘要（≤200 字节）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DegradedTarget {
    pub host: String,
    pub reason: String,
    pub code: String,
}

/// 分钟记录（tech-spec §3.2.2 五表的列名 + 八：应用层类型，不进 NDJSON Schema）。
///
/// `success_rate` 必须等于 `recv / sent`（`recv = 0` → 0.0，`recv = sent` → 1.0）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MinuteRecord {
    pub host: String,
    /// 该分钟对齐起点，epoch ms，整分钟
    pub minute_start: i64,
    /// 该分钟第一包实际发出时间，epoch ms
    pub first_packet_at: i64,
    /// `> 0`（`sent == 0` 的分钟不写行）
    pub sent: u32,
    pub recv: u32,
    /// 0.0–1.0 闭区间
    pub success_rate: f64,
    pub rtt_min: Option<f64>,
    pub rtt_avg: Option<f64>,
    pub rtt_p95: Option<f64>,
    /// 该分钟所属采集会话的身份快照（落库时由 Rust 补写，内核不产出）
    pub identity: String,
}

/// 窗口内"连续非 ok"的段数与最长段（单位：包）；只对 `1m/10m/30m` 计算。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeoutRuns {
    pub count: u32,
    pub max_len: u32,
}

/// 单目标 / 合并后的窗口统计（tech-spec §3.2.2 三）。
///
/// `sent == 0` 时除 `host` 外全部为 `None`（前端显示 `—`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TargetStat {
    pub host: String,
    pub sent: u64,
    pub recv: u64,
    pub success_rate: Option<f64>,
    pub rtt_p50: Option<f64>,
    pub rtt_p95: Option<f64>,
    /// 最近 24 小时分钟级 `rtt_p95` 再取一次 P95；有效点 < 60 时为 `None`
    pub baseline_p95_ms: Option<f64>,
    pub timeout_runs: Option<TimeoutRuns>,
    /// 最近**连续失败**的包数（最近一包 ok 则为 0；无样本为 0）。v0.11：内存态，不落库
    pub consecutive_fail: u32,
    /// 距最近一次 tick 的毫秒数；本次会话该目标从未出包为 `None`。v0.11：内存态，不落库
    pub silent_ms: Option<u64>,
}

/// `query_window_stats` 的返回；`hosts = Some(..)` 时 `targets` 为空、只有 `total`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowStats {
    pub targets: Vec<TargetStat>,
    pub total: TargetStat,
}

/// `query_timeline` 的返回点（tech-spec §3.2.2 三：`{ t, rtt_p50, lost, sent }`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bucket {
    /// 桶起点，epoch ms
    pub t: i64,
    pub rtt_p50: Option<f64>,
    pub lost: u32,
    pub sent: u32,
}

/// `probe_round` 的单个目标结果（tech-spec §3.2.2 三：`{ host, sent, recv }`）。
///
/// 判定轮的短命进程结果**不进统计、不落 `minute_records`**，只用来算身份。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoundResult {
    pub host: String,
    pub sent: u32,
    pub recv: u32,
}

/// 身份判定证据里的**单个目标**明细（tech-spec §3.2.2 三 / 六，v2 新增）。
///
/// 供设置页「查看日志」（ui-spec §6.6）逐目标核对"哪几个通、哪几个不通"。
/// `rtt_ms` 是单包 RTT，**不回包时为 `None`，禁止写 `0`**。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostProbe {
    pub host: String,
    /// "mainland" | "overseas" | "blocked"
    pub group: String,
    pub sent: u32,
    pub recv: u32,
    /// 单包 RTT（ms）；不回包时为 `None`，**不许写 0**
    pub rtt_ms: Option<f64>,
}

/// 身份判定证据：三组各回了几个（tech-spec §3.2.2 六）+ 逐目标明细。
///
/// `hosts` 顺序固定为"境内 7 → 海外 3 → 受限 3"；三组计数由 `hosts` 汇总得出，
/// 不再由两条路径各算一遍。`#[serde(default)]` 保证旧版 JSON（无 `hosts`）仍能反序列化。
///
/// **注意 `Eq`**：`HostProbe::rtt_ms` 是 `f64`，所以本类型只能 `PartialEq`。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct IdentityEvidence {
    pub mainland_recv: u32,
    pub mainland_total: u32,
    pub overseas_recv: u32,
    pub overseas_total: u32,
    pub blocked_recv: u32,
    pub blocked_total: u32,
    /// 逐目标明细（旧库 `evidence_json IS NULL` 时为空 `Vec`）
    #[serde(default)]
    pub hosts: Vec<HostProbe>,
}

/// 身份判定结论（tech-spec §3.2.2 三：`{ identity, decided_at, evidence, mode }`）。
///
/// `identity` 内部值只用 `"mainland"` / `"global"`，**待定为 `None`**；
/// 不含 `"pending"` —— 那是落库时 `minute_records.identity` 的占位值，不是用户身份。
///
/// **注意 `Eq`**：`evidence` 含 `f64`（`HostProbe::rtt_ms`），所以只能 `PartialEq`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IdentityVerdict {
    pub identity: Option<String>,
    /// 从未判定时为 `None`
    pub decided_at: Option<i64>,
    pub evidence: IdentityEvidence,
    /// `"auto"`（启动判定）/ `"manual"`（设置页指定的身份）
    pub mode: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUN: &str = "3f2b1f7e-9c4d-4a86-9b1e-0d5c7a2f4b31";

    #[test]
    fn tick_ok_round_trip() {
        let ev = TickEvent {
            event_type: TickTag::Tick,
            schema_version: Some(SCHEMA_VERSION),
            run_id: RUN.into(),
            timestamp: 1_797_645_600_000,
            target: "example.com".into(),
            protocol: ProbeProtocol::Icmp,
            status: ProbeStatus::Ok,
            rtt_ms: Some(23.41),
            ttl: Some(54),
        };
        let line = serde_json::to_string(&ev).unwrap();
        assert!(line.contains("\"type\":\"tick\""));
        assert!(line.contains("\"status\":\"ok\""));
        let back: TickEvent = serde_json::from_str(&line).unwrap();
        assert_eq!(ev, back);
    }

    #[test]
    fn tick_timeout_serializes_null_rtt() {
        let ev = TickEvent {
            event_type: TickTag::Tick,
            schema_version: None,
            run_id: RUN.into(),
            timestamp: 1_797_645_602_000,
            target: "203.0.113.7".into(),
            protocol: ProbeProtocol::Icmp,
            status: ProbeStatus::Timeout,
            rtt_ms: None,
            ttl: None,
        };
        let line = serde_json::to_string(&ev).unwrap();
        assert!(line.contains("\"rtt_ms\":null"), "超时必须输出 null 而不是 0: {line}");
        assert!(!line.contains("schema_version"), "缺省时应省略键: {line}");
    }

    #[test]
    fn summary_failed_carries_error() {
        let ev = RunSummary {
            event_type: SummaryTag::Summary,
            schema_version: Some(SCHEMA_VERSION),
            run_id: RUN.into(),
            target: "no-such-host.example".into(),
            protocol: ProbeProtocol::Icmp,
            status: RunStatus::Failed,
            created_at: 1_797_645_660_006,
            started_at: None,
            finished_at: Some(1_797_645_600_003),
            min_ms: None,
            avg_ms: None,
            p95_ms: None,
            loss_rate: 0.0,
            samples_sent: 0,
            samples_recv: 0,
            error: Some(ProbeError {
                event_type: ErrorTag::Error,
                schema_version: Some(SCHEMA_VERSION),
                run_id: Some(RUN.into()),
                timestamp: 1_797_645_600_003,
                target: Some("no-such-host.example".into()),
                code: "DNS_RESOLVE_FAILED".into(),
                message: "lookup no-such-host.example: no such host".into(),
                recoverable: true,
            }),
        };
        let line = serde_json::to_string(&ev).unwrap();
        assert!(line.contains("\"status\":\"failed\""));
        assert!(line.contains("DNS_RESOLVE_FAILED"));
        let back: RunSummary = serde_json::from_str(&line).unwrap();
        assert_eq!(ev, back);
    }

    #[test]
    fn local_error_has_no_run_context() {
        let err = ProbeError::new_local("SIDECAR_SPAWN_FAILED", "os error 2", false);
        assert!(err.run_id.is_none());
        assert!(err.target.is_none());
        let line = serde_json::to_string(&err).unwrap();
        assert!(line.contains("\"type\":\"error\""));
        assert!(line.contains("\"run_id\":null"));
        assert!(line.contains("\"recoverable\":false"));
    }

    #[test]
    fn rejects_wrong_tag_and_unknown_field() {
        let wrong_tag = r#"{"type":"hop","run_id":"r","timestamp":1,"target":"t","protocol":"icmp","status":"ok","rtt_ms":1.0,"ttl":1}"#;
        assert!(serde_json::from_str::<TickEvent>(wrong_tag).is_err(), "tick 不得接受 type:hop");

        let unknown = r#"{"type":"tick","run_id":"r","timestamp":1,"target":"t","protocol":"icmp","status":"ok","rtt_ms":1.0,"ttl":1,"loss_rate":0.1}"#;
        assert!(serde_json::from_str::<TickEvent>(unknown).is_err(), "未冻结字段必须被拒绝");
    }

    #[test]
    fn identity_evidence_reads_legacy_json_without_hosts() {
        // v3 之前的库里只有三组计数，没有 hosts 键 —— 必须还能反序列化。
        let legacy = r#"{"mainland_recv":7,"mainland_total":7,"overseas_recv":3,
                        "overseas_total":3,"blocked_recv":0,"blocked_total":3}"#;
        let evidence: IdentityEvidence = serde_json::from_str(legacy).expect("旧 JSON 必须兼容");
        assert_eq!(evidence.mainland_recv, 7);
        assert!(evidence.hosts.is_empty(), "旧库没有逐目标明细");
    }

    #[test]
    fn host_probe_without_reply_serializes_null_rtt() {
        let probe = HostProbe {
            host: "x.com".into(),
            group: "blocked".into(),
            sent: 1,
            recv: 0,
            rtt_ms: None,
        };
        let line = serde_json::to_string(&probe).unwrap();
        assert!(line.contains("\"rtt_ms\":null"), "不回包必须 null 而不是 0: {line}");

        let ok = HostProbe {
            rtt_ms: Some(12.4),
            recv: 1,
            ..probe
        };
        let line = serde_json::to_string(&ok).unwrap();
        assert!(line.contains("\"rtt_ms\":12.4"), "有回包时写真实 RTT: {line}");
    }
}
