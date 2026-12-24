/**
 * 异常判定内核（`apps/desktop/docs/ui-spec.md` **§5.8** 的唯一实现）。
 *
 * 分工（tech-spec §3.2.2「三之二」）：**Rust 只出数字**（`sent/recv/success_rate`、
 * `rtt_p50/rtt_p95`、`baseline_p95_ms`、`timeout_runs`），**结论与文案在前端**。
 * 理由：下面这些阈值全是待实测校准的初值，改这里不用重编 Rust；判定本身就是文案的一部分。
 *
 * 边界约定：
 * - 判定窗口**恒为最近 10 分钟**（§5.8.1），与用户当前看的 1m/10m/30m/24h 无关；
 * - `sent === 0` → `no_sample`：既不判正常也不判不可达（§5.8.2）；
 * - 丢包四档 + 样本门槛 n ≥ 100，不足时退化为"连续 ≥3 包非 ok"（由 `timeout_runs` 承载）；
 * - 状态名**只描述现象**，不写成因（不写"被拦截/被阻断"）。
 */

/** 判定窗口（固定 10 分钟，与展示窗口解耦）。 */
export const JUDGE_WINDOW = "10m" as const;

/** 全部阈值（待实测校准；一处改全局生效）。 */
export const JUDGE_THRESHOLDS = {
  /** 轻度丢包线：≥3% */
  lossMild: 0.03,
  /** 严重丢包线：≥10% */
  lossSevere: 0.1,
  /** 不可达线：≥90% */
  lossUnreachable: 0.9,
  /** 百分比判据的最小样本数 */
  minSample: 100,
  /** 连续非 ok 成段的最短长度（包） */
  minRunLen: 3,
  /** 判为间歇性断连所需的最少段数 */
  minRunCount: 2,
  /** 基线参与判定的最小样本数，低于它只用兜底值 */
  coldStartSamples: 60,
  /** 基线放大系数 */
  latencyK: 1.3,
  /** 延迟阈值下限（ms）：用户口径"只有高于 60 ms 才算偏高"，低于它一律不判 elevated（v0.20） */
  latencyFloorMs: 60,
  /** 中国方向兜底阈值（ms） */
  latencyFallbackCnMs: 300,
  /** 国际方向兜底阈值（ms） */
  latencyFallbackIntlMs: 800,
  /** P95 / P50 超过该倍数视为波动 */
  fluctuationRatio: 2.5,
  /** 抖动判定的绝对下限（ms）：P95 不超过它时，倍数再大也不算波动 */
  jitterMinP95Ms: 50,
} as const;

/** 网络中断判据（v0.22，ui-spec §5.8.9；用户口径：3 个目标各连续 3 包超时/丢包即视为中断）。 */
export const OFFLINE_THRESHOLDS = {
  /** 目标级：连续失败包数门槛（达到即算"数据中断"） */
  minFails: 3,
  /** 目标级：静默门槛（ms）。必须 > 最坏 tick 间隔（一包 4 s 超时 + 500 ms 间隔 ≈ 4.5 s） */
  silentMs: 6000,
  /** 方向级：至少这么多个目标同时"数据中断"才判网络中断 */
  minTargets: 3,
} as const;

/** 六个丢包状态（§5.8.6）。 */
export type LossState =
  | "normal"
  | "mild_loss"
  | "severe_loss"
  | "unreachable"
  | "intermittent"
  | "no_sample";

/** 三个延迟修饰（与丢包正交；`no_sample` 与三种丢包异常时为 `null`）。 */
export type LatencyState = "stable" | "fluctuating" | "elevated" | null;

/** 方向（只用于选兜底阈值，Rust 不认识这个概念）。 */
export type JudgeDirection = "cn" | "intl";

/** 判定输入：一条 `TargetStat` 的必要字段投影。 */
export interface JudgeInput {
  sent: number;
  recv: number;
  rttP50: number | null;
  rttP95: number | null;
  baselineP95: number | null;
  timeoutRuns: { count: number; maxLen: number } | null;
  direction: JudgeDirection;
}

/** 判定输出。 */
export interface JudgeResult {
  lossState: LossState;
  latencyState: LatencyState;
  /** 丢包率（0–1）；`no_sample` 时为 `null`（未定义） */
  lossRate: number | null;
  /** 本次判定采用的延迟阈值（ms）；`no_sample` 时为 `null` */
  latencyThresholdMs: number | null;
  /** 中文结论句（单目标与方向级**同一套文案**：方向级直接复用最差目标那句，不加方向前缀，ui-spec §8.1） */
  text: string;
  /** 是否属于"异常"（丢包三档 + 不可达 + 断连） */
  isAbnormal: boolean;
}

/** 延迟阈值 = min(兜底值, max(基线 × k, 下限))；冷启动只用兜底值（§5.8.3）。 */
export function latencyThreshold(input: {
  direction: JudgeDirection;
  baselineP95: number | null;
  sent: number;
}): number {
  const { latencyFallbackCnMs, latencyFallbackIntlMs, latencyK, latencyFloorMs, coldStartSamples } =
    JUDGE_THRESHOLDS;
  const fallback = input.direction === "cn" ? latencyFallbackCnMs : latencyFallbackIntlMs;
  if (input.baselineP95 === null || input.sent < coldStartSamples) {
    return fallback;
  }
  return Math.min(fallback, Math.max(input.baselineP95 * latencyK, latencyFloorMs));
}

function pct(value: number): string {
  return `${(value * 100).toFixed(1)}%`;
}

function ms(value: number): string {
  return `${Math.round(value)} ms`;
}

/** 单目标判定：严格照 §5.8.5 的顺序，第一条命中即返回。 */
export function judgeTarget(input: JudgeInput): JudgeResult {
  const {
    lossMild,
    lossSevere,
    lossUnreachable,
    minSample,
    minRunLen,
    minRunCount,
    fluctuationRatio,
    jitterMinP95Ms,
  } = JUDGE_THRESHOLDS;

  // 1) 无样本：丢包率未定义，既不判正常也不判不可达。
  if (input.sent === 0) {
    return {
      lossState: "no_sample",
      latencyState: null,
      lossRate: null,
      latencyThresholdMs: null,
      text: "正在积累数据",
      isAbnormal: false,
    };
  }

  // 用整数差值算，别用 `1 - recv/sent`：100 里丢 10 包会浮点成 0.0999…，正好掉出 10% 档。
  const lossRate = clamp01((input.sent - input.recv) / input.sent);
  const threshold = latencyThreshold(input);
  const latencyState = (): LatencyState => {
    const { rttP50, rttP95 } = input;
    // elevated 判 **P50**（v0.20）：P50 就是目标行与环形里显示的那个数，判据与界面数字同源。
    // 判 P95 就会写出"58 ms ／ 延迟偏高"这种自相矛盾的句子——真机上 7 个大陆目标平均 57–73 ms
    // 却全被标"延迟偏高"，而用户口径是"只有高于 60 ms 才算偏高"（§5.8.3「判据取 P50」/ §8.1）。
    // P95 只服务下面那一档 fluctuating，两档分工不许互换。严格大于，= 阈值仍算稳定。
    if (rttP50 !== null && rttP50 > threshold) return "elevated";
    // 低延迟豁免（R11）：P95 不超过 jitterMinP95Ms 时，倍数再大也不算波动——5→16 ms 是 3.2 倍，
    // 但绝对值只差 11 ms，用户无感知。门槛刻意用 **P95** 而不是 P50：P50=8 / P95=220 的目标
    // 是真的会卡（点一下要等），必须继续报"波动"；只有"最慢也不超过 50 ms"才豁免。
    // 别把这里改成 `rttP50 > jitterMinP95Ms`，那会让慢尾目标漏报。判据是严格大于，= 50 仍算稳定。
    if (
      rttP95 !== null &&
      rttP50 !== null &&
      rttP50 > 0 &&
      rttP95 > jitterMinP95Ms && // 绝对幅度够大才谈得上"波动"
      rttP95 / rttP50 >= fluctuationRatio
    ) {
      return "fluctuating";
    }
    return "stable";
  };

  const abnormal = (
    lossState: LossState,
    text: string,
  ): JudgeResult => ({
    lossState,
    latencyState: null, // 不叠加规则：异常状态不带延迟修饰
    lossRate,
    latencyThresholdMs: threshold,
    text,
    isAbnormal: true,
  });

  // 2) 不可达
  if (lossRate >= lossUnreachable) {
    return abnormal("unreachable", "不可达（目标均无响应）");
  }

  // 3) 间歇性断连（排在 severe 之前：同样 30% 丢包，"通 5 秒断 5 秒"体验更糟）
  const runs = input.timeoutRuns;
  if (runs && runs.count >= minRunCount && runs.maxLen >= minRunLen) {
    return abnormal(
      "intermittent",
      `间歇性断连（${runs.count} 次，最长 ${runs.maxLen} 秒）`,
    );
  }

  // 4) 严重丢包
  if (lossRate >= lossSevere) {
    return abnormal("severe_loss", `严重丢包（${pct(lossRate)}），基本不可用`);
  }

  // 5) 轻度丢包（需满足样本门槛）
  if (lossRate >= lossMild && input.sent >= minSample) {
    return abnormal("mild_loss", `轻度丢包（${pct(lossRate)}），可能有卡顿`);
  }

  // 6) 正常 + 延迟修饰
  const modifier = latencyState();
  const p50Text = input.rttP50 === null ? "—" : ms(input.rttP50);
  if (modifier === "elevated") {
    // 数字与判据同源：判的是 P50，写的也是 P50；基线仍报 baselineP95（§5.8.3：延迟修饰必须给基线证据）。
    const evidence =
      input.baselineP95 === null
        ? p50Text
        : `${p50Text}，基线 ${ms(input.baselineP95)}`;
    return {
      lossState: "normal",
      latencyState: "elevated",
      lossRate,
      latencyThresholdMs: threshold,
      text: `可通，延迟偏高（${evidence}）`,
      isAbnormal: false,
    };
  }
  if (modifier === "fluctuating") {
    const range =
      input.rttP95 === null ? p50Text : `${p50Text}–${ms(input.rttP95)}`;
    return {
      lossState: "normal",
      latencyState: "fluctuating",
      lossRate,
      latencyThresholdMs: threshold,
      text: `正常，延迟波动较大（${range}）`,
      isAbnormal: false,
    };
  }
  return {
    lossState: "normal",
    latencyState: "stable",
    lossRate,
    latencyThresholdMs: threshold,
    text: `正常（${p50Text}）`,
    isAbnormal: false,
  };
}

/**
 * 方向级判定：一栏里多个目标的合并结论（取最坏，逐级收敛）。
 *
 * **不加方向前缀**（v0.10，ui-spec §8.1）：两栏标题已经写着"中国大陆方向 / 国际方向"，
 * 句子再挂前缀既占宽又啰嗦。凡是前缀都算 bug，`judge.selftest.ts` 有钉子盯着。
 */
export function judgeDirection(list: JudgeResult[]): JudgeResult {
  if (list.length === 0) {
    return {
      lossState: "no_sample",
      latencyState: null,
      lossRate: null,
      latencyThresholdMs: null,
      text: "正在积累数据",
      isAbnormal: false,
    };
  }
  const all = list.every((item) => item.lossState === "no_sample");
  if (all) {
    return {
      ...list[0],
      text: "正在积累数据",
      isAbnormal: false,
    };
  }
  const measured = list.filter((item) => item.lossState !== "no_sample");
  const pick = (state: LossState) => measured.find((item) => item.lossState === state);
  const worst =
    pick("unreachable") ??
    pick("severe_loss") ??
    pick("intermittent") ??
    pick("mild_loss") ??
    measured[0];
  return worst;
}

/** 数据新鲜度投影（Rust `TargetStat` 的两个 v0.22 字段）。 */
export interface FreshnessInput {
  consecutive_fail: number;
  silent_ms: number | null;
}

/** 目标级：是否"数据中断"（连续失败 ≥3 包，或已静默 >6 秒）。 */
export function isTargetStale(input: FreshnessInput): boolean {
  const { minFails, silentMs } = OFFLINE_THRESHOLDS;
  if (input.consecutive_fail >= minFails) return true;
  return input.silent_ms !== null && input.silent_ms > silentMs;
}

/** 方向级结果。 */
export interface OfflineResult {
  /** 是否判网络中断 */
  offline: boolean;
  /** 该方向内"数据中断"的目标数 */
  staleCount: number;
  /** 结论句；`offline === false` 时为空串 */
  text: string;
}

/** 方向级：一个方向里 ≥3 个目标数据中断 → 网络中断（§5.8.9，优先于丢包各档）。 */
export function judgeOffline(list: FreshnessInput[]): OfflineResult {
  const staleCount = list.filter(isTargetStale).length;
  const offline = staleCount >= OFFLINE_THRESHOLDS.minTargets;
  return {
    offline,
    staleCount,
    text: offline ? `网络中断（${staleCount} 个目标连续失败）` : "",
  };
}

function clamp01(value: number): number {
  if (!Number.isFinite(value)) return 0;
  return Math.min(1, Math.max(0, value));
}
