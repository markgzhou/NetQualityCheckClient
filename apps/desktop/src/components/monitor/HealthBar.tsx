import { memo } from "react";
import type { HealthCell } from "../../hooks/useMonitorData";

const cellClass: Record<HealthCell, string> = {
  ok: "bg-success/80", // ≥97%
  bad: "bg-destructive/80", // 有记录但 <97%
  none: "bg-muted/60", // 没有记录（含不满 24 小时的左侧空档）
};

interface HealthBarProps {
  cells: HealthCell[];
  /** 高度，px；主界面行内 6，详情页 10。 */
  height?: number;
  className?: string;
}

/**
 * 24 小时健康条：**一格 = 一分钟**（`ui-spec` §5.6）。
 * 1440 格在副标题里细到 0.5px 也无所谓 —— 用户看的是"有没有红点"，不是数格子。
 * 只做颜色，不加 tooltip 逐格命中（逐格信息在详情页的时间机器里）。
 */
export const HealthBar = memo(function HealthBar({
  cells,
  height = 6,
  className = "",
}: HealthBarProps) {
  return (
    <div
      className={`flex w-full gap-px overflow-hidden rounded-sm ${className}`}
      style={{ height }}
      role="img"
      aria-label="最近 24 小时健康条，每格一分钟"
    >
      {cells.map((cell, index) => (
        <i key={index} className={`flex-1 ${cellClass[cell]}`} />
      ))}
    </div>
  );
});
