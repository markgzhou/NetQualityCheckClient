//! 分钟聚合与窗口统计（tech-spec §3.2.2 第五、六节 / ui-spec §5.3、§5.8）。
//!
//! 本模块**不碰 DB、不碰 Tauri**，只做纯计算，方便单测：
//! - `Aggregator`：每个目标一条逐包环形缓冲（1800 条 ≈ 30 分钟）+ 当前分钟桶；
//!   跨分钟时把上一分钟结算成 `MinuteRecord` 返回给调用方（落库 + 发事件）。
//! - 窗口统计：1m/10m/30m 来自环形缓冲，24h 由 `db.rs` 用分钟记录聚合（本模块不参与）。
//!
//! 两条硬规则（违反即契约变更）：
//! 1. `success_rate = recv / sent`，`recv == 0` 必须是**正好 0.0**，`recv == sent` 必须是**正好 1.0**；
//! 2. 跨分钟/跨目标窗口一律 `Σrecv / Σsent` 重算，**不得平均各分钟的 `success_rate`**。

use crate::contract::{MinuteRecord, TimeoutRuns};
use std::collections::{BTreeMap, VecDeque};

/// 每个目标保留的逐包样本数（30 分钟 × 60 包/分钟；超时目标更稀疏）。
pub const SAMPLES_PER_HOST: usize = 1800;
/// 一毫秒粒度的一分钟。
pub const MINUTE_MS: i64 = 60_000;

/// 一条逐包样本（`rtt == None` 表示该包非 ok）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    pub t: i64,
    pub rtt: Option<f64>,
}

/// 四个展示窗口（tech-spec §3.2.2 三：`"1m" | "10m" | "30m" | "24h"`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Window {
    M1,
    M10,
    M30,
    H24,
}

impl Window {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "1m" => Some(Self::M1),
            "10m" => Some(Self::M10),
            "30m" => Some(Self::M30),
            "24h" => Some(Self::H24),
            _ => None,
        }
    }

    #[allow(dead_code)]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::M1 => "1m",
            Self::M10 => "10m",
            Self::M30 => "30m",
            Self::H24 => "24h",
        }
    }

    pub fn duration_ms(self) -> i64 {
        match self {
            Self::M1 => 60_000,
            Self::M10 => 600_000,
            Self::M30 => 1_800_000,
            Self::H24 => 86_400_000,
        }
    }

    /// 折线粒度（ui-spec §5.3：1s / 3s / 9s / 60s）。
    pub fn bucket_ms(self) -> i64 {
        match self {
            Self::M1 => 1_000,
            Self::M10 => 3_000,
            Self::M30 => 9_000,
            Self::H24 => 60_000,
        }
    }

    /// 是否需要逐包内存（24h 一律读分钟记录）。
    pub fn from_memory(self) -> bool {
        !matches!(self, Self::H24)
    }
}

/// 某目标在某个窗口内的原始统计（分位数在最后一步算，便于合并）。
#[derive(Debug, Clone, PartialEq)]
pub struct HostWindow {
    pub host: String,
    pub sent: u64,
    pub recv: u64,
    /// 窗口内所有非 null 的 RTT（未排序）
    pub rtts: Vec<f64>,
    pub runs: TimeoutRuns,
}

impl HostWindow {
    pub fn success_rate(&self) -> Option<f64> {
        if self.sent == 0 {
            None
        } else {
            Some(self.recv as f64 / self.sent as f64)
        }
    }
}

/// 当前分钟桶。
#[derive(Debug, Clone, PartialEq)]
struct Bucket {
    minute_start: i64,
    first_packet_at: i64,
    sent: u32,
    recv: u32,
    rtts: Vec<f64>,
}

impl Bucket {
    fn new(minute_start: i64, first_packet_at: i64, rtt: Option<f64>) -> Self {
        Self {
            minute_start,
            first_packet_at,
            sent: 1,
            recv: u32::from(rtt.is_some()),
            rtts: rtt.map(|value| vec![value]).unwrap_or_default(),
        }
    }

    fn push(&mut self, rtt: Option<f64>) {
        self.sent += 1;
        if let Some(value) = rtt {
            self.recv += 1;
            self.rtts.push(value);
        }
    }

    fn to_record(&self, host: &str, identity: &str) -> Option<MinuteRecord> {
        if self.sent == 0 {
            return None;
        }
        let sent = self.sent;
        let recv = self.recv.min(sent);
        let success_rate = if recv == 0 {
            0.0
        } else if recv == sent {
            1.0
        } else {
            f64::from(recv) / f64::from(sent)
        };
        let (rtt_min, rtt_avg, rtt_p95) = if self.rtts.is_empty() {
            (None, None, None)
        } else {
            let min = self.rtts.iter().copied().fold(f64::INFINITY, f64::min);
            let sum: f64 = self.rtts.iter().sum();
            let avg = sum / self.rtts.len() as f64;
            (
                Some(min),
                Some(avg),
                nearest_rank_owned(self.rtts.clone(), 0.95),
            )
        };
        Some(MinuteRecord {
            host: host.to_string(),
            minute_start: self.minute_start,
            first_packet_at: self.first_packet_at,
            sent,
            recv,
            success_rate,
            rtt_min,
            rtt_avg,
            rtt_p95,
            identity: identity.to_string(),
        })
    }
}

#[derive(Debug, Default)]
struct HostAgg {
    ring: VecDeque<Sample>,
    bucket: Option<Bucket>,
    /// 最近连续失败（`rtt == None`）的包数；一包 ok 就清零
    consecutive_fail: u32,
}

/// 逐包聚合器：一个会话一份，跨暂停保留，停止时 `reset()`。
#[derive(Debug, Default)]
pub struct Aggregator {
    hosts: BTreeMap<String, HostAgg>,
}

impl Aggregator {
    pub fn new() -> Self {
        Self::default()
    }

    /// 吃一条 tick；跨分钟时返回**上一分钟**的 `MinuteRecord`（调用方负责落库 + 发事件）。
    pub fn ingest(
        &mut self,
        host: &str,
        t: i64,
        rtt: Option<f64>,
        identity: &str,
    ) -> Option<MinuteRecord> {
        let entry = self.hosts.entry(host.to_string()).or_default();
        entry.ring.push_back(Sample { t, rtt });
        while entry.ring.len() > SAMPLES_PER_HOST {
            entry.ring.pop_front();
        }

        // v0.11 数据新鲜度：连续失败包数（内存态，不落库），必须在跨分钟判断前更新。
        if rtt.is_some() {
            entry.consecutive_fail = 0;
        } else {
            entry.consecutive_fail = entry.consecutive_fail.saturating_add(1);
        }

        let minute_start = minute_of(t);
        match entry.bucket.as_mut() {
            Some(bucket) if bucket.minute_start == minute_start => {
                bucket.push(rtt);
                None
            }
            Some(bucket) => {
                let finished = std::mem::replace(
                    bucket,
                    Bucket::new(minute_start, t, rtt),
                );
                finished.to_record(host, identity)
            }
            None => {
                entry.bucket = Some(Bucket::new(minute_start, t, rtt));
                None
            }
        }
    }

    /// 会话停止：丢弃未满一分钟的桶与全部逐包（tech-spec §3.2.2 五：不写收尾行）。
    pub fn reset(&mut self) {
        self.hosts.clear();
    }

    /// 暂停：保留逐包（前端可继续看图），但丢弃未满一分钟的桶（不写收尾行）。
    pub fn discard_partial(&mut self) {
        for entry in self.hosts.values_mut() {
            entry.bucket = None;
        }
    }

    /// 当前所有目标的逐包数（诊断用）。
    #[allow(dead_code)]
    pub fn sample_count(&self, host: &str) -> usize {
        self.hosts.get(host).map(|entry| entry.ring.len()).unwrap_or(0)
    }

    /// 单目标某窗口的原始逐包（折线用），时间升序。
    pub fn samples_for(&self, host: &str, since: i64, until: i64) -> Vec<Sample> {
        self.hosts
            .get(host)
            .map(|entry| {
                entry
                    .ring
                    .iter()
                    .copied()
                    .filter(|sample| sample.t > since && sample.t <= until)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// 单目标某窗口的原始统计；窗口内无样本返回 `sent = 0` 的空统计。
    pub fn window_for(&self, host: &str, window: Window, now: i64) -> HostWindow {
        let since = now - window.duration_ms();
        let samples: Vec<Sample> = self
            .hosts
            .get(host)
            .map(|entry| {
                entry
                    .ring
                    .iter()
                    .copied()
                    .filter(|sample| sample.t > since && sample.t <= now)
                    .collect()
            })
            .unwrap_or_default();
        summarize(host, &samples)
    }

    /// 单目标当前连续失败包数（无该目标记录 → 0）。
    pub fn consecutive_fail(&self, host: &str) -> u32 {
        self.hosts
            .get(host)
            .map(|entry| entry.consecutive_fail)
            .unwrap_or(0)
    }

    /// 多目标：取最大连续失败包数（方向级口径，tech-spec 三之三）。
    pub fn max_consecutive_fail(&self, hosts: &[String]) -> u32 {
        hosts
            .iter()
            .map(|host| self.consecutive_fail(host))
            .max()
            .unwrap_or(0)
    }

    /// 多目标合并统计（方向级）：逐包按时间合并后再算，**不是**各目标分位取平均。
    pub fn merged_window(&self, hosts: &[String], window: Window, now: i64) -> HostWindow {
        let since = now - window.duration_ms();
        let mut merged: Vec<Sample> = Vec::new();
        for host in hosts {
            if let Some(entry) = self.hosts.get(host) {
                merged.extend(
                    entry
                        .ring
                        .iter()
                        .copied()
                        .filter(|sample| sample.t > since && sample.t <= now),
                );
            }
        }
        merged.sort_by_key(|sample| sample.t);
        summarize("total", &merged)
    }
}

/// 求某时刻所属分钟的对齐起点（epoch ms，整分钟）。
pub fn minute_of(t: i64) -> i64 {
    t.div_euclid(MINUTE_MS) * MINUTE_MS
}

fn summarize(host: &str, samples: &[Sample]) -> HostWindow {
    let mut sent = 0u64;
    let mut recv = 0u64;
    let mut rtts = Vec::new();
    let mut runs = TimeoutRuns {
        count: 0,
        max_len: 0,
    };
    let mut current_run = 0u32;
    for sample in samples {
        sent += 1;
        match sample.rtt {
            Some(value) => {
                recv += 1;
                rtts.push(value);
                if current_run > 0 {
                    runs.count += 1;
                    runs.max_len = runs.max_len.max(current_run);
                    current_run = 0;
                }
            }
            None => current_run += 1,
        }
    }
    if current_run > 0 {
        runs.count += 1;
        runs.max_len = runs.max_len.max(current_run);
    }
    HostWindow {
        host: host.to_string(),
        sent,
        recv,
        rtts,
        runs,
    }
}

/// 最近秩法（nearest-rank）分位；`q` 取 0.0–1.0。空样本返回 `None`。
pub fn nearest_rank_owned(mut values: Vec<f64>, q: f64) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = values.len();
    let q = q.clamp(0.0, 1.0);
    let rank = ((q * n as f64).ceil() as usize).clamp(1, n);
    Some(values[rank - 1])
}

/// 对 `&[f64]` 版的最近秩分位。
pub fn nearest_rank(values: &mut [f64], q: f64) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = values.len();
    let q = q.clamp(0.0, 1.0);
    let rank = ((q * n as f64).ceil() as usize).clamp(1, n);
    Some(values[rank - 1])
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: i64 = 1_797_645_600_000; // 整分钟对齐

    fn ok(t: i64, rtt: f64) -> Option<f64> {
        let _ = t;
        Some(rtt)
    }

    #[test]
    fn minute_rollover_emits_previous_minute() {
        let mut agg = Aggregator::new();
        assert!(agg.ingest("h", BASE + 0, ok(0, 10.0), "pending").is_none());
        assert!(agg.ingest("h", BASE + 1_000, ok(0, 20.0), "pending").is_none());
        let record = agg
            .ingest("h", BASE + MINUTE_MS, None, "pending")
            .expect("跨分钟应结算上一分钟");
        assert_eq!(record.minute_start, BASE);
        assert_eq!(record.sent, 2);
        assert_eq!(record.recv, 2);
        assert_eq!(record.success_rate, 1.0, "全收必须正好 1.0");
        assert_eq!(record.first_packet_at, BASE);
        assert_eq!(record.identity, "pending");
        assert_eq!(record.rtt_min, Some(10.0));
        assert_eq!(record.rtt_avg, Some(15.0));
    }

    #[test]
    fn partial_minute_is_discarded_on_stop_and_pause() {
        let mut agg = Aggregator::new();
        agg.ingest("h", BASE, None, "pending");
        agg.discard_partial();
        // 只有未结算的桶被丢弃，逐包仍在（前端还能画图）
        assert_eq!(agg.sample_count("h"), 1);
        let next = agg.ingest("h", BASE + MINUTE_MS + 5, ok(0, 9.0), "pending");
        assert!(next.is_none(), "已丢弃的桶不得再结算出一行");
        agg.reset();
        assert_eq!(agg.sample_count("h"), 0);
    }

    #[test]
    fn success_rate_boundaries_are_exact() {
        let mut agg = Aggregator::new();
        agg.ingest("h", BASE, None, "pending");
        agg.ingest("h", BASE + 1_000, None, "pending");
        let record = agg.ingest("h", BASE + MINUTE_MS, ok(0, 1.0), "pending").unwrap();
        assert_eq!(record.sent, 2);
        assert_eq!(record.recv, 0);
        assert_eq!(record.success_rate, 0.0, "全丢必须正好 0.0");
        assert!(record.rtt_min.is_none() && record.rtt_p95.is_none());
    }

    #[test]
    fn window_stats_recompute_from_sums() {
        let mut agg = Aggregator::new();
        // 2 分钟：第一分钟 2 收，第二分钟 1 丢
        agg.ingest("h", BASE, ok(0, 10.0), "pending");
        agg.ingest("h", BASE + 1_000, ok(0, 10.0), "pending");
        agg.ingest("h", BASE + MINUTE_MS, None, "pending");
        let now = BASE + MINUTE_MS + 1_000;
        let w = agg.window_for("h", Window::M10, now);
        assert_eq!(w.sent, 3);
        assert_eq!(w.recv, 2);
        assert_eq!(w.success_rate(), Some(2.0 / 3.0));
        assert_eq!(w.runs, TimeoutRuns { count: 1, max_len: 1 });
    }

    #[test]
    fn timeout_runs_counts_segments_and_longest() {
        let samples = vec![
            Sample { t: 1, rtt: Some(1.0) },
            Sample { t: 2, rtt: Some(1.0) },
            Sample { t: 3, rtt: None },
            Sample { t: 4, rtt: None },
            Sample { t: 5, rtt: None },
            Sample { t: 6, rtt: Some(1.0) },
            Sample { t: 7, rtt: None },
            Sample { t: 8, rtt: None },
        ];
        let w = summarize("h", &samples);
        assert_eq!(w.runs, TimeoutRuns { count: 2, max_len: 3 });
    }

    #[test]
    fn merged_window_sums_sent_and_merges_samples() {
        let mut agg = Aggregator::new();
        agg.ingest("a", BASE, ok(0, 10.0), "pending");
        agg.ingest("b", BASE + 1, None, "pending");
        agg.ingest("b", BASE + 2, ok(0, 30.0), "pending");
        let hosts = vec!["a".to_string(), "b".to_string()];
        let total = agg.merged_window(&hosts, Window::M10, BASE + 10);
        assert_eq!(total.sent, 3);
        assert_eq!(total.recv, 2);
        assert_eq!(total.rtts.len(), 2);
        assert_eq!(nearest_rank_owned(total.rtts.clone(), 0.5), Some(10.0));
    }

    #[test]
    fn nearest_rank_matches_hand_computed() {
        assert_eq!(nearest_rank_owned(vec![], 0.95), None);
        assert_eq!(nearest_rank_owned(vec![5.0], 0.95), Some(5.0));
        let v: Vec<f64> = (1..=100).map(f64::from).collect();
        assert_eq!(nearest_rank_owned(v.clone(), 0.95), Some(95.0));
        assert_eq!(nearest_rank_owned(v, 0.5), Some(50.0));
    }

    #[test]
    fn window_parse_and_durations() {
        assert_eq!(Window::parse("10m"), Some(Window::M10));
        assert_eq!(Window::parse("24h"), Some(Window::H24));
        assert_eq!(Window::parse("2h"), None);
        assert_eq!(Window::H24.duration_ms(), 86_400_000);
        assert!(!Window::H24.from_memory());
        assert!(Window::M1.from_memory());
    }

    // v0.11：连续失败包数——连丢 3 包为 3，一包 ok 立刻清零。
    #[test]
    fn consecutive_fail_counts_and_resets() {
        let mut agg = Aggregator::new();
        assert_eq!(agg.consecutive_fail("a.com"), 0, "无样本为 0");
        agg.ingest("a.com", BASE, None, "pending");
        agg.ingest("a.com", BASE + 500, None, "pending");
        agg.ingest("a.com", BASE + 1_000, None, "pending");
        assert_eq!(agg.consecutive_fail("a.com"), 3, "连续 3 个 rtt=None");
        agg.ingest("a.com", BASE + 1_500, ok(0, 20.0), "pending");
        assert_eq!(agg.consecutive_fail("a.com"), 0, "一包 ok 就清零");
        // 其他目标互不影响
        assert_eq!(agg.consecutive_fail("b.com"), 0);
    }

    // v0.11：多目标合并取最大值，不存在的 host 不参与。
    #[test]
    fn max_consecutive_fail_takes_max() {
        let mut agg = Aggregator::new();
        agg.ingest("a", BASE, None, "pending");
        for index in 0..3 {
            agg.ingest("b", BASE + index * 500, None, "pending");
        }
        let hosts = vec!["a".to_string(), "b".to_string()];
        assert_eq!(agg.max_consecutive_fail(&hosts), 3, "取各目标最大值");
        let with_missing = vec![
            "a".to_string(),
            "b".to_string(),
            "nope.example".to_string(),
        ];
        assert_eq!(
            agg.max_consecutive_fail(&with_missing),
            3,
            "不存在的 host 按 0 算，不影响最大值"
        );
        assert_eq!(agg.max_consecutive_fail(&[]), 0, "空列表为 0");
    }
}
