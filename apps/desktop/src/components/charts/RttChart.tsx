import { useEffect, useMemo, useRef, useState } from "react";
import type { PointerEvent as ReactPointerEvent, ReactElement } from "react";
import {
  CartesianGrid,
  Line,
  LineChart,
  ResponsiveContainer,
  Scatter,
  Tooltip,
  XAxis,
  YAxis,
} from "recharts";
import type { TickEvent } from "../../services/contract";

/** 跟随模式下默认视口宽度（包数）。 */
const DEFAULT_VIEW = 120;
/** 缩放最窄视口（包数）。 */
const MIN_VIEW = 20;
/** 视口内可见点数超过该值时按 stride 抽样。 */
const MAX_VISIBLE_POINTS = 600;
/** 丢包刻度超过该数量时按 stride 抽样。 */
const MAX_LOSS_MARKERS = 2000;

/** 类型沿用契约：`TickEvent` 来自 `services/contract.ts`，不重新定义。 */
type ProbeTick = TickEvent;

interface Point {
  seq: number;
  rtt: number | null;
  lost: boolean;
}

interface ViewRange {
  min: number;
  max: number;
}

/**
 * 跟随最新：视口**右边界钉死在最后一包**（`xMax = lastSeq`），宽度 120 包，
 * 新包进来时坐标轴整体往左走 —— 数据从右边进，而不是从左边一点点长出来。
 *
 * - 第 1 包 → `[1, 1]`；第 40 包 → `[1, 40]`；第 120 包 → `[1, 120]`；第 200 包 → `[81, 200]`。
 * - 最小跨度：`max - min` 不足 `MIN_VIEW` 时只往左收到 `max - (MIN_VIEW - 1)`，
 *   **不再**往左扩到 `DEFAULT_VIEW`（否则头几十包曲线只在左边，右半边永远是空的）。
 * - `xMin` 下限是 1，所以只有第 1 包时区间是退化的 `[1, 1]`，由下面的 `axisMin` 兜住。
 */
function followRange(n: number): ViewRange {
  const max = Math.max(1, Math.floor(n));
  let min = Math.max(1, max - (DEFAULT_VIEW - 1));
  if (max - min < MIN_VIEW) min = Math.max(1, max - (MIN_VIEW - 1));
  return { min, max };
}

const clamp = (v: number, lo: number, hi: number) => Math.min(Math.max(v, lo), hi);

/** 丢包刻度：贴底画 2px 宽、6px 高的竖线。 */
function LossTick(props: { cx?: number; cy?: number }): ReactElement {
  const { cx = 0, cy = 0 } = props;
  return <rect x={cx - 1} y={cy - 6} width={2} height={6} fill="var(--chart-2)" />;
}

interface TooltipPayloadItem {
  payload: Point;
}

function ChartTooltip(props: { active?: boolean; payload?: TooltipPayloadItem[] }): ReactElement | null {
  const { active, payload } = props;
  if (!active || !payload || payload.length === 0) return null;
  const d = payload[0].payload;
  return (
    <div className="rounded-md border border-border bg-card px-2.5 py-1.5 text-xs text-foreground shadow-md">
      <div>#{d.seq}</div>
      <div>{d.lost ? "丢包" : `${(d.rtt ?? 0).toFixed(1)} ms`}</div>
    </div>
  );
}

/**
 * 单次诊断 RTT 曲线（recharts 版）。
 *
 * - x 轴 = 全局包序号（`firstIndex` 补偿被 `TICK_CAP` 裁掉的老包，不会跳回左边）；
 *   默认跟随最新：右边界钉在最新一包，新点从右侧进入、坐标轴整体往左滚；
 * - 按住拖动平移 → 自动关闭跟随，右上角出现「跟随最新」按钮；
 * - 滚轮以光标为锚缩放，最窄 20 包、最宽到本次 run 全部已采包；
 * - 点「跟随最新」或双击图表 → 回到跟随模式并复位；
 * - 超时点断线不补 0，下沿画丢包刻度。组件内部不订阅任何事件，纯受控展示。
 */
export function RttChart({
  ticks,
  firstIndex = 0,
}: {
  ticks: ProbeTick[];
  firstIndex?: number;
}): ReactElement {
  const hostRef = useRef<HTMLDivElement>(null);
  const dragRef = useRef<{ startX: number; min: number; max: number; moved: boolean } | null>(null);
  const [follow, setFollow] = useState(true);
  const [manual, setManual] = useState<ViewRange | null>(null);
  const prevFirstIndexRef = useRef(firstIndex);

  /** 最后一包的全局序号 = 视口 / 缩放 / 拖动的真正上界。 */
  const lastSeq = firstIndex + ticks.length;

  // 换 run（firstIndex 归零 / 变化）时旧视口序号作废，复位跟随。
  useEffect(() => {
    if (prevFirstIndexRef.current !== firstIndex) {
      prevFirstIndexRef.current = firstIndex;
      setFollow(true);
      setManual(null);
      return;
    }
    prevFirstIndexRef.current = firstIndex;
  }, [firstIndex]);

  const viewport = useMemo<ViewRange>(() => {
    const n = Math.max(1, lastSeq);
    if (follow || manual === null) return followRange(n);
    const min = clamp(manual.min, 1, n);
    const max = clamp(manual.max, min, n);
    return { min, max };
  }, [follow, manual, lastSeq]);

  const viewportRef = useRef(viewport);
  viewportRef.current = viewport;

  const allPoints = useMemo<Point[]>(
    () =>
      ticks.map((tick, idx) => ({
        seq: firstIndex + idx + 1,
        rtt: tick.rtt_ms,
        lost: tick.rtt_ms === null,
      })),
    [ticks, firstIndex],
  );

  // 抽样：只交视口内的点 + 两侧各 1 个邻居（曲线贴边不悬空）；可见点 > 600 按 stride 抽。
  const { data, lossData } = useMemo(() => {
    const { min, max } = viewport;
    const inView: Point[] = [];
    let firstIdx = -1;
    let lastIdx = -1;
    allPoints.forEach((p, i) => {
      if (p.seq >= min && p.seq <= max) {
        if (firstIdx === -1) firstIdx = i;
        lastIdx = i;
        inView.push(p);
      }
    });

    const neighbors: Point[] = [];
    if (firstIdx > 0) neighbors.push(allPoints[firstIdx - 1]);
    if (lastIdx >= 0 && lastIdx < allPoints.length - 1) {
      neighbors.push(allPoints[lastIdx + 1]);
    }

    let stride = 1;
    if (inView.length > MAX_VISIBLE_POINTS) {
      stride = Math.ceil(inView.length / MAX_VISIBLE_POINTS);
    }
    const sampled = inView.filter((_, i) => i % stride === 0);

    const lost = inView.filter((p) => p.lost);
    let lossStride = 1;
    if (lost.length > MAX_LOSS_MARKERS) {
      lossStride = Math.ceil(lost.length / MAX_LOSS_MARKERS);
    }
    const lossData = lost
      .filter((_, i) => i % lossStride === 0)
      .map((p) => ({ seq: p.seq, y: 0 }));

    return { data: [...neighbors, ...sampled], lossData };
  }, [allPoints, viewport]);

  const resetFollow = () => {
    setFollow(true);
    setManual(null);
  };

  // 平移：Δpx 换算成包数，整体夹在 [1, lastSeq] 内。
  const onPointerDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    const v = viewportRef.current;
    dragRef.current = { startX: e.clientX, min: v.min, max: v.max, moved: false };
    e.currentTarget.setPointerCapture(e.pointerId);
  };

  const onPointerMove = (e: ReactPointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    const host = hostRef.current;
    if (!drag || !host) return;
    const n = Math.max(1, lastSeq);
    const width = host.getBoundingClientRect().width;
    if (width <= 0) return;
    if (!drag.moved) {
      drag.moved = true;
      setFollow(false);
    }
    const dx = e.clientX - drag.startX;
    const unitsPerPx = (drag.max - drag.min) / width;
    let min = drag.min - dx * unitsPerPx;
    let max = drag.max - dx * unitsPerPx;
    if (min < 1) {
      max += 1 - min;
      min = 1;
    }
    if (max > n) {
      min -= max - n;
      max = n;
    }
    if (min < 1) min = 1;
    setManual({ min, max });
  };

  const endDrag = (e: ReactPointerEvent<HTMLDivElement>) => {
    dragRef.current = null;
    if (e.currentTarget.hasPointerCapture(e.pointerId)) {
      e.currentTarget.releasePointerCapture(e.pointerId);
    }
  };

  // 滚轮缩放：以光标位置为锚点；wheel 需 passive:false 才能 preventDefault 阻止页面滚动。
  useEffect(() => {
    const host = hostRef.current;
    if (!host) return;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      const n = Math.max(1, lastSeq);
      if (n <= 0) return;
      const rect = host.getBoundingClientRect();
      const width = rect.width;
      if (width <= 0) return;
      const { min, max } = viewportRef.current;
      const px = e.clientX - rect.left;
      const anchor = min + (px / width) * (max - min);
      const span = max - min;
      const k = e.deltaY > 0 ? 0.85 : 1.18;
      const newSpan = clamp(span * k, MIN_VIEW, n);
      const f = span > 0 ? (anchor - min) / span : 0.5;
      let newMin = anchor - f * newSpan;
      let newMax = newMin + newSpan;
      if (newMin < 1) {
        newMin = 1;
        newMax = 1 + newSpan;
      }
      if (newMax > n) {
        newMax = n;
        newMin = n - newSpan;
      }
      if (newMin < 1) newMin = 1;
      setFollow(false);
      setManual({ min: newMin, max: newMax });
    };
    host.addEventListener("wheel", onWheel, { passive: false });
    return () => host.removeEventListener("wheel", onWheel);
  }, [lastSeq]);

  // 退化区间（只有第 1 包时 `min === max`）d3 拿不到可用刻度：只往左补 1 个单位，
  // 右边界仍是 `lastSeq` —— 最新一包永远贴在右边。
  const axisMin = viewport.max > viewport.min ? viewport.min : Math.max(0, viewport.min - 1);

  if (ticks.length === 0) {
    return (
      <div className="flex h-full min-h-0 items-center justify-center text-sm text-muted-foreground">
        等待第一包…
      </div>
    );
  }

  return (
    <div
      ref={hostRef}
      className="relative h-full w-full min-h-0"
      style={{ touchAction: "none" }}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={endDrag}
      onPointerCancel={endDrag}
      onDoubleClick={resetFollow}
    >
      <ResponsiveContainer width="100%" height="100%">
        <LineChart data={data} margin={{ top: 8, right: 12, bottom: 4, left: 0 }}>
          <CartesianGrid stroke="var(--chart-grid)" strokeDasharray="2 4" vertical={false} />
          <XAxis
            dataKey="seq"
            type="number"
            domain={[axisMin, viewport.max]}
            allowDataOverflow
            tickFormatter={(v) => String(Math.round(v))}
            stroke="var(--muted-foreground)"
            tick={{ fontSize: 10 }}
          />
          <YAxis
            domain={[0, "auto"]}
            width={44}
            tickFormatter={(v) => `${Math.round(v)} ms`}
            stroke="var(--muted-foreground)"
            tick={{ fontSize: 10 }}
          />
          <Tooltip content={<ChartTooltip />} />
          <Line
            type="linear"
            dataKey="rtt"
            dot={false}
            isAnimationActive={false}
            stroke="var(--chart-1)"
            strokeWidth={1.5}
            connectNulls={false}
          />
          <Scatter data={lossData} dataKey="y" shape={LossTick} />
        </LineChart>
      </ResponsiveContainer>
      {!follow ? (
        <button
          type="button"
          onClick={resetFollow}
          className="absolute right-3 top-3 rounded-md border border-border bg-card/90 px-2.5 py-1 text-xs text-foreground hover:border-muted-foreground"
        >
          跟随最新
        </button>
      ) : null}
    </div>
  );
}
