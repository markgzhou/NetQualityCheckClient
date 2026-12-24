/**
 * `judge.ts` 的自测（零依赖，直接跑）：
 *
 *   npm run judge:selftest
 *
 * 用的是 Node 22 的 `--experimental-strip-types`，不需要 vitest / jest。
 * 每个用例都对应 `ui-spec.md` §5.8 的一条判据；改了阈值或顺序，这里必须先红。
 */

import {
  JUDGE_THRESHOLDS,
  OFFLINE_THRESHOLDS,
  judgeDirection,
  judgeOffline,
  judgeTarget,
  isTargetStale,
  type FreshnessInput,
  type JudgeInput,
} from "./judge.ts";

let passed = 0;
const failures: string[] = [];

function expectEqual(actual: unknown, expected: unknown, label: string): void {
  if (Object.is(actual, expected)) {
    passed += 1;
    return;
  }
  failures.push(`${label}：期望 ${String(expected)}，实际 ${String(actual)}`);
}

function expectTrue(condition: boolean, label: string): void {
  if (condition) {
    passed += 1;
    return;
  }
  failures.push(label);
}

function base(overrides: Partial<JudgeInput> = {}): JudgeInput {
  return {
    sent: 600,
    recv: 600,
    rttP50: 20,
    rttP95: 24,
    baselineP95: 30,
    timeoutRuns: { count: 0, maxLen: 0 },
    direction: "cn",
    ...overrides,
  };
}

// 1) 无样本
const noSample = judgeTarget(base({ sent: 0, recv: 0 }));
expectEqual(noSample.lossState, "no_sample", "sent=0 → no_sample");
expectEqual(noSample.latencyState, null, "no_sample 不带延迟修饰");
expectEqual(noSample.lossRate, null, "no_sample 的丢包率为 null");
expectEqual(noSample.text, "正在积累数据", "no_sample 文案");

// 2) 全收：success_rate 必须正好 1.0，不是 0.9999
const allOk = judgeTarget(base());
expectEqual(allOk.lossState, "normal", "全收 → normal");
expectEqual(allOk.lossRate, 0, "全收丢包率正好 0");
expectTrue(allOk.text.startsWith("正常（"), `normal 文案带 p50：${allOk.text}`);

// 3) 3% 边界：n=100 丢 3 判轻度，丢 2 判正常
const threeLost = judgeTarget(base({ sent: 100, recv: 97 }));
expectEqual(threeLost.lossState, "mild_loss", "n=100 丢 3 → mild_loss");
const twoLost = judgeTarget(base({ sent: 100, recv: 98 }));
expectEqual(twoLost.lossState, "normal", "n=100 丢 2 → normal");

// 4) 10% 边界：[10%, 90%) 是严重
const tenPct = judgeTarget(base({ sent: 100, recv: 90 }));
expectEqual(tenPct.lossState, "severe_loss", "丢 10% → severe_loss");
const ninePct = judgeTarget(base({ sent: 100, recv: 91 }));
expectEqual(ninePct.lossState, "mild_loss", "丢 9% → mild_loss");

// 5) 90% 边界：[90%, 100%] 是不可达
const ninety = judgeTarget(base({ sent: 100, recv: 10 }));
expectEqual(ninety.lossState, "unreachable", "丢 90% → unreachable");

// 6) 小样本不得出百分比结论：n=30 丢 2（6.7%）且无 3 连非 ok
const smallSample = judgeTarget(
  base({ sent: 30, recv: 28, timeoutRuns: { count: 2, maxLen: 1 } }),
);
expectEqual(smallSample.lossState, "normal", "n=30 丢 2 → 不得判 mild_loss");

// 7) 间歇性断连优先于严重丢包
const intermittent = judgeTarget(
  base({ sent: 600, recv: 400, timeoutRuns: { count: 2, maxLen: 3 } }),
);
expectEqual(intermittent.lossState, "intermittent", "2 段 × 3 包 → intermittent 优先");
expectTrue(
  intermittent.text.includes("2 次") && intermittent.text.includes("3 秒"),
  `intermittent 文案带次数和时长：${intermittent.text}`,
);

// 8) 基线缺失 → 用方向兜底值（中国 300 / 国际 800）
// 判据取 P50（v0.20）：P50 = 40 没越过 300 的兜底线，但 P95 = 350 是它的 8.75 倍，由 fluctuating 接住
const coldStart = judgeTarget(base({ sent: 40, baselineP95: null, rttP95: 350, rttP50: 40 }));
expectEqual(coldStart.latencyThresholdMs, JUDGE_THRESHOLDS.latencyFallbackCnMs, "冷启动用中国兜底 300");
expectEqual(
  coldStart.latencyState,
  "fluctuating",
  "P50=40 未越 300 的兜底线，350/40=8.75 ≥ 2.5 → fluctuating",
);
// 同样的 350 ms 放到国际方向：兜底 800，既没超高阈值，P95/P50 也接近 1.2 → 稳定
const intlCold = judgeTarget(
  base({ sent: 40, baselineP95: null, rttP95: 350, rttP50: 300, direction: "intl" }),
);
expectEqual(intlCold.latencyState, "stable", "国际兜底 800，350 不算偏高");

// 9) 基线 × 1.3 → 偏高（阈值 = 210 × 1.3 = 273；P50 = 300 越线，P95/P50 = 1.73 不抢）
const elevated = judgeTarget(base({ rttP95: 520, rttP50: 300, baselineP95: 210, sent: 600 }));
expectEqual(elevated.latencyState, "elevated", "P50=300 > 210×1.3=273 → elevated");
expectTrue(
  elevated.text.includes("基线") && elevated.text.includes("300 ms"),
  `elevated 文案显示 P50 + 基线证据：${elevated.text}`,
);

// 10) P95/P50 ≥ 2.5 → 波动（冷启动、阈值 300，所以不会被 elevated 抢走）
const fluctuating = judgeTarget(
  base({ rttP95: 60, rttP50: 20, baselineP95: null, sent: 600 }),
);
expectEqual(fluctuating.latencyState, "fluctuating", "P95/P50=3 → fluctuating");

// 10b) 低延迟豁免（R11）：16/5 = 3.2 倍超过 2.5，但 P95 = 16 ≤ 50 ms，绝对值只差 11 ms
const lowLatencyJitter = judgeTarget(
  base({ rttP95: 16, rttP50: 5, baselineP95: null, sent: 600 }),
);
expectEqual(
  lowLatencyJitter.latencyState,
  "stable",
  "低延迟豁免：P95=16 ≤ 50 ms，3.2 倍也不算波动 → stable",
);

// 10c) 豁免边界（R11）：P95 正好 50 ms 仍算稳定，只有 > 50 才允许判波动（防有人把 > 改成 >=）
const jitterBoundary = judgeTarget(base({ rttP95: 50, rttP50: 5, baselineP95: null, sent: 600 }));
expectEqual(
  jitterBoundary.latencyState,
  "stable",
  "低延迟豁免边界：P95=50 等于门槛，10 倍也不算波动 → stable（条件必须是 > 50）",
);

// 10d) 下限生效（v0.20）：基线 10 × 1.3 = 13，被下限 60 顶起来，阈值 = max(13, 60) = 60
// P50 = 40 不大于 60 → 稳定；P95 = 59 让 P95/P50 = 1.475 < 2.5，不被 fluctuating 抢走
const floorHolds = judgeTarget(base({ baselineP95: 10, sent: 600, rttP95: 59, rttP50: 40 }));
expectEqual(floorHolds.latencyThresholdMs, 60, "下限生效：阈值 = max(13, 60) = 60");
expectEqual(
  floorHolds.latencyState,
  "stable",
  "下限 60 ms：P50=40 未越线 → stable（用户口径：只有高于 60 ms 才算偏高）",
);

// 10e) P95 越线但 P50 没越线 → stable（v0.20 的钉子：P95 不再单独触发 elevated）
const floorCrossed = judgeTarget(base({ baselineP95: 10, sent: 600, rttP95: 61, rttP50: 40 }));
expectEqual(
  floorCrossed.latencyState,
  "stable",
  "下限 60 ms：P95=61 越线但 P50=40 未越线，61/40=1.525 < 2.5 → stable",
);

// 10f) 常量钉子：改下限必须同步本节用例与 ui-spec §8.1（59 → 稳定、61 → 偏高）
expectEqual(JUDGE_THRESHOLDS.latencyFloorMs, 60, "延迟下限 60 ms（用户口径，v0.20）");

// 10g) v0.20 边界（P50 = 59 未越线）：阈值 60，P50 59 不越线；P95/P50 = 70/59 = 1.19 < 2.5，不被 fluctuating 抢走
const p50UnderFloor = judgeTarget(base({ baselineP95: 10, sent: 600, rttP50: 59, rttP95: 70 }));
expectEqual(
  p50UnderFloor.latencyState,
  "stable",
  "P50=59 未越 60：stable（58 ms ／ 延迟偏高 这类矛盾句的防回归钉子）",
);

// 10h) v0.20 边界（P50 = 61 刚好越线）：elevated，且文案数字必须是判据用的 P50，不是 P95
const p50OverFloor = judgeTarget(base({ baselineP95: 10, sent: 600, rttP50: 61, rttP95: 70 }));
expectEqual(p50OverFloor.latencyState, "elevated", "P50=61 > 60 → elevated");
expectTrue(
  p50OverFloor.text.includes("61 ms"),
  `elevated 文案数字取 P50（须出现 61 ms，不得是 70 ms）：${p50OverFloor.text}`,
);

// 10i) v0.20 边界（P50 = 58 未越线、P95 = 331 尖峰）：不是 elevated，应由 fluctuating 接住并给出区间
const p50TailSpike = judgeTarget(base({ baselineP95: 10, sent: 600, rttP50: 58, rttP95: 331 }));
expectEqual(
  p50TailSpike.latencyState,
  "fluctuating",
  "P50=58 未越 60，但 331/58 = 5.7 ≥ 2.5 且 P95 > 50 → fluctuating（不得判 elevated）",
);
expectTrue(
  p50TailSpike.text.includes("58 ms–331 ms"),
  `fluctuating 文案带区间：${p50TailSpike.text}`,
);

// 11) 不叠加：异常态不带延迟修饰
expectEqual(tenPct.latencyState, null, "severe_loss 不带延迟修饰");
expectEqual(ninety.latencyState, null, "unreachable 不带延迟修饰");
expectEqual(intermittent.latencyState, null, "intermittent 不带延迟修饰");

// 12) 方向级：取最坏，且**不带方向前缀**（v0.10 防回归的钉子，别删）
const direction = judgeDirection([allOk, tenPct, noSample]);
expectEqual(direction.lossState, "severe_loss", "方向级取最坏");
expectTrue(
  !direction.text.startsWith("该方向"),
  `方向句不得带方向前缀：${direction.text}`,
);
expectEqual(direction.text, tenPct.text, "方向句直接复用最差目标那句");
const emptyDirection = judgeDirection([]);
expectEqual(emptyDirection.lossState, "no_sample", "空方向 → no_sample");
expectEqual(emptyDirection.text, "正在积累数据", "空方向文案不带前缀");
const pendingDirection = judgeDirection([noSample, noSample]);
expectEqual(pendingDirection.lossState, "no_sample", "全无样本的方向 → no_sample");
expectEqual(pendingDirection.text, "正在积累数据", "全无样本的方向文案不带前缀");

// 14) 网络中断（v0.22，§5.8.9）
const fail = (n: number): FreshnessInput => ({ consecutive_fail: n, silent_ms: null });
const silent = (ms: number | null): FreshnessInput => ({ consecutive_fail: 0, silent_ms: ms });

expectEqual(OFFLINE_THRESHOLDS.minFails, 3, "连续失败门槛 = 3 包");
expectEqual(OFFLINE_THRESHOLDS.minTargets, 3, "方向级门槛 = 3 个目标");
expectEqual(OFFLINE_THRESHOLDS.silentMs, 6000, "静默门槛 = 6000 ms（不是 1.5 s）");

expectTrue(!isTargetStale(fail(2)), "连续失败 2 包不算数据中断");
expectTrue(isTargetStale(fail(3)), "连续失败 3 包算数据中断");
expectTrue(!isTargetStale(silent(6000)), "静默正好 6000 ms 不算（严格大于）");
expectTrue(isTargetStale(silent(6001)), "静默 6001 ms 算数据中断");
expectTrue(!isTargetStale(silent(null)), "从未出包（null）不按静默判中断，交给 no_sample");

// 2 个数据中断（连续失败 3 包 / 5 包）＋ 1 个静默正好 6000 ms（严格大于才算中断）→ 不判网络中断
const twoStale = judgeOffline([fail(3), fail(5), silent(6000)]);
expectEqual(twoStale.offline, false, "2 个目标数据中断不判网络中断");
expectEqual(twoStale.staleCount, 2, "staleCount 只数数据中断的目标");

const threeStale = judgeOffline([fail(3), fail(5), silent(9000), fail(0)]);
expectEqual(threeStale.offline, true, "3 个目标数据中断 → 网络中断");
expectEqual(threeStale.staleCount, 3, "staleCount = 3");
expectEqual(threeStale.text, "网络中断（3 个目标连续失败）", "网络中断文案");
expectTrue(!threeStale.text.includes("该方向"), `网络中断文案不得带方向前缀：${threeStale.text}`);

const healthy = judgeOffline([fail(0), silent(400), silent(null)]);
expectEqual(healthy.offline, false, "全部新鲜 → 不判中断");
expectEqual(healthy.text, "", "未中断时 text 为空串");

// 13) 次数：断言实际跑了多少个检查
if (passed + failures.length < 20) {
  failures.push(`自测覆盖不足：只跑了 ${passed + failures.length} 个检查`);
}

if (failures.length > 0) {
  console.error(`FAIL ${failures.length}`);
  for (const failure of failures) {
    console.error(`  - ${failure}`);
  }
  process.exitCode = 1;
} else {
  console.log(`PASS ${passed}`);
}
