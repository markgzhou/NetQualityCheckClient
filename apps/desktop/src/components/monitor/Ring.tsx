import { toneRing, type VerdictTone } from "./verdict";

interface RingProps {
  /** 成功率 0–1；`null` = 无样本，画空环。 */
  rate: number | null;
  tone: VerdictTone;
  /** 环中心主文案（一般是成功率）。 */
  center: string;
  /** 环中心副文案（一般是"平均 24 ms"）。 */
  caption?: string;
  size?: number;
}

/**
 * 大环形进度（腾讯电脑管家风格的核心数字）。
 * 用 SVG stroke-dasharray 画，不引图表库；进度按 0–360° 映射，>100% 不会溢出。
 */
export function Ring({ rate, tone, center, caption, size = 116 }: RingProps) {
  const stroke = 9;
  const radius = (size - stroke) / 2;
  const circumference = 2 * Math.PI * radius;
  const clamped = rate === null ? 0 : Math.min(1, Math.max(0, rate));
  const dash = circumference * clamped;

  return (
    <div className="relative shrink-0" style={{ width: size, height: size }}>
      <svg width={size} height={size} className="-rotate-90">
        <circle
          cx={size / 2}
          cy={size / 2}
          r={radius}
          fill="none"
          stroke="var(--border)"
          strokeWidth={stroke}
        />
        {/* rate = null 时整段不渲染：零长度 + 圆头会在 12 点留一个彩色小点，
            看起来像"还在跑"，与「网络中断」自相矛盾（ui-spec v0.22 §5.8.9）。 */}
        {rate === null ? null : (
          <circle
            cx={size / 2}
            cy={size / 2}
            r={radius}
            fill="none"
            stroke={toneRing[tone]}
            strokeWidth={stroke}
            strokeLinecap="round"
            strokeDasharray={`${dash} ${circumference}`}
            style={{ transition: "stroke-dasharray 400ms ease" }}
          />
        )}
      </svg>
      <div className="absolute inset-0 flex flex-col items-center justify-center">
        <span className="text-xl font-semibold tabular-nums text-card-foreground">{center}</span>
        {caption ? <span className="mt-0.5 text-[11px] text-muted-foreground">{caption}</span> : null}
      </div>
    </div>
  );
}
