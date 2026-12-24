import { memo } from "react";
import type { PingTarget } from "../../data/pingTargets";
import type { HealthCell } from "../../hooks/useMonitorData";
import type { TargetStat, TickEvent } from "../../services/contract";
import type { JudgeResult } from "../../services/judge";
import { HealthBar } from "./HealthBar";
import { formatMs, formatRate, toneText, toneOf, VerdictPill } from "./verdict";

interface TargetRowProps {
  target: PingTarget;
  stat: TargetStat | undefined;
  judge: JudgeResult;
  /** v0.22：该目标处于"数据中断"（连续失败 ≥3 包或静默 >6 秒，§5.8.9） */
  stale?: boolean;
  tick: TickEvent | undefined;
  health: HealthCell[] | undefined;
  /** 点一行进详情页（时间机器）。 */
  onSelect?: () => void;
}

/** 状态点：最近一包的结果，1 Hz 闪一下，用来"看见"程序还活着。 */
function liveDot(tick: TickEvent | undefined): string {
  if (!tick) return "bg-muted-foreground";
  return tick.status === "ok" ? "bg-success" : "bg-destructive";
}

/**
 * 一行目标（ui-spec §3.1 目标行）。
 *
 * 信息密度取舍：名称 + 地址 + 延迟 + 成功率 + 判定胶囊 + 24h 健康条。
 * 采样细节（每包的 status、rtt 序列）不进主界面 —— 那是详情页的事。
 */
export const TargetRow = memo(function TargetRow({
  target,
  stat,
  judge,
  stale,
  tick,
  health,
  onSelect,
}: TargetRowProps) {
  const tone = toneOf(judge);
  return (
    <button
      type="button"
      onClick={onSelect}
      className="w-full rounded-md px-2 py-1.5 text-left transition-colors hover:bg-muted/30"
      title={target.note ?? target.host}
    >
      <div className="flex items-center gap-2 text-sm">
        <i className={`h-1.5 w-1.5 shrink-0 rounded-full ${liveDot(tick)}`} />
        <span className="shrink-0 text-card-foreground">{target.label}</span>
        <span className="min-w-0 flex-1 truncate font-mono text-[11px] text-muted-foreground">
          {target.host}
        </span>
        <span className="w-16 shrink-0 text-right tabular-nums text-card-foreground">
          {stale ? "—" : formatMs(stat?.rtt_p50 ?? null)}
        </span>
        <span className={`w-14 shrink-0 text-right tabular-nums ${stale ? "text-destructive" : toneText[tone]}`}>
          {stale ? "—" : formatRate(stat?.success_rate ?? null)}
        </span>
        {stale ? (
          <span
            className="shrink-0 rounded-full bg-destructive/10 px-2 py-0.5 text-[11px] font-medium text-destructive"
            title="连续 3 个包没有响应，或已经 6 秒没有新数据包"
          >
            数据中断
          </span>
        ) : (
          <VerdictPill result={judge} />
        )}
      </div>
      <HealthBar cells={health ?? EMPTY_CELLS} height={5} className="mt-1.5" />
    </button>
  );
});

const EMPTY_CELLS: HealthCell[] = new Array(1440).fill("none");
