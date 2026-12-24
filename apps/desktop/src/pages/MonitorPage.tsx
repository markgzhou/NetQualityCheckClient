import { useMemo, useState } from "react";
import { DIRECTIONS, type DirectionMeta, type PingTarget } from "../data/pingTargets";
import { useEnvWarmup } from "../hooks/useEnvWarmup";
import { DISPLAY_WINDOWS, useMonitorData, type MonitorData } from "../hooks/useMonitorData";
import type { TargetStat } from "../services/contract";
import { MAINLAND_SLOW_RTT_MS, countMainlandAnomalies } from "../services/identity";
import {
  isTargetStale,
  judgeDirection,
  judgeOffline,
  judgeTarget,
  type JudgeResult,
} from "../services/judge";
import { HealthBar } from "../components/monitor/HealthBar";
import { EnvWarmupOverlay } from "../components/monitor/EnvWarmupOverlay";
import { Ring } from "../components/monitor/Ring";
import { TargetRow } from "../components/monitor/TargetRow";
import { formatMs, formatRate, formatUptime, toneOf, toneText } from "../components/monitor/verdict";
import { Card } from "../components/ui/Card";
import { TargetDetail } from "./TargetDetail";

/** 把一条 `TargetStat` 投影成判定输入（Rust 出数字、前端出结论的分界线就在这里）。 */
function judgeOf(stat: TargetStat | undefined, target: PingTarget): JudgeResult {
  return judgeTarget({
    sent: stat?.sent ?? 0,
    recv: stat?.recv ?? 0,
    rttP50: stat?.rtt_p50 ?? null,
    rttP95: stat?.rtt_p95 ?? null,
    baselineP95: stat?.baseline_p95_ms ?? null,
    timeoutRuns: stat?.timeout_runs
      ? { count: stat.timeout_runs.count, maxLen: stat.timeout_runs.max_len }
      : null,
    direction: target.direction,
  });
}

function identityLabel(identity: MonitorData["identity"]): { text: string; className: string } {
  const value = identity?.identity ?? null;
  if (value === "mainland") {
    return { text: "中国境内畅通", className: "bg-accent text-accent-foreground" };
  }
  if (value === "global") {
    return { text: "全球畅通", className: "bg-success/10 text-success" };
  }
  return { text: "身份待定", className: "bg-muted text-muted-foreground" };
}

/**
 * 主界面（ui-spec §3.1）：左右两栏 — 左"中国大陆方向"、右"国际方向"。
 *
 * 默认状态就是"简洁"：一眼能看出"现在好不好"，其它全在详情页。
 * 结论口径固定为**最近 10 分钟**，与上方展示窗口解耦 —— 用户切到 1 分钟只是换展示窗口，
 * 结论仍按 10 分钟算；这条口径由代码保证，界面底部不再重复解释。
 */
export function MonitorPage() {
  const data = useMonitorData();
  // 启动热身（ui-spec §8.4）：前 3 秒只探路、不采集，界面上盖一层「正在检测网络环境」。
  const warmup = useEnvWarmup();
  const [selectedHost, setSelectedHost] = useState<string | null>(null);
  const identity = identityLabel(data.identity);
  const running = data.state?.running ?? false;

  const showReachability = data.identity?.identity === "global";

  // v0.22：整页任一目标的数据都断了，就把底部"最近结算"改成历史口径，避免"中断 + 100%"同框。
  const offlineAll = useMemo(
    () =>
      judgeOffline(
        data.monitoredHosts.map((host) => {
          const stat = data.stats.get(host);
          return {
            consecutive_fail: stat?.consecutive_fail ?? 0,
            silent_ms: stat?.silent_ms ?? null,
          };
        }),
      ),
    [data.monitoredHosts, data.stats],
  );

  return (
    <div className="relative flex h-full flex-col gap-3">
      {/* 顶栏：身份 + 运行状态 + 展示窗口 */}
      <div className="flex flex-wrap items-center gap-3">
        <span
          className={`rounded-full px-2.5 py-0.5 text-xs font-medium ${identity.className}`}
          title={
            data.identity
              ? `判定依据：大陆 ${data.identity.evidence.mainland_recv}/${data.identity.evidence.mainland_total}（${countMainlandAnomalies(data.identity.evidence)} 个超时或 ≥${MAINLAND_SLOW_RTT_MS} ms），封锁组 ${data.identity.evidence.blocked_recv}/${data.identity.evidence.blocked_total}`
              : "启动时对大陆 / 海外 / 敏感站点各测一轮，只判定一次"
          }
        >
          {identity.text}
        </span>

        <span className="text-xs text-muted-foreground">
          {!running ? (
            "采集未启动"
          ) : (
            <>
              监测中 <span className="tabular-nums text-foreground">{formatUptime(data.uptimeMs)}</span>
            </>
          )}
        </span>

        <div className="ml-auto flex items-center gap-1 rounded-md bg-muted p-0.5">
          {DISPLAY_WINDOWS.map((item) => (
            <button
              key={item.key}
              onClick={() => data.setWindow(item.key)}
              aria-pressed={data.window === item.key}
              className={`rounded px-2.5 py-1 text-xs transition-colors ${
                data.window === item.key
                  ? "border border-primary bg-primary font-semibold text-primary-foreground"
                  : "border border-transparent text-muted-foreground hover:text-foreground"
              }`}
            >
              {item.label.replace("最近 ", "")}
            </button>
          ))}
        </div>
      </div>

      {data.error ? (
        <div className="rounded-md border border-destructive/60 bg-destructive/10 px-3 py-2 text-xs text-destructive">
          {data.error}
        </div>
      ) : null}

      {data.state && data.state.degraded.length > 0 ? (
        <div className="rounded-md border border-warning/60 bg-warning/10 px-3 py-2 text-xs text-warning">
          {data.state.degraded.length >= data.monitoredHosts.length
            ? `全部 ${data.monitoredHosts.length} 个目标采集失败：`
            : `${data.state.degraded.length} 个目标采集失败：`}
          {data.state.degraded.map((item) => item.host).join("、")}
          {data.state.degraded.length >= data.monitoredHosts.length ? (
            "，正在自动重连…"
          ) : (
            <span className="ml-1 text-warning/70">（其余目标不受影响）</span>
          )}
        </div>
      ) : null}

      {/* 两栏 */}
      <div className="grid flex-1 grid-cols-1 gap-3 lg:grid-cols-2">
        {DIRECTIONS.map((meta) => (
          <DirectionColumn
            key={meta.key}
            meta={meta}
            data={data}
            hideReachabilityGroup={!showReachability}
            onSelectTarget={setSelectedHost}
          />
        ))}
      </div>

      {/* 最近结算 + 数据积累提示 */}
      <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-[11px] text-muted-foreground">
        {data.lastMinute ? (
          <span className="tabular-nums">
            {offlineAll.offline ? "最后一次结算" : "最近结算"} {data.lastMinute.host} ·{" "}
            {new Date(data.lastMinute.minute_start).toLocaleTimeString("zh-CN", { hour12: false })}
            ：{data.lastMinute.recv}/{data.lastMinute.sent}
            {offlineAll.offline ? (
              <span className="ml-1 text-destructive/80">（当前已中断，数字为断连前的结算）</span>
            ) : (
              `（${formatRate(data.lastMinute.success_rate)}）`
            )}
          </span>
        ) : null}
        <span className="ml-auto text-muted-foreground/70">数据积累中，满 24 小时后健康条才完整</span>
      </div>

      {selectedHost ? (
        <TargetDetail
          host={selectedHost}
          health={data.health.get(selectedHost)}
          onClose={() => setSelectedHost(null)}
        />
      ) : null}

      {/* 盖在最上层：热身期没有任何数字可看，别让用户对着满屏「—」猜是不是坏了 */}
      {warmup.warming ? <EnvWarmupOverlay progress={warmup.progress} /> : null}
    </div>
  );
}

interface ColumnProps {
  meta: DirectionMeta;
  data: MonitorData;
  hideReachabilityGroup: boolean;
  onSelectTarget: (host: string) => void;
}

/** 单栏：标题 + 一句话结论 + 环形成功率 + 三个小指标 + 分组目标行。 */
function DirectionColumn({ meta, data, hideReachabilityGroup, onSelectTarget }: ColumnProps) {
  const qualityTargets = meta.sections
    .filter((section) => section.role === "quality")
    .flatMap((section) => section.targets);

  const qualityJudges = qualityTargets.map((target) =>
    judgeOf(data.judgeStats.get(target.host) ?? data.stats.get(target.host), target),
  );
  const conclusion = useMemo(() => judgeDirection(qualityJudges), [qualityJudges]);

  // v0.22：断网 / 进程退出后不再有新包，窗口里只剩旧成功样本 → 必须靠新鲜度兜住（§5.8.9）。
  const offline = useMemo(
    () =>
      judgeOffline(
        qualityTargets.map((target) => {
          const stat = data.stats.get(target.host);
          return {
            consecutive_fail: stat?.consecutive_fail ?? 0,
            silent_ms: stat?.silent_ms ?? null,
          };
        }),
      ),
    [qualityTargets, data.stats],
  );

  const total = meta.key === "cn" ? data.totals.cn : data.totals.intl;
  const ringRate = total?.success_rate ?? null;
  const tone = offline.offline ? "bad" : toneOf(conclusion);

  // 最差目标：成功率最低的那个，用来回答"到底哪个地址出问题"。
  const worst = useMemo(() => {
    const measured = qualityTargets
      .map((target) => ({ target, stat: data.stats.get(target.host) }))
      .filter((item) => item.stat && item.stat.success_rate !== null);
    if (measured.length === 0) return null;
    return measured.reduce((acc, item) =>
      (item.stat!.success_rate ?? 1) < (acc.stat!.success_rate ?? 1) ? item : acc,
    );
  }, [qualityTargets, data.stats]);

  return (
    <Card className="flex flex-col gap-3">
      <div className="flex items-baseline gap-2">
        <h2 className="text-sm font-semibold text-card-foreground">{meta.title}</h2>
        <span className="text-[11px] text-muted-foreground">{meta.subtitle}</span>
      </div>

      <div className="flex items-center gap-4">
        <Ring
          rate={offline.offline ? null : ringRate}
          tone={tone}
          center={offline.offline ? "—" : formatRate(ringRate)}
          caption={offline.offline ? "网络中断" : total?.rtt_p50 != null ? `平均 ${formatMs(total.rtt_p50)}` : "成功率"}
        />
        <div className="min-w-0 flex-1">
          <p className={`text-base font-medium ${toneText[tone]}`}>
            {offline.offline ? offline.text : directionText(conclusion, total)}
          </p>
          <div className="mt-2 grid grid-cols-3 gap-2 text-[11px] text-muted-foreground">
            <div>
              <div className="tabular-nums text-card-foreground">{total?.sent ?? 0}</div>
              发出
            </div>
            <div>
              <div className="tabular-nums text-card-foreground">{total?.recv ?? 0}</div>
              收回
            </div>
            <div className="min-w-0">
              <div className="truncate tabular-nums text-card-foreground">
                {worst ? worst.target.label : "—"}
              </div>
              最差目标
            </div>
          </div>
        </div>
      </div>

      <div className="flex flex-col gap-1">
        {meta.sections.map((section) => {
          const hidden = section.role === "reachability" && hideReachabilityGroup;
          return (
            <div key={section.role} className="flex flex-col gap-0.5">
              <div className="mt-1 flex items-baseline gap-2">
                <span className="text-[11px] font-medium text-muted-foreground">{section.title}</span>
                <span className="text-[10px] text-muted-foreground/70">{section.hint}</span>
              </div>
              {hidden ? (
                <p className="px-2 py-1 text-[11px] text-muted-foreground/70">
                  当前身份下不监测（敏感站点只在「全球畅通」时才有意义）
                </p>
              ) : (
                section.targets.map((target) => (
                  <TargetRow
                    key={target.host}
                    target={target}
                    stat={data.stats.get(target.host)}
                    judge={judgeOf(data.judgeStats.get(target.host) ?? data.stats.get(target.host), target)}
                    stale={isTargetStale({
                      consecutive_fail: data.stats.get(target.host)?.consecutive_fail ?? 0,
                      silent_ms: data.stats.get(target.host)?.silent_ms ?? null,
                    })}
                    tick={data.live.get(target.host)}
                    health={data.health.get(target.host)}
                    onSelect={() => onSelectTarget(target.host)}
                  />
                ))
              )}
            </div>
          );
        })}
      </div>

      <div className="mt-auto">
        <HealthBar cells={combinedHealth(meta, data)} height={6} />
        <p className="mt-1 text-[10px] text-muted-foreground/70">
          {meta.title}整体 · 最近 24 小时（任一目标成功率低于 97% 即标红该分钟）
        </p>
      </div>
    </Card>
  );
}

/**
 * 方向结论的文案：**数字必须与判据同源**（ui-spec §8.1「方向级数字必须与判据同源」，改动记录 38）。
 *
 * - `elevated`：判据是 **P50 > 延迟阈值**，显示也必须是 **P50** —— 用方向级 P50，
 *   与环形里的"平均 X ms"同一个数。判 P50 却显示 P95，就会出现"可通，延迟偏高（331 ms）"
 *   配环形"平均 59 ms"，两个数打架，用户会认为判定坏了。
 * - `fluctuating`：判据是 **P95 ÷ P50 ≥ 2.5 且 P95 > 50 ms**，结论本身就是"区间 + 倍数"这件事，
 *   所以必须复用 `result.text`（`正常，延迟波动较大（58 ms–331 ms）`，数字来自最差目标）。
 * - `stable`：方向级 P50，同 `elevated`。
 * - 任何非 `normal`（含 `no_sample`）或 `rtt_p50 == null`：一律 `result.text` —— 用户要的是
 *   "哪里坏了"，不是"整体数字"，异常时保留最差那个目标的具体描述。
 *
 * v0.10（ui-spec §8.1）：**不再加方向前缀**，两栏标题已经写着方向，前缀纯占宽。
 *
 * 顺序固定：先判 `lossState === "normal" && total?.rtt_p50 != null`，再按 `latencyState` 分档。
 */
function directionText(result: JudgeResult, total: TargetStat | null): string {
  if (result.lossState === "normal" && total?.rtt_p50 != null) {
    if (result.latencyState === "elevated") {
      return `可通，延迟偏高（${formatMs(total.rtt_p50)}）`;
    }
    if (result.latencyState === "fluctuating") {
      // 区间来自最差目标的 P50–P95，不能用方向级 P50 重拼。
      return result.text;
    }
    return `正常（${formatMs(total.rtt_p50)}）`;
  }
  return result.text;
}

/** 方向整体的健康条：一分钟里只要有一个目标掉到 97% 以下，这一格就红。 */function combinedHealth(meta: DirectionMeta, data: MonitorData) {
  const hosts = meta.sections
    .filter((section) => section.role === "quality")
    .flatMap((section) => section.targets.map((target) => target.host));
  const bars = hosts.map((host) => data.health.get(host)).filter(Boolean);
  if (bars.length === 0) return new Array(1440).fill("none") as ("ok" | "bad" | "none")[];
  const cells: ("ok" | "bad" | "none")[] = [];
  for (let index = 0; index < 1440; index += 1) {
    let cell: "ok" | "bad" | "none" = "none";
    for (const bar of bars) {
      const value = bar![index];
      if (value === "bad") {
        cell = "bad";
        break;
      }
      if (value === "ok") cell = "ok";
    }
    cells.push(cell);
  }
  return cells;
}
