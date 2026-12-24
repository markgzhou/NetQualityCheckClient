import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type {
  IdentityVerdict,
  MinuteRecord,
  MonitorState,
  TargetStat,
  TickEvent,
} from "../services/contract";
import {
  getIdentity,
  getMonitorState,
  queryMinuteRecords,
  queryWindowStats,
  setMonitorTargets,
  startMonitor,
  stopMonitor,
  subscribeMonitor,
} from "../services/monitor";
import { PING_TARGETS, TARGETS_BY_DIRECTION } from "../data/pingTargets";
import { whenWarmupDone } from "../services/warmup";

/** 主界面四个时间窗（顺序即按钮顺序）。 */
export type DisplayWindow = "1m" | "10m" | "30m" | "24h";

export const DISPLAY_WINDOWS: { key: DisplayWindow; label: string }[] = [
  { key: "1m", label: "最近 1 分钟" },
  { key: "10m", label: "最近 10 分钟" },
  { key: "30m", label: "最近 30 分钟" },
  { key: "24h", label: "最近 24 小时" },
];

/** 判定窗口固定 10 分钟（ui-spec §5.8.1），与用户选中哪个展示窗口无关。 */
const JUDGE_WINDOW = "10m" as const;

/** 判定重算间隔（§5.8.8 / §9）。 */
const JUDGE_INTERVAL_MS = 30_000;

/** 展示窗口统计刷新间隔：内存里逐包算，1 Hz 足够（发包改成 0.5 s 后**仍然 1 Hz 合并**，ui-spec §9）。 */
const DISPLAY_INTERVAL_MS = 1_000;

/** 健康条刷新间隔（分钟记录是落库数据，不必每秒拉）。 */
const HEALTH_INTERVAL_MS = 60_000;

/** 健康条格子数 = 24 小时 × 60 分钟。 */
export const HEALTH_SLOTS = 1440;

/** 采集参数（tech-spec §3.2.2 / ui-spec §4.5：每目标每 0.5 秒一包（合法 200–60000）、超时 4 s、32 字节载荷）。 */
export const MONITOR_CONFIG = {
  interval_ms: 500,
  timeout_ms: 4000,
  size: 32,
} as const;

/** 一格的健康度：`ok` = 成功率 ≥97%，`bad` = 有记录但 <97%，`none` = 无记录。 */
export type HealthCell = "ok" | "bad" | "none";

/** 质量组目标（大陆 7 + 海外 3）：无论什么身份都常驻采集。 */
const QUALITY_HOSTS: string[] = [...TARGETS_BY_DIRECTION.cn, ...TARGETS_BY_DIRECTION.intl]
  .filter((target) => target.role === "quality")
  .map((target) => target.host);

/** 敏感站点（4 个）：**只在"全球畅通"身份下才常驻**，否则纯属浪费权限与带宽。 */
const REACHABILITY_HOSTS: string[] = PING_TARGETS.blocked.map((target) => target.host);

/** 方向 → host 列表（方向级合并统计要传给后端）。 */
const DIRECTIONS_HOSTS = {
  cn: TARGETS_BY_DIRECTION.cn.map((target) => target.host),
  intl: TARGETS_BY_DIRECTION.intl.map((target) => target.host),
} as const;

/** 常驻目标集：质量组恒在，敏感站点按身份挂载。 */
export function hostsForIdentity(identity: IdentityVerdict | null): string[] {
  return identity?.identity === "global"
    ? [...QUALITY_HOSTS, ...REACHABILITY_HOSTS]
    : [...QUALITY_HOSTS];
}

export interface MonitorData {
  /** 后端会话状态（`null` = 还没建会话）。 */
  state: MonitorState | null;
  /** 启动/停止等操作的错误文案（`null` = 无错）。 */
  error: string | null;
  paused: boolean;
  /** 会话运行时长（ms）；未运行时 0（`paused` 仅排障可达，不影响累计）。 */
  uptimeMs: number;
  stop: () => Promise<void>;
  /** 当前展示窗口的逐目标统计（14 个目标都在，没样本的补空对象）。 */
  stats: Map<string, TargetStat>;
  /** 当前展示窗口的方向级合并统计。 */
  totals: { cn: TargetStat | null; intl: TargetStat | null; all: TargetStat | null };
  /** 判定专用：固定 10 分钟窗口的逐目标统计。 */
  judgeStats: Map<string, TargetStat>;
  /** 每目标最近一次 tick（1 Hz 闪烁与"刚刚"文案）。 */
  live: Map<string, TickEvent>;
  /** 最近一条跨分钟结算记录。 */
  lastMinute: MinuteRecord | null;
  /** 24h 健康条：host → 1440 格。 */
  health: Map<string, HealthCell[]>;
  /** 身份判定结论（R5 前恒为 `null` 待定）。 */
  identity: IdentityVerdict | null;
  /** 常驻目标集（用于设置页/详情页显示）。 */
  monitoredHosts: string[];
  window: DisplayWindow;
  setWindow: (next: DisplayWindow) => void;
  refreshHealth: () => void;
}

function emptyStat(host: string): TargetStat {
  return {
    host,
    sent: 0,
    recv: 0,
    success_rate: null,
    rtt_p50: null,
    rtt_p95: null,
    baseline_p95_ms: null,
    timeout_runs: null,
    // v0.22：新鲜度字段（内存态，不落库）。空统计 = 没失败、也没出过包
    consecutive_fail: 0,
    silent_ms: null,
  };
}

function toMap(list: TargetStat[]): Map<string, TargetStat> {
  return new Map(list.map((item) => [item.host, item] as const));
}

/**
 * 主界面数据中枢（ui-spec §3.1 / §5.6 / §5.8）。
 *
 * 三条独立节奏，互不阻塞：
 * 1. `monitor:tick` 逐包到达 → 只更新 `live`，**不触发**统计查询（境内 20 条/秒全量查库会把 UI 拖死）；
 * 2. 1 Hz 拉当前展示窗口统计（后端在内存里算，便宜）；
 * 3. 30 s 拉固定 10 分钟统计给判定用 —— 判定必须**慢**，否则结论会跟着每一包抖动。
 */
export function useMonitorData(): MonitorData {
  const [state, setState] = useState<MonitorState | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [window, setWindow] = useState<DisplayWindow>("10m");
  const [stats, setStats] = useState<Map<string, TargetStat>>(new Map());
  const [totals, setTotals] = useState<MonitorData["totals"]>({ cn: null, intl: null, all: null });
  const [judgeStats, setJudgeStats] = useState<Map<string, TargetStat>>(new Map());
  const [live, setLive] = useState<Map<string, TickEvent>>(new Map());
  const [lastMinute, setLastMinute] = useState<MinuteRecord | null>(null);
  const [health, setHealth] = useState<Map<string, HealthCell[]>>(new Map());
  const [identity, setIdentity] = useState<IdentityVerdict | null>(null);
  const [uptimeMs, setUptimeMs] = useState(0);

  const aliveRef = useRef(true);
  const windowRef = useRef<DisplayWindow>(window);
  windowRef.current = window;
  const identityRef = useRef<IdentityVerdict | null>(null);
  identityRef.current = identity;

  /** 身份：R5 前 `get_identity` 不存在，静默降级为"待定"。 */
  const loadIdentity = useCallback(async (): Promise<IdentityVerdict | null> => {
    try {
      const verdict = await getIdentity();
      if (aliveRef.current) setIdentity(verdict);
      return verdict;
    } catch {
      if (aliveRef.current) setIdentity(null);
      return null;
    }
  }, []);

  /** 起会话：读身份 → 决定目标集 → 一次交给 Rust（内核不接受多目标，14 个进程由后端起）。 */
  const boot = useCallback(async () => {
    try {
      const current = await getMonitorState();
      // 启动热身（ui-spec §8.4）：首个会话要等前 3 秒过去再建。这期间只有身份判定
      // 那一轮试探在跑，网卡 / 代理可能还在协商，采到的包不代表线路水平 —— 干脆不采，
      // 于是热身期的数据天然进不了统计、历史与判定。
      // 已有会话（窗口从托盘重开、页面重载）不受影响，照旧立刻对齐。
      if (!current.running) {
        await whenWarmupDone();
        if (!aliveRef.current) return;
      }
      const verdict = await loadIdentity();
      setState(current);
      if (current.running) {
        // 窗口重开：采集没停，只把目标集对齐到当前身份。
        const want = hostsForIdentity(verdict);
        if (want.join("|") !== current.targets.join("|")) {
          await setMonitorTargets(want);
        }
        return;
      }
      await startMonitor({ targets: hostsForIdentity(verdict), ...MONITOR_CONFIG });
      setState(await getMonitorState());
      setError(null);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    }
  }, [loadIdentity]);

  const loadHealth = useCallback(async () => {
    const to = Date.now();
    const from = to - 24 * 60 * 60 * 1000;
    const hosts = hostsForIdentity(identityRef.current);
    try {
      const entries = await Promise.all(
        hosts.map(async (host) => {
          const rows = await queryMinuteRecords(host, from, to, HEALTH_SLOTS);
          return [host, toHealthCells(rows, from, to)] as const;
        }),
      );
      if (!aliveRef.current) return;
      setHealth(new Map(entries));
    } catch {
      // 健康条是增强信息：拉失败就保持上一版，不打断主界面。
    }
  }, []);

  /** 拉一次展示窗口统计 + 三个方向级合并（cn / intl / all）。 */
  const loadDisplay = useCallback(async () => {
    try {
      const current = windowRef.current;
      const [all, cn, intl] = await Promise.all([
        queryWindowStats(current),
        queryWindowStats(current, DIRECTIONS_HOSTS.cn),
        queryWindowStats(current, DIRECTIONS_HOSTS.intl),
      ]);
      if (!aliveRef.current) return;
      const map = toMap(all.targets);
      for (const host of [...QUALITY_HOSTS, ...REACHABILITY_HOSTS]) {
        if (!map.has(host)) map.set(host, emptyStat(host));
      }
      setStats(map);
      setTotals({ cn: cn.total, intl: intl.total, all: all.total });
    } catch {
      // 首包前查询会拿空结果或报错：静默跳过，下一拍再试。
    }
  }, []);

  const loadJudge = useCallback(async () => {
    try {
      const result = await queryWindowStats(JUDGE_WINDOW);
      if (!aliveRef.current) return;
      setJudgeStats(toMap(result.targets));
    } catch {
      // 同上。
    }
  }, []);

  // 会话启动 + 事件订阅
  useEffect(() => {
    aliveRef.current = true;
    void boot();

    let unlisten: (() => void) | null = null;
    void subscribeMonitor({
      onTick: (tick) => {
        setLive((prev) => {
          const next = new Map(prev);
          next.set(tick.target, tick);
          return next;
        });
      },
      onMinute: (record) => setLastMinute(record),
      onState: (next) => setState(next),
      // 启动判定是后台线程跑完才发事件，界面靠这条追上来。
      onIdentity: (verdict) => setIdentity(verdict),
    }).then((off) => {
      unlisten = off;
    });

    return () => {
      aliveRef.current = false;
      unlisten?.();
    };
  }, [boot]);

  // 展示窗口统计：切窗口立刻拉一次，之后 1 Hz
  useEffect(() => {
    void loadDisplay();
    const timer = setInterval(() => void loadDisplay(), DISPLAY_INTERVAL_MS);
    return () => clearInterval(timer);
  }, [loadDisplay, window]);

  // 判定：30 s 一拍（比展示慢，避免结论抖动）
  useEffect(() => {
    void loadJudge();
    const timer = setInterval(() => void loadJudge(), JUDGE_INTERVAL_MS);
    return () => clearInterval(timer);
  }, [loadJudge]);

  // 健康条：60 s 一拍
  useEffect(() => {
    void loadHealth();
    const timer = setInterval(() => void loadHealth(), HEALTH_INTERVAL_MS);
    return () => clearInterval(timer);
  }, [loadHealth]);

  // 身份变化 → 目标集跟着变（待定/境内时卸掉敏感站点，全球畅通时挂上）
  useEffect(() => {
    if (!state?.running) return;
    const want = hostsForIdentity(identity);
    if (want.join("|") === state.targets.join("|")) return;
    void setMonitorTargets(want).then(() => setState((prev) => (prev ? { ...prev, targets: want } : prev)));
  }, [identity, state?.running, state?.targets]);

  // 运行时长（v0.17：界面无法暂停，累计只认 started_at）
  useEffect(() => {
    if (!state?.running || state.started_at === null) {
      setUptimeMs(0);
      return;
    }
    const startedAt = state.started_at;
    setUptimeMs(Date.now() - startedAt);
    const timer = setInterval(() => setUptimeMs(Date.now() - startedAt), 1000);
    return () => clearInterval(timer);
  }, [state?.running, state?.started_at]);

  const stop = useCallback(async () => {
    try {
      await stopMonitor();
      setState(null);
      setStats(new Map());
      setJudgeStats(new Map());
      setLive(new Map());
      setUptimeMs(0);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    }
  }, []);

  const refreshHealth = useCallback(() => {
    void loadHealth();
  }, [loadHealth]);

  return useMemo(
    () => ({
      state,
      error,
      paused: state?.paused ?? false,
      uptimeMs,
      stop,
      stats,
      totals,
      judgeStats,
      live,
      lastMinute,
      health,
      identity,
      monitoredHosts: state?.targets ?? hostsForIdentity(identity),
      window,
      setWindow,
      refreshHealth,
    }),
    [
      state,
      error,
      uptimeMs,
      stop,
      stats,
      totals,
      judgeStats,
      live,
      lastMinute,
      health,
      identity,
      window,
      refreshHealth,
    ],
  );
}

/** 把落库的分钟记录铺成 1440 格：右端对齐"现在"，左端不足 24h 的部分留灰。 */
function toHealthCells(rows: MinuteRecord[], from: number, to: number): HealthCell[] {
  const minuteMs = 60_000;
  const firstSlot = Math.floor(from / minuteMs) * minuteMs;
  const lastSlot = Math.floor(to / minuteMs) * minuteMs;
  const cells: HealthCell[] = new Array(HEALTH_SLOTS).fill("none");
  for (const row of rows) {
    const index = Math.round((row.minute_start - firstSlot) / minuteMs);
    if (index < 0 || index >= cells.length) continue;
    cells[index] = row.success_rate >= 0.97 ? "ok" : "bad";
  }
  // 右端对齐：尾格是"当前这一分钟"（还没结算），保持灰色而不是伪装成绿灯。
  const tail = Math.round((lastSlot - firstSlot) / minuteMs);
  if (tail < cells.length - 1) {
    cells.splice(tail + 1);
    while (cells.length < HEALTH_SLOTS) cells.unshift("none");
  }
  return cells;
}
