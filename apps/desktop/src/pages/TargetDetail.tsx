import { useEffect, useState } from "react";
import type { Bucket, MinuteRecord, TargetStat } from "../services/contract";
import { queryMinuteRecords, queryTimeline, queryWindowStats } from "../services/monitor";
import { findTarget, type PingTarget } from "../data/pingTargets";
import { judgeTarget, type JudgeResult } from "../services/judge";
import { BucketChart } from "../components/charts/BucketChart";
import { HealthBar } from "../components/monitor/HealthBar";
import { formatMs, formatRate, toneText, toneOf, shortLabel } from "../components/monitor/verdict";
import { Card } from "../components/ui/Card";
import { Table, Td, Th } from "../components/ui/Table";
import type { HealthCell } from "../hooks/useMonitorData";

const WINDOWS: { key: "1m" | "10m" | "30m" | "24h"; label: string }[] = [
  { key: "1m", label: "1 分钟" },
  { key: "10m", label: "10 分钟" },
  { key: "30m", label: "30 分钟" },
  { key: "24h", label: "24 小时" },
];

interface TargetDetailProps {
  host: string;
  health: HealthCell[] | undefined;
  onClose: () => void;
}

/**
 * 目标详情 + 时间机器（ui-spec §6 / §7）。
 *
 * 三块信息从上到下：四窗口统计（同一目标不同口径）、24h 时间轴（曲线 + 健康条 + 分钟记录）、
 * 点中某一分钟就展开该分钟的原始记录 —— 这就是"时间机器"的全部交互。
 */
export function TargetDetail({ host, health, onClose }: TargetDetailProps) {
  const target = findTarget(host);
  const [stats, setStats] = useState<Partial<Record<string, TargetStat>>>({});
  const [buckets, setBuckets] = useState<Bucket[]>([]);
  const [records, setRecords] = useState<MinuteRecord[]>([]);
  const [picked, setPicked] = useState<MinuteRecord | null>(null);

  useEffect(() => {
    let alive = true;
    const load = async () => {
      try {
        const entries = await Promise.all(
          WINDOWS.map(async (item) => {
            const result = await queryWindowStats(item.key, [host]);
            return [item.key, result.total] as const;
          }),
        );
        if (!alive) return;
        setStats(Object.fromEntries(entries));
      } catch {
        // 忽略：详情页拉失败不弹错，保留上一版数字。
      }
    };
    void load();
    const timer = setInterval(() => void load(), 5000);
    return () => {
      alive = false;
      clearInterval(timer);
    };
  }, [host]);

  useEffect(() => {
    let alive = true;
    const load = async () => {
      try {
        const [timeline, rows] = await Promise.all([
          queryTimeline(host, "24h"),
          queryMinuteRecords(host, Date.now() - 24 * 60 * 60 * 1000, Date.now(), 240),
        ]);
        if (!alive) return;
        setBuckets(timeline);
        setRecords(rows);
      } catch {
        // 同上。
      }
    };
    void load();
    const timer = setInterval(() => void load(), 30_000);
    return () => {
      alive = false;
      clearInterval(timer);
    };
  }, [host]);

  const judge: JudgeResult | undefined = stats["10m"]
    ? judgeTarget({
        sent: stats["10m"]!.sent,
        recv: stats["10m"]!.recv,
        rttP50: stats["10m"]!.rtt_p50,
        rttP95: stats["10m"]!.rtt_p95,
        baselineP95: stats["10m"]!.baseline_p95_ms,
        timeoutRuns: stats["10m"]!.timeout_runs
          ? {
              count: stats["10m"]!.timeout_runs!.count,
              maxLen: stats["10m"]!.timeout_runs!.max_len,
            }
          : null,
        direction: target?.direction ?? "cn",
      })
    : undefined;

  return (
    <div className="fixed inset-0 z-20 flex items-start justify-center overflow-y-auto bg-black/70 p-4">
      <div className="w-full max-w-4xl">
        <Card className="flex flex-col gap-3">
          <div className="flex items-start gap-2">
            <div className="min-w-0 flex-1">
              <h3 className="text-sm font-semibold text-foreground">
                {target?.label ?? host}
                <span className="ml-2 font-mono text-[11px] font-normal text-muted-foreground">{host}</span>
              </h3>
              <p className="mt-0.5 text-[11px] text-muted-foreground">
                {noteOf(target)} · 结论依据最近 10 分钟
              </p>
            </div>
            {judge ? (
              <span className={`text-xs font-medium ${toneText[toneOf(judge)]}`}>
                {judge.text}
              </span>
            ) : null}
            <button
              onClick={onClose}
              className="rounded-md border border-border px-2 py-1 text-xs text-foreground hover:border-muted-foreground"
            >
              关闭
            </button>
          </div>

          {/* 四窗口 */}
          <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
            {WINDOWS.map((item) => {
              const stat = stats[item.key];
              return (
                <div key={item.key} className="rounded-md bg-muted/60 p-2">
                  <div className="text-[11px] text-muted-foreground">{item.label}</div>
                  <div className="mt-1 text-lg font-semibold tabular-nums text-foreground">
                    {formatRate(stat?.success_rate ?? null)}
                  </div>
                  <div className="mt-0.5 text-[11px] tabular-nums text-muted-foreground/70">
                    {stat?.recv ?? 0}/{stat?.sent ?? 0} · P50 {formatMs(stat?.rtt_p50 ?? null)}
                    {stat?.rtt_p95 != null ? ` · P95 ${formatMs(stat.rtt_p95)}` : ""}
                  </div>
                </div>
              );
            })}
          </div>

          {/* 24h 曲线 */}
          <div>
            <div className="mb-1 flex items-center gap-2 text-[11px] text-muted-foreground">
              <span>最近 24 小时延迟</span>
              {buckets.length > 0 ? <span>{buckets.length} 个时间点</span> : null}
            </div>
            <BucketChart buckets={buckets} />
          </div>

          {/* 时间机器：健康条 + 分钟记录 */}
          <div>
            <div className="mb-1 flex items-center gap-2 text-[11px] text-muted-foreground">
              <span>时间机器 · 点一格看那一分钟</span>
              <span className="text-muted-foreground/70">（一格 = 一分钟，最新在右）</span>
            </div>
            <HealthBar cells={health ?? []} height={14} />
            <div className="mt-2 max-h-[200px] overflow-auto rounded-md border border-border">
              <Table className="text-[11px]">
                <thead className="sticky top-0 bg-muted text-muted-foreground">
                  <tr>
                    <Th className="px-2 py-1 font-normal">分钟</Th>
                    <Th className="px-2 py-1 text-right font-normal">发/收</Th>
                    <Th className="px-2 py-1 text-right font-normal">成功率</Th>
                    <Th className="px-2 py-1 text-right font-normal">P95</Th>
                    <Th className="px-2 py-1 text-right font-normal">身份</Th>
                  </tr>
                </thead>
                <tbody>
                  {records.map((row) => {
                    const lowRate = row.success_rate < 0.97;
                    // Td 自带 text-foreground，行级 text-destructive 会被单元格颜色压掉，
                    // 所以低成功率行的红字要在单元格上用 ! 强制覆盖（Tailwind v4 的后缀写法）。
                    const cellTone = lowRate ? "text-destructive!" : "";
                    return (
                      <tr
                        key={`${row.host}-${row.minute_start}`}
                        onClick={() => setPicked(row)}
                        className={`cursor-pointer hover:bg-muted/60 ${
                          lowRate ? "text-destructive" : ""
                        }`}
                      >
                        <Td className={`px-2 py-1 tabular-nums ${cellTone}`}>
                          {formatClock(row.minute_start)}
                        </Td>
                        <Td className={`px-2 py-1 text-right tabular-nums ${cellTone}`}>
                          {row.sent}/{row.recv}
                        </Td>
                        <Td className={`px-2 py-1 text-right tabular-nums ${cellTone}`}>
                          {formatRate(row.success_rate)}
                        </Td>
                        <Td className={`px-2 py-1 text-right tabular-nums ${cellTone}`}>
                          {formatMs(row.rtt_p95)}
                        </Td>
                        <Td className="px-2 py-1 text-right text-muted-foreground!">{row.identity}</Td>
                      </tr>
                    );
                  })}
                  {records.length === 0 ? (
                    <tr>
                      <Td colSpan={5} className="px-2 py-4 text-center text-muted-foreground/70!">
                        还没有落库的分钟记录（采满一分钟才有一行）
                      </Td>
                    </tr>
                  ) : null}
                </tbody>
              </Table>
            </div>

            {picked ? (
              <div className="mt-2 rounded-md bg-muted/70 p-2 text-[11px] text-foreground">
                <div className="mb-1 flex items-center justify-between">
                  <span className="tabular-nums text-foreground">
                    {formatClock(picked.minute_start)} 这一分钟
                  </span>
                  <button
                    onClick={() => setPicked(null)}
                    className="text-muted-foreground hover:text-foreground"
                  >
                    收起
                  </button>
                </div>
                <div className="grid grid-cols-2 gap-x-4 gap-y-1 tabular-nums sm:grid-cols-4">
                  <span>首包：{formatClock(picked.first_packet_at)}</span>
                  <span>
                    发/收：{picked.sent}/{picked.recv}
                  </span>
                  <span>成功率：{formatRate(picked.success_rate)}</span>
                  <span>身份：{picked.identity}</span>
                  <span>最小：{formatMs(picked.rtt_min)}</span>
                  <span>平均：{formatMs(picked.rtt_avg)}</span>
                  <span>P95：{formatMs(picked.rtt_p95)}</span>
                  <span>判定：{judge ? shortLabel(judge) : "—"}</span>
                </div>
              </div>
            ) : null}
          </div>
        </Card>
      </div>
    </div>
  );
}

function formatClock(ms: number): string {
  return new Date(ms).toLocaleString("zh-CN", {
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    hour12: false,
  });
}

function noteOf(target: PingTarget | undefined): string {
  if (!target) return "未知目标";
  const role = target.role === "reachability" ? "仅看通不通" : "参与质量判定";
  return `${target.kind === "ip" ? "IP 直连" : "域名解析"} · ${role}${target.note ? ` · ${target.note}` : ""}`;
}
