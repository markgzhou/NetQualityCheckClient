import { useState } from "react";
import { Button } from "../components/ui/Button";
import { Card } from "../components/ui/Card";
import { Input } from "../components/ui/Input";
import { Badge } from "../components/ui/Badge";
import { RttChart } from "../components/charts/RttChart";
import { DEFAULT_RUN_PARAMS, probeErrorText, type RunParams } from "../services/probe";
import { DEFAULT_PROBE_TARGET } from "../data/pingTargets";
import type { ProbePhase, ProbeRunView } from "../hooks/useProbeRun";

const phaseBadge: Record<
  ProbePhase,
  { label: string; tone: "neutral" | "running" | "completed" | "cancelled" | "failed" }
> = {
  idle: { label: "空闲", tone: "neutral" },
  running: { label: "运行中", tone: "running" },
  completed: { label: "完成", tone: "completed" },
  cancelled: { label: "已取消", tone: "cancelled" },
  aborted: { label: "已中止", tone: "cancelled" },
  failed: { label: "失败", tone: "failed" },
};

function formatMs(value: number | null): string {
  return value === null ? "—" : `${value.toFixed(1)} ms`;
}

/**
 * 实时探测页（展示层）。
 *
 * run 状态与事件订阅已上提到 `App`（`useProbeRun`），本页只负责表单输入与展示，
 * 因此切走再回来曲线 / 统计卡片 / 徽标状态连续，不重置。
 */
export function ProbePage({ probe }: { probe: ProbeRunView }) {
  // 初值与「首次进入自动开跑」同源（ui-spec §7.1，v0.21）：都读 `DEFAULT_RUN_PARAMS`，不各写一份字面量。
  const [target, setTarget] = useState(DEFAULT_RUN_PARAMS.target);
  const [count, setCount] = useState(DEFAULT_RUN_PARAMS.count);
  const [intervalMs, setIntervalMs] = useState(DEFAULT_RUN_PARAMS.interval_ms);
  const [timeoutMs, setTimeoutMs] = useState(DEFAULT_RUN_PARAMS.timeout_ms);
  const [size, setSize] = useState(DEFAULT_RUN_PARAMS.size);

  const { phase, ticks, tickBase, summary, error, running, start, stop } = probe;


  const onStart = () => {
    const params: RunParams = {
      target: target.trim(),
      count,
      size,
      timeout_ms: timeoutMs,
      interval_ms: intervalMs,
    };
    void start(params);
  };

  const onStop = () => {
    void stop();
  };

  // `ticks` 只是滑动窗口（超过 5000 包会裁掉老包），计数也必须带上 `tickBase`，
  // 否则长 run 的"发送 / 接收"会永久停在 5000。
  const received = tickBase + ticks.length;
  const visibleLost = ticks.reduce((n, tick) => (tick.rtt_ms === null ? n + 1 : n), 0);
  const recv = summary?.samples_recv ?? received - visibleLost;
  const sent = summary?.samples_sent ?? received;
  const lossRate =
    sent === 0 ? "—" : `${((summary?.loss_rate ?? 0) * 100).toFixed(1)}%`;

  // 契约 RunSummary 未冻结 max_ms；这里从已收 ok 样本计算 max 展示。
  const maxMs = ticks.reduce<number | null>((acc, tick) => {
    if (tick.rtt_ms === null) return acc;
    return acc === null ? tick.rtt_ms : Math.max(acc, tick.rtt_ms);
  }, null);

  const badge = phaseBadge[phase];

  return (
    <div className="flex h-full min-h-0 flex-col gap-4">
      <Card className="shrink-0">
        <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-5">
          <Input
            label="目标（域名 / IPv4）"
            value={target}
            onChange={(e) => setTarget(e.target.value)}
            placeholder={DEFAULT_PROBE_TARGET}
          />
          <Input
            label="次数 count（1–10000）"
            type="number"
            min={1}
            max={10000}
            value={count}
            onChange={(e) => setCount(Number(e.target.value))}
          />
          <Input
            label="间隔 interval_ms（200–60000）"
            type="number"
            min={200}
            max={60000}
            value={intervalMs}
            onChange={(e) => setIntervalMs(Number(e.target.value))}
          />
          <Input
            label="超时 timeout_ms（100–60000）"
            type="number"
            min={100}
            max={60000}
            value={timeoutMs}
            onChange={(e) => setTimeoutMs(Number(e.target.value))}
          />
          <Input
            label="载荷 size（0–65500）"
            type="number"
            min={0}
            max={65500}
            value={size}
            onChange={(e) => setSize(Number(e.target.value))}
          />
        </div>
        <div className="mt-4 flex items-center gap-3">
          <Button variant="primary" onClick={onStart} disabled={running}>
            开始探测
          </Button>
          <Button variant="danger" onClick={onStop} disabled={!running}>
            停止
          </Button>
          <Badge tone={badge.tone}>{badge.label}</Badge>
          {error ? (
            <span className="text-sm text-destructive">
              {error.code} · {probeErrorText(error)}
            </span>
          ) : null}
        </div>
      </Card>

      <Card className="flex min-h-[260px] flex-1 flex-col">
        <h2 className="mb-3 shrink-0 text-sm font-medium text-foreground">RTT 曲线（全局包序号）</h2>
        <div className="min-h-0 flex-1">
          <RttChart ticks={ticks} firstIndex={tickBase} />
        </div>
      </Card>

      <Card className="shrink-0">
        <h2 className="mb-3 text-sm font-medium text-foreground">统计</h2>
        <div className="grid grid-cols-2 gap-3 sm:grid-cols-4 lg:grid-cols-7">
          <StatTile label="发送" value={String(sent)} />
          <StatTile label="接收" value={String(recv)} />
          <StatTile label="丢包率" value={lossRate} />
          <StatTile label="min" value={formatMs(summary?.min_ms ?? null)} />
          <StatTile label="avg" value={formatMs(summary?.avg_ms ?? null)} />
          <StatTile label="p95" value={formatMs(summary?.p95_ms ?? null)} />
          <StatTile label="max" value={formatMs(maxMs)} />
        </div>
      </Card>
    </div>
  );
}

function StatTile({ label, value }: { label: string; value: string }) {
  return (
    <div className="rounded-md border border-border bg-muted/60 px-3 py-2">
      <div className="text-xs text-muted-foreground">{label}</div>
      <div className="mt-1 text-sm font-medium text-foreground">{value}</div>
    </div>
  );
}
