import type { ReactElement } from "react";
import {
  CartesianGrid,
  Line,
  LineChart,
  ResponsiveContainer,
  Tooltip,
  XAxis,
  YAxis,
} from "recharts";
import type { Bucket } from "../../services/contract";

/** 曲线 y 轴封顶：超过 1000 ms 的桶按 1000 ms 显示，避免个别离群点把曲线压成一条线。 */
const Y_MAX_CAP_MS = 1000;
/** 自适应 y 轴的下限跨度：全是很低的 P50 时不把噪声放大成锯齿。 */
const Y_MIN_SPAN_MS = 20;
/** 一个桶 = 一分钟；插占位点时往前一个真实点挪这么多。 */
const BUCKET_STEP_MS = 60_000;
/** 相邻两桶的时间差超过这个值就判定为"缺测"（60s 桶 + 30s 容忍抖动 / 落库对齐误差）。 */
const GAP_BREAK_MS = 90_000;

interface BucketChartProps {
  buckets: Bucket[];
  height?: number;
}

/** 画线用的一个时间点。 */
interface BucketPoint {
  /** 桶起点，epoch ms —— x 轴是**真时间**，不是序号。 */
  t: number;
  /** 画线的值：`rtt_p50` 封顶到 `Y_MAX_CAP_MS`；全丢包的桶是 `null`（断线，绝不补 0）。 */
  p50: number | null;
  /** 原始 P50，供 tooltip 读真值：封顶只影响画面，不影响读数。 */
  raw: number | null;
  lost: number | null;
  sent: number | null;
  /** 缺测占位点（不是真实桶）：纯粹为了让曲线在这里断开，字段全为 null。 */
  gap?: true;
}

/** 真实桶 → 画线点。 */
function toPoint(bucket: Bucket): BucketPoint {
  return {
    t: bucket.t,
    p50: bucket.rtt_p50 === null ? null : Math.min(bucket.rtt_p50, Y_MAX_CAP_MS),
    raw: bucket.rtt_p50,
    lost: bucket.lost,
    sent: bucket.sent,
  };
}

/**
 * 把 `buckets` 补齐成"含缺测占位点"的时间序列。
 *
 * `buckets` 里只有**有记录的分钟**：应用没跑的时段（例如机器休眠 4 小时）根本没有行。
 * 直接交给 recharts，它会拿"缺口前一个真实点"和"缺口后一个真实点"连一条直线，
 * 用户看到的就是"这段时间一直通"，而事实是**根本没测**。
 *
 * 所以相邻两桶时间差超过 `GAP_BREAK_MS` 时，在缺口里插 **1 个** `p50: null` 的占位点。
 * 为什么 1 个就够：`connectNulls={false}` 下只要折线遇到一个 null 值，就会在此处断开，
 * 与缺口跨度无关——铺 240 个空点不会让它断得更"彻底"，只会白撑大 x 轴的数据量。
 * 占位时间是 `t1 + BUCKET_STEP_MS`（不是缺口正中），保证它落在缺口内部、与前后真实点都不重合。
 *
 * 入参假定已按 `t` 升序（后端返回顺序）；占位点的 lost/sent 一律 null，不编造任何 RTT。
 */
function withGapBreakers(buckets: Bucket[]): BucketPoint[] {
  const points: BucketPoint[] = [];
  for (const bucket of buckets) {
    const prev = points.length > 0 ? points[points.length - 1] : null;
    if (prev !== null && bucket.t - prev.t > GAP_BREAK_MS) {
      points.push({ t: prev.t + BUCKET_STEP_MS, p50: null, raw: null, lost: null, sent: null, gap: true });
    }
    points.push(toPoint(bucket));
  }
  return points;
}

/** 本地时间 `HH:mm:ss`，x 轴刻度用。 */
function formatClock(ms: number): string {
  const d = new Date(ms);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

function formatMs(value: number | null): string {
  return value === null ? "全丢包" : `${value.toFixed(1)} ms`;
}

/** tooltip 走令牌，深/亮主题都跟着走。 */
function BucketTooltip(props: {
  active?: boolean;
  payload?: { payload: BucketPoint }[];
}): ReactElement | null {
  const { active, payload } = props;
  if (!active || !payload || payload.length === 0) return null;
  const d = payload[0].payload;
  if (d.gap === true) {
    return (
      <div className="rounded-md border border-border bg-card px-2.5 py-1.5 text-xs text-foreground shadow-md">
        <div className="text-muted-foreground">{formatClock(d.t)}</div>
        <div className="text-muted-foreground">这段时间没有测量</div>
      </div>
    );
  }
  return (
    <div className="rounded-md border border-border bg-card px-2.5 py-1.5 text-xs text-foreground shadow-md">
      <div className="text-muted-foreground">{formatClock(d.t)}</div>
      <div>P50 {formatMs(d.raw)}</div>
      <div className="text-muted-foreground">
        丢 {d.lost} / 发 {d.sent}
      </div>
    </div>
  );
}

/**
 * 时间轴延迟曲线（详情页用，recharts 版）。
 *
 * - x 轴是**真时间**（`t`，epoch ms），刻度格式化成本地 `HH:mm:ss`，`domain` 跟随数据；
 * - y 轴是桶内 `rtt_p50`，自适应但**封顶** `Y_MAX_CAP_MS`（1000 ms）：
 *   超过 1000 的按 1000 画，离群点不会把曲线压成一条直线；
 * - `rtt_p50 === null`（该桶全丢包）**原样断线**（`connectNulls={false}`），
 *   **绝不用 0 顶替** —— 0 会被读成"快得离谱"；
 * - **缺测时段也断线**：`buckets` 只含有记录的分钟，应用没跑的时段没有行，
 *   直接画会把缺口两端连成一条假直线（读成"这几小时一直通"）。
 *   交给 recharts 前先用 `withGapBreakers` 在缺口里插 1 个 `p50: null` 的占位点，
 *   配合 `connectNulls={false}` 断开，**不给缺测补任何数值**；
 * - 颜色全走 CSS 令牌（`--chart-1` / `--chart-grid` / `--muted-foreground`），亮色主题不再看不见网格。
 *
 * props 与上一版实现完全一致：`{ buckets, height = 220 }`，调用方无需改动。
 */
export function BucketChart({ buckets, height = 220 }: BucketChartProps): ReactElement {
  if (buckets.length === 0) {
    return (
      <div
        className="flex w-full items-center justify-center text-xs text-muted-foreground"
        style={{ height }}
      >
        还没有数据，采满一分钟后再看
      </div>
    );
  }

  const data: BucketPoint[] = withGapBreakers(buckets);

  return (
    <div className="w-full" style={{ height }}>
      <ResponsiveContainer width="100%" height="100%">
        <LineChart data={data} margin={{ top: 6, right: 12, bottom: 4, left: 0 }}>
          <CartesianGrid stroke="var(--chart-grid)" strokeDasharray="2 4" vertical={false} />
          <XAxis
            dataKey="t"
            type="number"
            domain={["dataMin", "dataMax"]}
            tickFormatter={formatClock}
            minTickGap={48}
            stroke="var(--muted-foreground)"
            tick={{ fontSize: 10 }}
          />
          <YAxis
            domain={[0, (dataMax: number) => Math.min(Math.max(Math.ceil(dataMax * 1.1), Y_MIN_SPAN_MS), Y_MAX_CAP_MS)]}
            width={58}
            tickFormatter={(v) => String(Math.round(v))}
            stroke="var(--muted-foreground)"
            tick={{ fontSize: 10 }}
            label={{
              value: "RTT P50 (ms)",
              angle: -90,
              position: "insideLeft",
              offset: 8,
              style: { fontSize: 10, fill: "var(--muted-foreground)", textAnchor: "middle" },
            }}
          />
          <Tooltip content={<BucketTooltip />} />
          <Line
            type="linear"
            dataKey="p50"
            dot={false}
            isAnimationActive={false}
            connectNulls={false}
            stroke="var(--chart-1)"
            strokeWidth={2}
          />
        </LineChart>
      </ResponsiveContainer>
    </div>
  );
}
