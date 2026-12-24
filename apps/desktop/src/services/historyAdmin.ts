import { invoke } from "@tauri-apps/api/core";

/**
 * 「本地数据」清空（ui-spec §3.6 / 命令表见 §3.2.2）。
 *
 * 一次调用删掉本机已采集的全部历史：分钟记录、探测记录、逐包记录与身份变更记录；后端会在同一个
 * 命令里**同步重置内存聚合**，所以清完不需要前端去刷监测页——切回「监测」tab 时 `MonitorPage`
 * 重新挂载、重新查询，数字自然归零。
 *
 * **保留当前网络身份判定**：它是一次性判定结果，不属于"采集到的统计"，清完不触发重新判定。
 * 也不打断正在跑的采集。
 */

/** `clear_all_history` 的返回值：各表实际删掉的行数（`targets` 供排障展示，主界面只报前三项）。 */
export interface ClearAllResult {
  minute_records: number;
  runs: number;
  ticks: number;
  targets: number;
  identity_changes: number;
}

/**
 * 清除全部历史统计信息（无入参）。
 *
 * 破坏性且不可恢复，**只能**在用户于设置页完成二次确认后调用一次；失败时 `invoke` 直接 reject，
 * 错误原样抛给调用方按红字展示，不在这里吞掉或降级成"成功"。
 */
export async function clearAllHistory(): Promise<ClearAllResult> {
  return invoke<ClearAllResult>("clear_all_history");
}
