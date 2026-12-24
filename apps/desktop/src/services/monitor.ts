import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  Bucket,
  IdentityVerdict,
  MinuteRecord,
  MonitorConfig,
  MonitorHandle,
  MonitorState,
  RoundResult,
  TickEvent,
  WindowStats,
} from "./contract";

/**
 * 常驻采集服务层（tech-spec §3.2.2 M2-C）。
 *
 * Command / 事件名字与入参**以 §3.2.2 为准**，不为了「能跑」改名字或加兜底 hack。
 * 错误仍走 `probe:error`（`ProbeError` 结构不变），本服务层不另造错误事件。
 */

/** 启动常驻会话：按 `targets` 逐个 spawn 单目标进程（内核不接受多目标）。 */
export async function startMonitor(config: MonitorConfig): Promise<MonitorHandle> {
  return invoke<MonitorHandle>("start_monitor", { config });
}

/** 停止：结束进程树、清会话；未满一分钟的累计直接丢弃。 */
export async function stopMonitor(): Promise<void> {
  return invoke<void>("stop_monitor");
}

/** 增量增删目标：只起/停受影响的进程，不重启整个会话。 */
export async function setMonitorTargets(targets: string[]): Promise<void> {
  return invoke<void>("set_monitor_targets", { targets });
}

/** 读取会话状态：窗口重开后恢复界面状态（采集没停）。 */
export async function getMonitorState(): Promise<MonitorState> {
  return invoke<MonitorState>("get_monitor_state");
}

/* ------------------------------------------------------------------ *
 * 查询（R3 后端已实现）
 * ------------------------------------------------------------------ */

/** 窗口统计；`hosts` 省略 = 全部目标逐条 + 合并，给了 = 只出合并（方向级）。 */
export async function queryWindowStats(
  window: "1m" | "10m" | "30m" | "24h",
  hosts?: readonly string[],
): Promise<WindowStats> {
  return invoke<WindowStats>("query_window_stats", {
    window,
    hosts: hosts ? [...hosts] : null,
  });
}

/** 单目标在某个窗口内的时间轴桶（给延迟曲线用）。 */
export async function queryTimeline(
  host: string,
  window: "1m" | "10m" | "30m" | "24h",
): Promise<Bucket[]> {
  return invoke<Bucket[]>("query_timeline", { host, window });
}

/** 落库的分钟记录（按 `minute_start DESC`，`limit` 由后端钳到 1..=10000）。 */
export async function queryMinuteRecords(
  host: string,
  from: number,
  to: number,
  limit = 200,
): Promise<MinuteRecord[]> {
  return invoke<MinuteRecord[]>("query_minute_records", { host, from, to, limit });
}

/* ------------------------------------------------------------------ *
 * 身份判定（R5 实现；未实现时前端按 `null` 待定处理）
 * ------------------------------------------------------------------ */

/** 立刻对 14 个目标各跑一轮（不进统计、不落 minute_records）。 */
export async function probeRound(timeoutMs = 4000): Promise<RoundResult[]> {
  return invoke<RoundResult[]>("probe_round", { timeoutMs });
}

/** 读当前身份结论与证据。 */
export async function getIdentity(): Promise<IdentityVerdict> {
  return invoke<IdentityVerdict>("get_identity");
}

/** 重新判定身份（设置页/详情页手动触发）。 */
export async function recheckIdentity(): Promise<IdentityVerdict> {
  return invoke<IdentityVerdict>("recheck_identity");
}

/* ------------------------------------------------------------------ *
 * 订阅
 * ------------------------------------------------------------------ */

export interface MonitorHandlers {
  onTick?: (tick: TickEvent) => void;
  /** 跨分钟结算时推一条已落库的分钟记录。 */
  onMinute?: (record: MinuteRecord) => void;
  onState?: (state: MonitorState) => void;
  /** 身份判定完成且与上次不同（启动判定是异步的，界面靠这条事件追上来）。 */
  onIdentity?: (verdict: IdentityVerdict) => void;
}

/**
 * 订阅 `monitor:tick` / `monitor:minute` / `monitor:state` / `identity:changed`，
 * 返回统一的 `unlisten()`。调用方卸载时必须 `unlisten()`，避免重复订阅与泄漏。
 */
export async function subscribeMonitor(handlers: MonitorHandlers): Promise<UnlistenFn> {
  const unlisteners: UnlistenFn[] = [];

  if (handlers.onTick) {
    const onTick = handlers.onTick;
    unlisteners.push(await listen<TickEvent>("monitor:tick", (event) => onTick(event.payload)));
  }
  if (handlers.onMinute) {
    const onMinute = handlers.onMinute;
    unlisteners.push(
      await listen<MinuteRecord>("monitor:minute", (event) => onMinute(event.payload)),
    );
  }
  if (handlers.onState) {
    const onState = handlers.onState;
    unlisteners.push(
      await listen<MonitorState>("monitor:state", (event) => onState(event.payload)),
    );
  }
  if (handlers.onIdentity) {
    const onIdentity = handlers.onIdentity;
    unlisteners.push(
      await listen<IdentityVerdict>("identity:changed", (event) => onIdentity(event.payload)),
    );
  }

  return () => {
    for (const off of unlisteners) {
      off();
    }
  };
}
