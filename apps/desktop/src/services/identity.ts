/**
 * 身份判定的前端侧口径（`docs/tech-spec.md` v0.7 / `ui-spec.md` §6.2）。
 *
 * 分工：**判定本身在 Rust**（`identity` 字段由后端给出，前端不重算结论）；
 * 这里只放两样东西 —— 与 Rust 对齐的阈值常量，以及一个纯函数，用来把判定证据
 * 翻译成用户能核对的说法（主界面气泡 tooltip、设置页「查看日志」对号入座）。
 *
 * 规则（已定稿）：大陆组 7 个目标里，「单包超时」或「单包 RTT ≥ 140 ms」的目标 ≥ 2 个，
 * 判为境外网络（`identity = "global"`）；原「受限组 4/4 全通」退为兜底。
 *
 * 边界约定：
 * - 阈值只有这里一份，界面文案一律拼常量，不写字面量；
 * - `recv === 0` = 单包超时 / 不可达，先计 1，不再看 RTT（契约里 RTT 也是 `null`）；
 * - `recv > 0 && rtt_ms === null` = 回了包但没拿到耗时，属于数据缺失，**不计**异常；
 * - 旧库记录（v3 之前）`hosts` 是空数组，此时返回 0。
 */

import type { HostProbe, IdentityEvidence } from "./contract";

/** 大陆组「慢」的门槛（ms），与 Rust `MAINLAND_SLOW_RTT_MS` 必须一致。 */
export const MAINLAND_SLOW_RTT_MS = 140;
/** 大陆组异常目标数达到它即判境外，与 Rust `MAINLAND_BAD_MIN` 必须一致。 */
export const MAINLAND_BAD_MIN = 2;

/** 单个目标是否算「大陆组异常」：超时，或回了包但 RTT ≥ 门槛。 */
function isAnomalous(probe: HostProbe): boolean {
  if (probe.recv === 0) return true; // 超时 / 不可达：计 1，不再看 RTT
  return probe.rtt_ms !== null && probe.rtt_ms >= MAINLAND_SLOW_RTT_MS;
}

/**
 * 数一遍大陆组里「超时」或「≥140 ms」的目标数（离线，纯函数，不读 store）。
 *
 * 只数 `group === "mainland"` 的目标；顺序无关，结果与后端判定阈值同口径。
 * `hosts` 为空（旧库记录）时返回 0，界面据此退化为「没有逐目标明细」。
 */
export function countMainlandAnomalies(evidence: IdentityEvidence): number {
  const probes = evidence.hosts ?? [];
  let count = 0;
  for (const probe of probes) {
    if (probe.group !== "mainland") continue;
    if (isAnomalous(probe)) count += 1;
  }
  return count;
}
