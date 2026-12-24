import { ENV_WARMUP_MS } from "../../services/warmup";

/** 淡出起点：进度到 93% 左右（约 200 ms）开始变透明，正好在热身结束时消失。 */
const FADE_FROM = 0.93;

/**
 * 启动热身遮罩（`apps/desktop/docs/ui-spec.md` §8.4）。
 *
 * 盖住主界面的是「还没有数字」这件事：热身期 monitor 会话没建，环形图与
 * 逐目标行都是空的。与其让用户盯着一屏「—」，不如明确告诉他程序正在
 * 探路，3 秒后开始统计。
 *
 * 遮罩只覆盖 `MonitorPage` 的内容区（不盖顶栏的 tab 与主题切换）：用户想
 * 在这 3 秒里切去设置页，不该被拦住。
 */
export function EnvWarmupOverlay({ progress }: { progress: number }) {
  const clamped = Math.min(1, Math.max(0, progress));
  const percent = Math.round(clamped * 100);
  const leaving = clamped >= FADE_FROM;

  return (
    <div
      role="status"
      aria-live="polite"
      className={`absolute inset-0 z-20 flex items-center justify-center rounded-md bg-background/95 backdrop-blur-sm transition-opacity duration-200 ease-out ${
        leaving ? "opacity-0" : "opacity-100"
      }`}
    >
      <div className="flex w-[268px] flex-col items-center gap-2.5">
        <div
          aria-hidden="true"
          className="h-9 w-9 animate-spin rounded-full border-2 border-primary/20 border-t-primary"
        />
        <p className="text-sm font-semibold text-foreground">正在检测网络环境</p>
        <p className="text-center text-[11px] leading-relaxed text-muted-foreground">
          先与各目标做一轮连通性试探，约 {Math.round(ENV_WARMUP_MS / 1000)} 秒后开始正式统计
        </p>
        <div className="h-1 w-full overflow-hidden rounded-full bg-muted" aria-hidden="true">
          <div
            className="h-full rounded-full bg-primary transition-[width] duration-100 ease-linear"
            style={{ width: `${percent}%` }}
          />
        </div>
      </div>
    </div>
  );
}
