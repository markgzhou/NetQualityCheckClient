import { useCallback, useEffect, useState } from "react";
import { PING_TARGET_GROUPS, findTarget, targetsOf } from "../data/pingTargets";
import type { HostGroup, HostProbe, IdentityVerdict } from "../services/contract";
import { getIdentity, recheckIdentity } from "../services/monitor";
import { clearAllHistory, type ClearAllResult } from "../services/historyAdmin";
import { JUDGE_THRESHOLDS, JUDGE_WINDOW, OFFLINE_THRESHOLDS } from "../services/judge";
import { MAINLAND_BAD_MIN, MAINLAND_SLOW_RTT_MS } from "../services/identity";
import { Card } from "../components/ui/Card";
import { Button } from "../components/ui/Button";

/** 「本地数据」确认区的状态：`done` 与 `error` 复用同一块"确认区位置"显示结果行 / 错误行。 */
type ClearPhase = "idle" | "confirming" | "loading" | "done" | "error";

/** 结果行停留时长（ui-spec §3.6：5 秒后自动收起）。 */
const CLEAR_RESULT_HOLD_MS = 5000;

/* ------------------------------------------------------------------ *
 * 「网络判断规则」卡的文案（ui-spec §3.7，v0.20 新增）
 *
 * 规则全页只在这里出现一次，阈值**一律从常量拼**：`services/judge.ts` 的
 * `JUDGE_THRESHOLDS` / `JUDGE_WINDOW` 与 `services/identity.ts` 的
 * `MAINLAND_BAD_MIN` / `MAINLAND_SLOW_RTT_MS`。改常量页面自动跟，
 * JSX 里不出现 60 / 50 / 2.5 / 140 这类字面量。
 * ------------------------------------------------------------------ */

const {
  lossMild,
  lossSevere,
  lossUnreachable,
  minSample,
  minRunLen,
  minRunCount,
  coldStartSamples,
  latencyK,
  latencyFloorMs,
  latencyFallbackCnMs,
  latencyFallbackIntlMs,
  fluctuationRatio,
  jitterMinP95Ms,
} = JUDGE_THRESHOLDS;

/** 判定窗口的分钟数（`JUDGE_WINDOW` 形如 `10m`），文案里的"10 分钟"从它来。 */
const JUDGE_WINDOW_MINUTES = Number.parseInt(JUDGE_WINDOW, 10);

/** 比例 → 百分比文案（`0.03` → `3%`），丢掉无意义的小数位。 */
function percentText(ratio: number): string {
  return `${Number.parseFloat((ratio * 100).toFixed(1))}%`;
}

/** 身份判定涉及的两组目标数：从目标清单派生（大陆 7 / 受限 4），不在文案里写死。 */
const MAINLAND_TOTAL = targetsOf("mainland").length;
const BLOCKED_TOTAL = targetsOf("blocked").length;

/** §3.7 那张表：现象 / 判据，一行一句，不写"为什么这么定"的理由。 */
const JUDGE_RULES: { phenomenon: string; rule: string }[] = [
  {
    phenomenon: "丢包",
    rule:
      `丢包 < ${percentText(lossMild)} 正常；${percentText(lossMild)}–${percentText(lossSevere)} 轻度丢包` +
      `（需 ≥${minSample} 个样本）；${percentText(lossSevere)}–${percentText(lossUnreachable)} 严重丢包；` +
      `≥${percentText(lossUnreachable)} 不可达`,
  },
  {
    phenomenon: "间歇性断连",
    rule: `${JUDGE_WINDOW_MINUTES} 分钟内出现 ≥${minRunCount} 段「连续 ≥${minRunLen} 包不通」`,
  },
  {
    phenomenon: "延迟偏高",
    rule:
      `中位延迟（P50）高于延迟阈值：阈值 = min(方向兜底, max(24 小时基线 P95 × ${latencyK}, ${latencyFloorMs} ms))，` +
      `方向兜底为中国大陆 ${latencyFallbackCnMs} ms / 国际 ${latencyFallbackIntlMs} ms；` +
      `基线取最近 24 小时分钟级 P95 的 P95，样本不足 ${coldStartSamples} 只用兜底`,
  },
  {
    phenomenon: "延迟波动",
    rule: `P95 ÷ P50 ≥ ${fluctuationRatio}，且 P95 > ${jitterMinP95Ms} ms（延迟本来就很低时不算波动）`,
  },
  { phenomenon: "正常", rule: "以上都不满足" },
  {
    phenomenon: "网络身份",
    rule:
      `大陆组 ${MAINLAND_TOTAL} 个里出现 ≥${MAINLAND_BAD_MIN} 个「超时或 ≥${MAINLAND_SLOW_RTT_MS} ms」` +
      `→ 中国境外网络；否则受限组 ${BLOCKED_TOTAL}/${BLOCKED_TOTAL} 全通 → 全球畅通，` +
      `只要有一个不通 → 中国境内畅通`,
  },
  {
    phenomenon: "网络中断",
    rule:
      `一个方向里 ≥${OFFLINE_THRESHOLDS.minTargets} 个目标各自连续 ${OFFLINE_THRESHOLDS.minFails} 个包没有响应` +
      `（或已 ${OFFLINE_THRESHOLDS.silentMs / 1000} 秒没有新数据包）→ 判网络中断，百分比显示 —`,
  },
];

/**
 * 设置（ui-spec §6.6 / §10）。
 *
 * 本轮只做**只读展示 + 身份重判 + 「查看日志」**：采集参数（间隔 / 超时 / 载荷）改成可编辑要走
 * `start_monitor` 的参数校验和会话重启，属于 UX 优化，不影响数据正确性，先不做假开关
 * （参数卡本身已按需求撤下，取值仍以 `useMonitorData` 里的 `MONITOR_CONFIG` 为唯一出处）。
 *
 * 第三张卡「网络判断规则」（ui-spec §3.7，v0.20 新增）纯只读：把丢包 / 断连 / 延迟 / 波动 / 身份
 * 的判据一次讲清，阈值全从常量拼；「查看日志」面板底部因此只留一句指路。
 *
 * 第四张卡「本地数据」（ui-spec §3.6，v0.17 新增）是唯一的写操作：清空全部已采集的历史。
 * 破坏性 + 不可恢复，所以点了主按钮**不算数**，必须在卡内原地二次确认才真的调用后端；
 * 不引入 Dialog、不弹全屏浮层（项目没有 Dialog 组件，也不该为一个确认框加依赖）。
 */
export function SettingsPage() {
  const [identity, setIdentity] = useState<IdentityVerdict | null>(null);
  /** 首屏自动读一次身份：只用来禁用「查看日志」，**不参与**「重新判定」的文案。 */
  const [loading, setLoading] = useState(false);
  /** 「重新判定」进行中：只驱动它自己的"检测中…"。 */
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const [logOpen, setLogOpen] = useState(false);
  /** 「本地数据」卡的确认状态机（ui-spec §3.6）：`idle → confirming → loading → done | error`。 */
  const [clearPhase, setClearPhase] = useState<ClearPhase>("idle");
  const [clearResult, setClearResult] = useState<ClearAllResult | null>(null);
  const [clearError, setClearError] = useState<string | null>(null);

  const load = useCallback(async () => {
    setLoading(true);
    setMessage(null);
    try {
      setIdentity(await getIdentity());
    } catch (cause) {
      setMessage(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setLoading(false);
    }
  }, []);

  // 进页面先读一次：没有它，「查看日志」会一直卡在"从未判定"。
  useEffect(() => {
    void load();
  }, [load]);

  const recheck = async () => {
    setBusy(true);
    setMessage(null);
    try {
      const verdict = await recheckIdentity();
      setIdentity(verdict);
      // 只报结论句：三组计数由日志面板统一展示，外层不重复。
      setMessage(`重判完成：${labelOf(verdict)}`);
    } catch (cause) {
      setMessage(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusy(false);
    }
  };

  /**
   * 成功后结果行只停 5 秒：定时器跟着 `clearPhase` 走，**收起或组件卸载时清掉**，
   * 免得在已卸载的组件上 setState（切到别的 tab 时设置页会卸载）。
   */
  useEffect(() => {
    if (clearPhase !== "done") return undefined;
    const timer = window.setTimeout(() => {
      setClearPhase("idle");
      setClearResult(null);
    }, CLEAR_RESULT_HOLD_MS);
    return () => window.clearTimeout(timer);
  }, [clearPhase]);

  /**
   * 确认后才真的删。loading 期间按钮禁用防连点；失败只把错误挂出来并把按钮放回可点，
   * 不重试、不降级成"部分成功"。
   */
  const confirmClear = async () => {
    setClearError(null);
    setClearPhase("loading");
    try {
      setClearResult(await clearAllHistory());
      setClearPhase("done");
      // 不 reload、也不在这里刷监测页：切回「监测」tab 时 MonitorPage 重新挂载并重新查询，
      // 后端在同一个命令里已同步清掉内存聚合（§3.6「清完后界面」由它保证）。
    } catch (cause) {
      setClearError(cause instanceof Error ? cause.message : String(cause));
      setClearPhase("error");
    }
  };

  /**
   * 「查看日志」的三种态（ui-spec §6.6「空态与边界」）：
   * - 从未判定（无结论，或证据全空）→ 按钮禁用，hover 提示「启动后会自动判定一次」；
   * - 旧记录（有结论但 `hosts` 为空 = v2 时代落的库）→ 面板只说明"只存了分组计数"，不画空表；
   * - 正常态 → 汇总行 + 逐目标表（判断在 `IdentityLog` 内部按 `hosts.length` 分）。
   */
  const evidence = identity?.evidence ?? null;
  const hosts: HostProbe[] = evidence?.hosts ?? [];
  const neverJudged =
    identity === null || (hosts.length === 0 && (evidence?.mainland_total ?? 0) === 0);

  return (
    <div className="flex flex-col gap-3">
      <Card>
        <div className="flex items-center gap-3">
          <h2 className="text-sm font-medium text-foreground">网络身份</h2>
          <span className="text-[11px] text-muted-foreground">
            启动时判定一次；判定只影响"要不要监测敏感站点"，不影响采集质量本身
          </span>
        </div>

        <div className="mt-2 flex flex-wrap items-center gap-3 text-sm">
          <span className="text-foreground">
            {identity ? labelOf(identity) : "未判定（启动后会自动判定一次，也可以点「重新判定」手动测一轮）"}
          </span>
          {identity?.decided_at ? (
            <span className="text-[11px] text-muted-foreground">
              判定于 {new Date(identity.decided_at).toLocaleString("zh-CN", { hour12: false })}
            </span>
          ) : null}
          <Button onClick={() => void recheck()} disabled={busy}>
            {busy ? "检测中…" : "重新判定"}
          </Button>
          {/* 禁用按钮本身不派发鼠标事件，title 要挂在外面这层才算 hover 提示 */}
          <span title={neverJudged ? "启动后会自动判定一次" : "最近一次判定：逐目标通 / 不通与单包耗时"}>
            <Button
              variant="outline"
              onClick={() => setLogOpen((prev) => !prev)}
              disabled={neverJudged || loading}
              aria-expanded={logOpen && !neverJudged}
            >
              查看日志 <span className="ml-1 text-[10px] text-muted-foreground">{logOpen ? "▾" : "▸"}</span>
            </Button>
          </span>
        </div>

        {/* 三组计数 + 判定规则都在面板里（IdentityLog），卡片正文不再重复 */}
        {logOpen && identity && !neverJudged ? <IdentityLog verdict={identity} /> : null}

        {message ? <p className="mt-2 text-[11px] text-warning">{message}</p> : null}
      </Card>

      <Card>
        <h2 className="text-sm font-medium text-foreground">监测目标（14 个）</h2>
        <div className="mt-2 flex flex-col gap-2">
          {PING_TARGET_GROUPS.map((group) => (
            <div key={group.region}>
              <div className="text-[11px] text-muted-foreground">
                {group.title}
                <span className="ml-2 text-muted-foreground/70">{group.description}</span>
              </div>
              <div className="mt-0.5 flex flex-wrap gap-1.5">
                {group.targets.map((target) => (
                  <span
                    key={target.host}
                    className="rounded bg-muted px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground"
                    title={`${target.label} · ${target.direction === "cn" ? "国内方向" : "国际方向"} · ${
                      target.role === "quality" ? "参与质量判定" : "仅看通不通"
                    }`}
                  >
                    {target.host}
                  </span>
                ))}
              </div>
            </div>
          ))}
        </div>
      </Card>

      {/* 第三张卡：网络判断规则（ui-spec §3.7）——纯只读、无按钮，规则全页只在这里出现一次 */}
      <Card>
        <h2 className="text-sm font-medium text-foreground">网络判断规则</h2>
        <p className="mt-1 text-[11px] text-muted-foreground">
          结论怎么来的：判定窗口固定最近 10 分钟，每 30 秒重算一次，与上面展示的时间窗无关；
          「网络中断」每秒复查一次，断网后 3–6 秒内就会显示。
        </p>

        <table className="mt-2 w-full border-collapse text-[11px]">
          <thead>
            <tr className="text-muted-foreground">
              <th className="w-20 whitespace-nowrap border-b border-border py-1 pr-3 text-left font-normal">
                现象
              </th>
              <th className="border-b border-border py-1 text-left font-normal">判据</th>
            </tr>
          </thead>
          <tbody>
            {JUDGE_RULES.map((rule) => (
              <tr key={rule.phenomenon} className="align-top">
                <td className="whitespace-nowrap border-b border-border/60 py-1 pr-3 text-foreground">
                  {rule.phenomenon}
                </td>
                <td className="border-b border-border/60 py-1 text-muted-foreground">{rule.rule}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </Card>

      {/* 第四张卡：本地数据（ui-spec §3.6）——全页唯一的写操作，点一次删光已采集的历史 */}
      <Card>
        <h2 className="text-sm font-medium text-foreground">本地数据</h2>
        <p className="mt-1 text-[11px] text-muted-foreground">
          清除后不可恢复：历史健康条、分钟记录、逐包记录与身份变更记录都会清空。
        </p>

        <div className="mt-2">
          {/* 不用 primary：这是破坏性操作，默认态也要"看得见但按不下去"的分量 */}
          <Button
            variant="outline"
            onClick={() => {
              setClearError(null);
              setClearPhase("confirming");
            }}
            disabled={clearPhase === "confirming" || clearPhase === "loading"}
            aria-expanded={clearPhase === "confirming" || clearPhase === "loading"}
          >
            清除所有历史统计信息
          </Button>
        </div>

        {clearPhase === "confirming" || clearPhase === "loading" ? (
          // 卡内原地展开，不做全屏浮层：确认区就长在按钮下面那行的位置
          <div className="mt-2 flex flex-wrap items-center gap-x-3 gap-y-2 rounded-md border border-destructive/60 bg-destructive/10 px-3 py-2">
            <p className="text-[11px] text-destructive">
              将删除本机已采集的全部历史数据，且不可恢复。是否继续？
            </p>
            <div className="ml-auto flex items-center gap-2">
              <Button
                variant="outline"
                className="border-destructive text-destructive hover:bg-destructive/10"
                onClick={() => void confirmClear()}
                disabled={clearPhase === "loading"}
              >
                {clearPhase === "loading" ? "正在清除…" : "确认清除"}
              </Button>
              <Button
                variant="ghost"
                onClick={() => setClearPhase("idle")}
                disabled={clearPhase === "loading"}
              >
                取消
              </Button>
            </div>
          </div>
        ) : null}

        {/* 结果行与错误行复用确认区的位置：清完不再留一行"是否继续？"在下面 */}
        {clearPhase === "done" && clearResult ? (
          <p className="mt-2 text-[11px] text-success">
            已清除 {clearResult.minute_records} 条分钟记录、{clearResult.runs} 条探测记录、
            {clearResult.identity_changes} 条身份变更
          </p>
        ) : null}

        {clearPhase === "error" ? (
          <p className="mt-2 text-[11px] text-destructive">
            清除失败：{clearError ?? "未知错误"}
          </p>
        ) : null}
      </Card>
    </div>
  );
}

function labelOf(verdict: IdentityVerdict): string {
  if (verdict.identity === "mainland") return "中国境内畅通";
  if (verdict.identity === "global") return "全球畅通";
  return "网络环境待定";
}

/* ------------------------------------------------------------------ *
 * 「查看日志」：判定证据的逐目标展开（ui-spec §6.6）
 *
 * 回答的是"看到中国境内畅通 / 全球畅通之后，到底哪几个通了、哪几个没通"。
 * 只读：不提供"对单个目标重测"，行上也没有点击行为 —— 微调 14 个目标里的一个
 * 不会改变判定表，能点只会让用户以为结论可以被"点"出来。
 * ------------------------------------------------------------------ */

const GROUP_LABEL: Record<HostGroup, string> = {
  mainland: "境内",
  overseas: "海外",
  blocked: "受限",
};

/** 面板：首行汇总（组计数 + 结论）+ 四列明细（组 / 目标 / 结果 / 耗时）+ 底部判定规则。 */
function IdentityLog({ verdict }: { verdict: IdentityVerdict }) {
  const hosts = verdict.evidence.hosts;

  return (
    <div className="mt-3 rounded-md border border-border bg-muted/60 px-3 py-2 font-mono text-[11px] leading-relaxed">
      {/* 三组计数只在这里出现一次（summaryLine 自带境内 / 海外 / 受限），下面不再补计数行 */}
      <p className="text-foreground">{summaryLine(verdict)}</p>
      {hosts.length === 0 ? (
        // 旧记录（v2 时代落的库只有三组计数）：说清楚，不渲染空表假装有明细。
        <p className="mt-1 text-muted-foreground">这次判定只存了分组计数，重新判定可查看逐个目标</p>
      ) : (
        <table className="mt-2 w-full border-collapse">
          <thead>
            <tr className="text-muted-foreground">
              <th className="w-20 whitespace-nowrap py-0.5 pr-2 text-left font-normal">组</th>
              <th className="py-0.5 text-left font-normal">目标</th>
              <th className="w-12 py-0.5 text-left font-normal">结果</th>
              <th className="w-20 py-0.5 text-right font-normal">耗时</th>
            </tr>
          </thead>
          <tbody>
            {/* 顺序就是后端给的数组顺序（境内 7 → 海外 3 → 受限 4），这里不排序 */}
            {groupSegments(hosts).map((segment) =>
              segment.rows.map((probe, index) => (
                <tr key={probe.host} className="align-top">
                  {index === 0 ? (
                    // 组名格只留「境内 / 海外 / 受限」：受限组的角色标注已由汇总行说过一次，逐行再标是重复。
                    <td
                      rowSpan={segment.rows.length}
                      className="whitespace-nowrap py-0.5 pr-2 text-muted-foreground"
                    >
                      {GROUP_LABEL[segment.group]}
                    </td>
                  ) : null}
                  <td className="py-0.5">
                    <span className="text-foreground">{probe.host}</span>
                    <span className="text-muted-foreground"> · {findTarget(probe.host)?.label ?? "未知目标"}</span>
                  </td>
                  <td className={`py-0.5 ${probe.recv > 0 ? "text-success" : "text-destructive"}`}>
                    {probe.recv > 0 ? "通" : "不通"}
                  </td>
                  <td className="py-0.5 text-right tabular-nums text-muted-foreground">
                    {probeMs(probe.rtt_ms)}
                  </td>
                </tr>
              )),
            )}
          </tbody>
        </table>
      )}
      <p className="mt-2 text-muted-foreground">
        {/* 规则只在「网络判断规则」卡里讲一次，这里只指路，不重复阈值数字 */}
        判定规则见上方「网络判断规则」卡。
      </p>
    </div>
  );
}

/**
 * 首行汇总 = 面板里**唯一**的组计数出处：
 * `判定轮 · 12:34:56 · 境内 7/7 · 海外 3/3（带角色标注）· 受限 0/4 → 中国境内畅通`。
 * 海外的角色标注全页只在这里出现（见 §1.1 的排版修正），逐行表里不再重复。
 */
function summaryLine(verdict: IdentityVerdict): string {
  const { evidence } = verdict;
  const at =
    verdict.decided_at === null
      ? "—"
      : new Date(verdict.decided_at).toLocaleTimeString("zh-CN", { hour12: false });
  return [
    "判定轮",
    at,
    `境内 ${evidence.mainland_recv}/${evidence.mainland_total}`,
    `海外 ${evidence.overseas_recv}/${evidence.overseas_total}（仅证据）`,
    `受限 ${evidence.blocked_recv}/${evidence.blocked_total}`,
    `→ ${labelOf(verdict)}`,
  ].join(" · ");
}

/** 单包耗时：一位小数；没回包写 `—`，**不写 0**（契约里 `rtt_ms` 就是 null）。 */
function probeMs(value: number | null): string {
  if (value === null) return "—";
  return `${value.toFixed(1)} ms`;
}

/** 把连续同组的行收成一段，组名只渲染一次（`rowSpan`）。只合并、不重排。 */
function groupSegments(hosts: HostProbe[]): { group: HostGroup; rows: HostProbe[] }[] {
  const segments: { group: HostGroup; rows: HostProbe[] }[] = [];
  for (const probe of hosts) {
    const last = segments[segments.length - 1];
    if (last && last.group === probe.group) {
      last.rows.push(probe);
    } else {
      segments.push({ group: probe.group, rows: [probe] });
    }
  }
  return segments;
}
