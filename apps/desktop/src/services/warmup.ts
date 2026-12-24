/**
 * 启动热身窗口（`apps/desktop/docs/ui-spec.md` §8.4）。
 *
 * 为什么要有：窗口刚出来那几秒，网卡 / 无线链路 / 代理往往还在重新协商，
 * 这期间的丢包与延迟不代表线路真实水平。所以启动后的前 3 秒**只跑身份判定
 * 那一轮试探**（Rust `identity::bootstrap` 的 14 个短命探测进程），正式的
 * monitor 会话延后到热身结束才建立。
 *
 * 「前 3 秒的数据不使用」是靠**还没开始采**保证的，不是靠事后过滤：热身期
 * 没有任何 tick 进聚合器，也就不会写进分钟记录、24h 健康条与 10 分钟判定。
 *
 * 时间起点取模块求值时刻（≈ 页面脚本开始执行），而不是 React 首帧：
 * 启动占位页已经先吃掉前几百毫秒，用户感知的"启动后 3 秒"应当从程序
 * 开始跑算起，否则实际会变成 3 秒 + 占位页时长。
 */

/** 热身时长（ms）。 */
export const ENV_WARMUP_MS = 3_000;

/** 热身起点：模块第一次求值的时刻，整个页面生命周期只取一次。 */
const warmupStartedAt = performance.now();

/** 还剩多少毫秒热身；0 表示已经结束。 */
export function warmupRemainingMs(now: number = performance.now()): number {
  return Math.max(0, ENV_WARMUP_MS - (now - warmupStartedAt));
}

/** 热身进度：0 → 1（用于进度条宽度）。 */
export function warmupProgress(now: number = performance.now()): number {
  return 1 - warmupRemainingMs(now) / ENV_WARMUP_MS;
}

/**
 * 等热身结束；已经结束则立刻 resolve。
 *
 * 只给 `useMonitorData.boot` 用一次（首个会话延后建），别的路径不要拿它当
 * 通用延时器。
 */
export function whenWarmupDone(): Promise<void> {
  const remaining = warmupRemainingMs();
  if (remaining === 0) return Promise.resolve();
  return new Promise((resolve) => {
    window.setTimeout(resolve, remaining);
  });
}
