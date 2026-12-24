import { useEffect, useState } from "react";
import { warmupProgress, warmupRemainingMs } from "../services/warmup";

export interface EnvWarmup {
  /** `true` = 还在热身，主界面被「正在检测网络环境」遮罩盖住。 */
  warming: boolean;
  /** 0 → 1 的进度，用来画进度条。 */
  progress: number;
}

/** 进度条刷新间隔：50 ms 足够顺滑，也不至于把主线程刷爆。 */
const TICK_MS = 50;

/**
 * 启动热身的界面侧读数（ui-spec §8.4）。
 *
 * 只读 `services/warmup.ts` 那个模块级时间戳，自身不记状态：
 * 组件卸载重挂（切 tab 再回来）不会重新开始一轮热身，倒计时照旧。
 */
export function useEnvWarmup(): EnvWarmup {
  const [remaining, setRemaining] = useState(warmupRemainingMs);

  useEffect(() => {
    // 挂载时热身已结束（窗口从托盘重开、切 tab 回来）：不装定时器，直接显示主界面。
    if (warmupRemainingMs() === 0) return;
    const timer = window.setInterval(() => {
      const next = warmupRemainingMs();
      setRemaining(next);
      if (next === 0) window.clearInterval(timer);
    }, TICK_MS);
    return () => window.clearInterval(timer);
  }, []);

  return { warming: remaining > 0, progress: warmupProgress() };
}
