//! 托盘悬停提示：最近 **1 分钟**两个方向的状态（ui-spec v0.25 §3.5.2）。
//!
//! 取数与主界面同源：一律走 `monitor::window_stats(Window::M1, ..)`，
//! **不另算一套**（否则托盘与窗口会给出两份互相矛盾的数字）。
//!
//! 四条硬规则：
//! 1. 无样本写 `—`，**绝不写 0%**；`0.0%` 只在真·全丢时出现；
//! 2. 成功率一位小数、延迟四舍五入到整数 ms；
//! 3. 提示是**两行**：第一行中国大陆、第二行国际出口（v0.23 推翻 v0.16 的“只用一行”；
//!    v0.24 两个方向名统一为 4 个字，让两行的百分比与延迟横向对齐）；
//! 4. 方向级判中断时该行**整段**改写为故障名「中断」（v0.25）：不写百分比、不写 `— ms`。
//!    此时窗口里剩下的成功率只是断连前的残值，写出来就是虚高。判据与主界面**完全同源**
//!    （`apps/desktop/src/services/judge.ts` 的 `OFFLINE_THRESHOLDS`），这里只做等价复刻。

use crate::aggregate::Window;
use crate::contract::TargetStat;
use crate::db::Db;
use crate::identity::{BLOCKED_HOSTS, IDENTITY_GLOBAL, MAINLAND_HOSTS, OVERSEAS_HOSTS};
use crate::monitor;

/// 无样本占位符（ui-spec §5.8.2：无样本写 `—`，不写 `0%`）。
const DASH: &str = "—";
/// 两个方向之间的分隔：**换行**（v0.23：一个方向一行；`\r\n` 是 Windows 的换行惯例）。
const LINE_BREAK: &str = "\r\n";
/// 状态后缀的分隔。
const SUFFIX_SEP: &str = " · ";
/// 成功率与延迟之间的分隔。
const VALUE_SEP: &str = " · ";
/// 采集状态后缀（ui-spec §3.5.2：暂停时补一句，让用户知道数字不新鲜）。
const STATUS_PAUSED: &str = "已暂停";
const STATUS_NOT_STARTED: &str = "未启动";
/// 方向级中断判定：目标级连续失败包数门槛（与 `apps/desktop/src/services/judge.ts`
/// 的 `OFFLINE_THRESHOLDS.minFails` 逐字一致，**不许另立一套**）。
const OFFLINE_MIN_FAILS: u32 = 3;
/// 方向级中断判定：目标级静默门槛 ms（`silent_ms > 6000`，严格大于；与 `silentMs` 一致）。
const OFFLINE_SILENT_MS: u64 = 6000;
/// 方向级中断判定：至少这么多个目标"数据中断"才判该方向中断。
const OFFLINE_MIN_TARGETS: usize = 3;
/// 方向级中断时该行显示的故障名（ui-spec v0.25 §3.5.2）。
const FAULT_OFFLINE: &str = "中断";

/// 托盘悬停提示的一整行文本。
pub(crate) fn tooltip_text(db: &Db) -> String {
    // 大陆方向：固定 7 个大陆目标。
    let mainland_hosts: Vec<String> = MAINLAND_HOSTS.iter().map(|host| (*host).to_string()).collect();
    let mainland = direction_view(mainland_hosts, db);

    // 国际方向：全球畅通 → 海外 3 个 + 受限 4 个；其余（境内 / 待定）只含海外 3 个。
    let mut intl_hosts: Vec<String> = OVERSEAS_HOSTS.iter().map(|host| (*host).to_string()).collect();
    if current_identity(db).as_deref() == Some(IDENTITY_GLOBAL) {
        intl_hosts.extend(BLOCKED_HOSTS.iter().map(|host| (*host).to_string()));
    }
    let intl = direction_view(intl_hosts, db);

    format_tip(&mainland, &intl, status_suffix())
}

/// 拼两行提示（纯函数，可单测）：第一行中国大陆、第二行国际出口（v0.24：两个方向名各 4 个字，两行才能横向对齐；ui-spec §3.5.2）。
pub(crate) fn format_tip(
    mainland: &DirectionView,
    intl: &DirectionView,
    suffix: Option<&str>,
) -> String {
    let mut text = String::with_capacity(96);
    text.push_str("中国大陆 ");
    text.push_str(&direction_text(&mainland.stat, mainland.offline));
    text.push_str(LINE_BREAK);
    text.push_str("国际出口 ");
    text.push_str(&direction_text(&intl.stat, intl.offline));
    if let Some(tag) = suffix {
        text.push_str(SUFFIX_SEP);
        text.push_str(tag);
    }
    text
}

/// 单方向文本：`中断`（方向级中断）/ `—`（无样本）/ `99.5% · 11 ms`。
///
/// **离线判定优先于无样本判定**：断网刚发生时可能刚好这点窗口里 `success_rate = None`，
/// 写 `—` 会让用户以为"还没开始测"，写「中断」才是实情（ui-spec v0.25 §3.5.2）。
fn direction_text(stat: &TargetStat, offline: bool) -> String {
    if offline {
        return FAULT_OFFLINE.to_string();
    }
    match stat.success_rate {
        // 无样本：整段写 `—`，不带 `ms`，也不写 `0%`。
        None => DASH.to_string(),
        Some(rate) => format!(
            "{:.1}%{}{}",
            rate * 100.0,
            VALUE_SEP,
            rtt_text(stat.rtt_p50)
        ),
    }
}

/// 延迟文本：四舍五入到整数 ms；`None` / 非有限值写 `— ms`。
fn rtt_text(rtt: Option<f64>) -> String {
    match rtt {
        Some(ms) if ms.is_finite() => format!("{} ms", ms.round() as i64),
        _ => format!("{DASH} ms"),
    }
}

/// 一个方向的托盘视图：合并统计 + 是否中断。
pub(crate) struct DirectionView {
    stat: TargetStat,
    offline: bool,
}

/// 目标级"数据中断"（ui-spec §5.8.9，与 `judge.ts::isTargetStale` 同源）。
fn is_target_stale(stat: &TargetStat) -> bool {
    if stat.consecutive_fail >= OFFLINE_MIN_FAILS {
        return true;
    }
    stat.silent_ms.map_or(false, |ms| ms > OFFLINE_SILENT_MS)
}

/// 方向级是否中断：该方向内"数据中断"的目标数达到门槛（与 `judge.ts::judgeOffline` 同源）。
fn direction_offline(targets: &[TargetStat]) -> bool {
    targets.iter().filter(|stat| is_target_stale(stat)).count() >= OFFLINE_MIN_TARGETS
}

/// 取某方向最近 1 分钟的合并统计 + 方向级中断标记；取数失败降级为"无样本、未中断"，**不 panic、不 unwrap**。
fn direction_view(hosts: Vec<String>, db: &Db) -> DirectionView {
    match monitor::window_stats(Window::M1, Some(hosts.clone()), db) {
        Ok(stats) => DirectionView {
            offline: direction_offline_of(&hosts, db),
            stat: stats.total,
        },
        Err(err) => {
            eprintln!(
                "[tray] 取悬停提示数据失败（降级为无样本）：{} {}",
                err.code, err.message
            );
            DirectionView {
                stat: empty_stat(),
                offline: false,
            }
        }
    }
}

/// 该方向是否判中断：`window_stats(Some(hosts))` 只出合并、`targets` 为空，
/// 所以逐目标新鲜度得再走一次全量取数，再按本方向的 host 过滤（取数入口仍只有 `window_stats`）。
///
/// 这一次取数只决定"要不要把百分比换成「中断」"：失败时按未中断处理（保留原百分比），
/// 不影响上面那条合并统计的口径。
fn direction_offline_of(hosts: &[String], db: &Db) -> bool {
    match monitor::window_stats(Window::M1, None, db) {
        Ok(all) => direction_offline(&direction_targets(&all.targets, hosts)),
        Err(err) => {
            eprintln!(
                "[tray] 取逐目标新鲜度失败（按未中断处理）：{} {}",
                err.code, err.message
            );
            false
        }
    }
}

/// 从全量目标里挑出属于该方向的条目（host 精确匹配，顺序沿用取数顺序）。
fn direction_targets(targets: &[TargetStat], hosts: &[String]) -> Vec<TargetStat> {
    targets
        .iter()
        .filter(|stat| hosts.iter().any(|host| *host == stat.host))
        .cloned()
        .collect()
}

/// 空统计：与 `sent == 0` 的口径一致（除 `host` 外全 `None`）。
fn empty_stat() -> TargetStat {
    TargetStat {
        host: String::new(),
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

/// 当前身份（`Ok(Some(v))` → `v.identity`，未判定 / 出错 → `None`）。
fn current_identity(db: &Db) -> Option<String> {
    match db.load_identity() {
        Ok(Some(verdict)) => verdict.identity,
        Ok(None) => None,
        Err(err) => {
            eprintln!(
                "[tray] 读身份失败（按待定处理，国际方向只含海外 3 个）：{} {}",
                err.code, err.message
            );
            None
        }
    }
}

/// 采集状态后缀：未启动 → `未启动`；暂停 → `已暂停`；运行中 → 无。
fn status_suffix() -> Option<&'static str> {
    match monitor::get_monitor_state() {
        Ok(state) if !state.running => Some(STATUS_NOT_STARTED),
        Ok(state) if state.paused => Some(STATUS_PAUSED),
        Ok(_) => None,
        Err(err) => {
            eprintln!(
                "[tray] 读采集状态失败（不加后缀）：{} {}",
                err.code, err.message
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 造一条统计：`success_rate == None` 视作无样本（`sent = 0`）。
    fn stat(success_rate: Option<f64>, rtt_p50: Option<f64>) -> TargetStat {
        TargetStat {
            host: "total".to_string(),
            sent: if success_rate.is_some() { 60 } else { 0 },
            recv: 0,
            success_rate,
            rtt_p50,
            rtt_p95: None,
            baseline_p95_ms: None,
            timeout_runs: None,
            consecutive_fail: 0,
            silent_ms: None,
        }
    }

    /// 造一条带新鲜度字段的目标（判定 `is_target_stale` 用）。
    fn fresh(host: &str, consecutive_fail: u32, silent_ms: Option<u64>) -> TargetStat {
        TargetStat {
            host: host.to_string(),
            consecutive_fail,
            silent_ms,
            ..stat(Some(1.0), Some(20.0))
        }
    }

    /// 未中断的视图。
    fn view(success_rate: Option<f64>, rtt_p50: Option<f64>) -> DirectionView {
        DirectionView {
            stat: stat(success_rate, rtt_p50),
            offline: false,
        }
    }

    /// 已判中断的视图。
    fn view_offline(success_rate: Option<f64>, rtt_p50: Option<f64>) -> DirectionView {
        DirectionView {
            stat: stat(success_rate, rtt_p50),
            offline: true,
        }
    }

    fn tip(mainland: DirectionView, intl: DirectionView) -> String {
        format_tip(&mainland, &intl, None)
    }

    #[test]
    fn both_directions_with_samples() {
        let text = tip(view(Some(0.995), Some(11.0)), view(Some(0.832), Some(124.0)));
        assert_eq!(text, "中国大陆 99.5% · 11 ms\r\n国际出口 83.2% · 124 ms");
        assert_eq!(text.lines().count(), 2, "提示必须是两行");
        assert!(!text.contains('｜'), "v0.23 起不再用竖线分隔两个方向");
    }

    /// v0.24 排版规则：两个方向名等宽（各 4 个字），两行的成功率与延迟才能对齐。
    #[test]
    fn direction_labels_are_four_chars_wide() {
        let text = tip(view(Some(0.9), Some(10.0)), view(Some(0.8), Some(120.0)));
        let labels: Vec<&str> = text
            .lines()
            .map(|line| line.split(' ').next().unwrap_or_default())
            .collect();
        assert_eq!(labels, vec!["中国大陆", "国际出口"]);
        for label in &labels {
            assert_eq!(label.chars().count(), 4, "方向名必须是 4 个字：{label}");
        }
    }

    #[test]
    fn no_samples_renders_dash_not_zero_percent() {
        let text = tip(view(None, None), view(Some(0.832), Some(124.0)));
        assert_eq!(text, "中国大陆 —\r\n国际出口 83.2% · 124 ms");
        assert!(!text.contains("0.0%"), "无样本不得写 0%");
        assert_eq!(tip(view(None, None), view(None, None)), "中国大陆 —\r\n国际出口 —");
    }

    #[test]
    fn missing_rtt_but_has_success_rate() {
        let text = tip(view(Some(0.989), None), view(None, None));
        assert_eq!(text, "中国大陆 98.9% · — ms\r\n国际出口 —");
    }

    #[test]
    fn suffix_appends_paused_and_not_started() {
        let text = format_tip(
            &view(Some(0.995), Some(11.0)),
            &view(Some(0.832), Some(124.0)),
            Some("已暂停"),
        );
        assert_eq!(
            text,
            "中国大陆 99.5% · 11 ms\r\n国际出口 83.2% · 124 ms · 已暂停"
        );
        assert!(text.ends_with(" · 已暂停"), "后缀接在第二行末尾");
        assert_eq!(text.lines().count(), 2, "带后缀也仍是两行");

        let not_started = format_tip(&view(None, None), &view(None, None), Some("未启动"));
        assert_eq!(not_started, "中国大陆 —\r\n国际出口 — · 未启动");
    }

    #[test]
    fn boundaries_are_exactly_100_and_0_percent() {
        let text = tip(view(Some(1.0), Some(8.4)), view(Some(0.0), None));
        assert_eq!(text, "中国大陆 100.0% · 8 ms\r\n国际出口 0.0% · — ms");
        // 延迟四舍五入到整数 ms（11.5 → 12、124.5 → 125）
        assert_eq!(rtt_text(Some(11.5)), "12 ms");
        assert_eq!(rtt_text(Some(124.4)), "124 ms");
        assert_eq!(rtt_text(Some(f64::NAN)), "— ms");
    }

    /// v0.25：方向级中断时该行整段改写为故障名，**残留的百分比与延迟一律不写**。
    #[test]
    fn offline_direction_renders_fault_word() {
        let text = format_tip(
            &view_offline(Some(0.93), Some(40.0)),
            &view(Some(1.0), Some(220.0)),
            None,
        );
        assert_eq!(text, "中国大陆 中断\r\n国际出口 100.0% · 220 ms");
        let first = text.lines().next().unwrap_or_default();
        assert!(!first.contains('%'), "中断那行不该出现百分比");
        assert!(!first.contains("ms"), "中断那行不该出现延迟");
    }

    /// v0.25：两个方向都中断 → 两行都是故障名。
    #[test]
    fn both_offline_renders_two_fault_words() {
        let text = format_tip(
            &view_offline(Some(1.0), Some(12.0)),
            &view_offline(Some(1.0), Some(230.0)),
            None,
        );
        assert_eq!(text, "中国大陆 中断\r\n国际出口 中断");
        assert_eq!(text.lines().count(), 2, "两行结构不变");
    }

    /// v0.25：离线判定优先于无样本判定 —— 中断且 `success_rate = None` 也写「中断」，不写 `—`。
    #[test]
    fn offline_priority_over_no_sample() {
        let text = format_tip(&view_offline(None, None), &view(None, None), None);
        assert_eq!(text, "中国大陆 中断\r\n国际出口 —");
        assert!(!text.starts_with("中国大陆 —"), "中断时不能退回无样本的 `—`");

        // 有 `· 未启动` 后缀时也仍是「中断」，后缀位置不变。
        let paused = format_tip(&view_offline(None, None), &view_offline(None, None), Some("已暂停"));
        assert_eq!(paused, "中国大陆 中断\r\n国际出口 中断 · 已暂停");
    }

    /// v0.25：只有 2 个目标数据中断 → 未达门槛，照旧显示百分比（掉线细节留给主界面）。
    #[test]
    fn two_stale_targets_are_not_offline() {
        let targets = vec![
            fresh("a", 3, None),
            fresh("b", 5, None),
            fresh("c", 0, Some(6000)),
        ];
        assert_eq!(targets.iter().filter(|t| is_target_stale(t)).count(), 2);
        assert!(!direction_offline(&targets), "2 个目标数据中断不判方向中断");
        let text = tip(view(Some(0.93), Some(40.0)), view(Some(1.0), Some(220.0)));
        assert_eq!(text, "中国大陆 93.0% · 40 ms\r\n国际出口 100.0% · 220 ms");
    }

    /// v0.25：3 个目标数据中断（含静默超门槛那种）→ 方向中断。
    #[test]
    fn three_stale_targets_are_offline() {
        let targets = vec![
            fresh("a", 3, None),
            fresh("b", 5, None),
            fresh("c", 0, Some(9000)),
            fresh("d", 0, None),
        ];
        assert!(direction_offline(&targets), "3 个目标数据中断 → 方向中断");
        assert_eq!(direction_targets(&targets, &["a".to_string(), "d".to_string()]).len(), 2);
        // 空目标 / 门槛未到：不中断
        assert!(!direction_offline(&[]));
    }

    /// v0.25：目标级门槛的边界（与 `judge.ts::isTargetStale` 逐字一致：`>=` 3 包、静默严格 `>` 6000 ms）。
    #[test]
    fn stale_thresholds_boundaries() {
        assert!(!is_target_stale(&fresh("a", 2, None)), "连续失败 2 包不算数据中断");
        assert!(is_target_stale(&fresh("a", 3, None)), "连续失败 3 包算数据中断");
        assert!(!is_target_stale(&fresh("a", 0, Some(6000))), "静默正好 6000 ms 不算（严格大于）");
        assert!(is_target_stale(&fresh("a", 0, Some(6001))), "静默 6001 ms 算数据中断");
        assert!(!is_target_stale(&fresh("a", 0, None)), "从未出包（None）不按静默判中断");
    }
}
