//! 5 个 Tauri Command（tech-spec §3.2.1「Tauri Command」表，名字与入参冻结）。
//!
//! 前端只会：`invoke('start_probe', { params })`、`invoke('cancel_probe', { runId })`、
//! `invoke('query_runs', { page, pageSize })`、`invoke('query_run_ticks', { runId, target })`、
//! `invoke('cleanup_history', { retentionDays, maxRuns })`。
//! Tauri v2 默认把 JS 的 camelCase 形参映射到 Rust 的 snake_case，**不要**加
//! `#[tauri::command(rename_all = "snake_case")]` 破坏默认行为。
//!
//! 参数范围校验权在 Go（保证“一处校验”）；Rust 只挡空目标。

use crate::contract::{
    Bucket, IdentityVerdict, MinuteRecord, MonitorConfig, MonitorHandle, MonitorState, ProbeError,
    RoundResult, RunSummary, TickEvent, WindowStats,
};
use crate::db::{CleanupResult, ClearAllResult, Db, Paged};
use crate::identity;
use crate::sidecar;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

/// `start_probe` 的入参（tech-spec §3.2.1 冻结；字段名保持 snake_case，不加 `rename_all`）。
///
/// 数值默认值与 tech-spec 表一致；前端漏传时按默认值补齐（前端正常会全量传）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunParams {
    /// URL / 域名 / IPv4，单目标
    pub target: String,
    /// 1..=10000，默认 4
    #[serde(default = "default_count")]
    pub count: u32,
    /// 0..=65500，默认 32
    #[serde(default = "default_size")]
    pub size: u32,
    /// 100..=60000，默认 4000
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u32,
    /// 200..=60000，默认 1000
    #[serde(default = "default_interval_ms")]
    pub interval_ms: u32,
}

fn default_count() -> u32 {
    4
}

fn default_size() -> u32 {
    32
}

fn default_timeout_ms() -> u32 {
    4000
}

fn default_interval_ms() -> u32 {
    1000
}

/// 起一次探测；并发上限 1，已占用立刻回 `RUN_BUSY`（不排队）。
#[tauri::command]
pub fn start_probe(params: RunParams, app: AppHandle) -> Result<String, ProbeError> {
    if params.target.trim().is_empty() {
        return Err(ProbeError::new_local("PARAM_INVALID", "目标不能为空", true));
    }
    sidecar::start_run(params, app)
}

/// 取消一次 run：杀进程树，终态 `cancelled` 由监控线程判定。
#[tauri::command]
pub fn cancel_probe(run_id: String) -> Result<(), ProbeError> {
    sidecar::cancel_run(&run_id)
}

/// 历史列表分页（`created_at DESC`）。
#[tauri::command]
pub fn query_runs(
    page: u32,
    page_size: u32,
    state: State<'_, Db>,
) -> Result<Paged<RunSummary>, ProbeError> {
    state.query_runs(page, page_size)
}

/// 单次 run 的逐包回放（`timestamp ASC`）。
#[tauri::command]
pub fn query_run_ticks(
    run_id: String,
    target: String,
    state: State<'_, Db>,
) -> Result<Vec<TickEvent>, ProbeError> {
    state.query_run_ticks(&run_id, &target)
}

/// 手动清理历史（设置页可触发；每次 run 结束后 Rust 也会自动调一次）。
#[tauri::command]
pub fn cleanup_history(
    retention_days: u32,
    max_runs: u32,
    state: State<'_, Db>,
) -> Result<CleanupResult, ProbeError> {
    state
        .cleanup(retention_days, max_runs)
        .map(|deleted_runs| CleanupResult { deleted_runs })
}

/// 清除全部已采集数据（设置页「清除所有历史统计信息」，调用前前端已二次确认）。
///
/// 顺序必须**先清库、再清内存**：反过来 1 Hz 线程会把旧样本重新写回聚合，
/// 甚至清不掉已经写入的分钟记录。`identity_state` 不在清空范围内。
#[tauri::command]
pub fn clear_all_history(state: State<'_, Db>) -> Result<ClearAllResult, ProbeError> {
    let result = state.clear_all()?;
    crate::monitor::reset_stats();
    Ok(result)
}

// ---------------------------------------------------------------------------
// 常驻采集 Command（tech-spec §3.2.2 三；名字、入参、返回逐字一致）。
// ---------------------------------------------------------------------------

/// 启动常驻采集会话并按 `targets` 逐个 spawn；已有会话 → `RUN_BUSY`。
#[tauri::command]
pub fn start_monitor(
    config: MonitorConfig,
    app: AppHandle,
    state: State<'_, Db>,
) -> Result<MonitorHandle, ProbeError> {
    crate::monitor::start_monitor(config, app, state.inner().clone())
}

/// 暂停：结束全部进程但保留会话与内存数据。
#[tauri::command]
pub fn pause_monitor(app: AppHandle) -> Result<(), ProbeError> {
    crate::monitor::pause_monitor(app)
}

/// 恢复：重新 spawn，从下一分钟开始计。
#[tauri::command]
pub fn resume_monitor(app: AppHandle) -> Result<(), ProbeError> {
    crate::monitor::resume_monitor(app)
}

/// 停止：结束进程树、清会话。
#[tauri::command]
pub fn stop_monitor(app: AppHandle) -> Result<(), ProbeError> {
    crate::monitor::stop_monitor(app)
}

/// 增量增删目标：只起/停受影响的进程，不重启整个会话。
#[tauri::command]
pub fn set_monitor_targets(
    targets: Vec<String>,
    app: AppHandle,
) -> Result<(), ProbeError> {
    crate::monitor::set_monitor_targets(targets, app)
}

/// 查询当前监控会话状态。
#[tauri::command]
pub fn get_monitor_state() -> Result<MonitorState, ProbeError> {
    crate::monitor::get_monitor_state()
}

/// 窗口统计：`hosts = None` 出全部目标 + 合并；`hosts = Some(..)` 只出合并（方向级）。
#[tauri::command]
pub fn query_window_stats(
    window: String,
    hosts: Option<Vec<String>>,
    state: State<'_, Db>,
) -> Result<WindowStats, ProbeError> {
    let window = crate::aggregate::Window::parse(&window).ok_or_else(|| {
        ProbeError::new_local(
            "PARAM_INVALID",
            format!("window 只接受 1m / 10m / 30m / 24h，收到 {window:?}"),
            true,
        )
    })?;
    crate::monitor::window_stats(window, hosts, state.inner())
}

/// 折线数据：1m/10m/30m 逐包分桶，24h 分钟点。
#[tauri::command]
pub fn query_timeline(
    host: String,
    window: String,
    state: State<'_, Db>,
) -> Result<Vec<Bucket>, ProbeError> {
    let window = crate::aggregate::Window::parse(&window).ok_or_else(|| {
        ProbeError::new_local(
            "PARAM_INVALID",
            format!("window 只接受 1m / 10m / 30m / 24h，收到 {window:?}"),
            true,
        )
    })?;
    crate::monitor::timeline(&host, window, state.inner())
}

/// 分钟记录：24h 健康条与时间机器快照。
#[tauri::command]
pub fn query_minute_records(
    host: String,
    from: i64,
    to: i64,
    limit: u32,
    state: State<'_, Db>,
) -> Result<Vec<MinuteRecord>, ProbeError> {
    crate::monitor::minute_records(&host, from, to, limit, state.inner())
}

/// 身份判定轮：每个 host 一个 `-n 1` 短命进程；结果不进统计、不落 `minute_records`。
///
/// `hosts` 省略时跑完整 14 个目标（前端一般不带参数，只有排障时才指定子集）。
#[tauri::command]
pub fn probe_round(
    hosts: Option<Vec<String>>,
    timeout_ms: Option<u32>,
    app: AppHandle,
) -> Result<Vec<RoundResult>, ProbeError> {
    let exe = sidecar::resolve_sidecar_path(&app).ok_or_else(|| {
        ProbeError::new_local(
            "SIDECAR_SPAWN_FAILED",
            "未找到 netprobe 可执行文件，无法执行身份判定轮",
            false,
        )
    })?;
    let hosts = match hosts {
        Some(list) if !list.is_empty() => list,
        _ => {
            let mut all: Vec<String> = Vec::with_capacity(14);
            all.extend(identity::MAINLAND_HOSTS.iter().map(|host| host.to_string()));
            all.extend(identity::OVERSEAS_HOSTS.iter().map(|host| host.to_string()));
            all.extend(identity::BLOCKED_HOSTS.iter().map(|host| host.to_string()));
            all
        }
    };
    identity::probe_round(&exe, &hosts, timeout_ms.unwrap_or(4000))
}

/// 读上次身份判定结论（未判定 → `identity = null`，前端显示"身份待定"）。
#[tauri::command]
pub fn get_identity(state: State<'_, Db>) -> Result<IdentityVerdict, ProbeError> {
    identity::current(state.inner())
}

/// 重新判定身份（设置页手动触发），变化时发 `identity:changed`。
#[tauri::command]
pub fn recheck_identity(app: AppHandle, state: State<'_, Db>) -> Result<IdentityVerdict, ProbeError> {
    identity::recheck(&app, state.inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_params_accepts_partial_payload_with_defaults() {
        let params: RunParams =
            serde_json::from_str(r#"{"target":"example.com"}"#).expect("缺省字段应取默认值");
        assert_eq!(params.count, 4);
        assert_eq!(params.size, 32);
        assert_eq!(params.timeout_ms, 4000);
        assert_eq!(params.interval_ms, 1000);
    }

    #[test]
    fn run_params_serializes_snake_case() {
        let params = RunParams {
            target: "example.com".to_string(),
            count: 10,
            size: 56,
            timeout_ms: 1500,
            interval_ms: 500,
        };
        let json = serde_json::to_string(&params).expect("序列化");
        assert!(json.contains("\"timeout_ms\":1500"), "{json}");
        assert!(json.contains("\"interval_ms\":500"), "{json}");
    }
}
