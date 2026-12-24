import { invoke } from "@tauri-apps/api/core";
import type { Paged, RunSummary, TickEvent } from "./contract";

/** 历史列表分页查询；`page` 从 1 起，`page_size` 默认 20、上限 100。 */
export async function queryRuns(page: number, pageSize: number): Promise<Paged<RunSummary>> {
  return invoke<Paged<RunSummary>>("query_runs", { page, pageSize });
}

/** 单次 run 的逐包回放，按 `timestamp ASC`。 */
export async function queryRunTicks(runId: string, target: string): Promise<TickEvent[]> {
  return invoke<TickEvent[]>("query_run_ticks", { runId, target });
}

export interface CleanupResult {
  deleted_runs: number;
}

/** 按保留天数 / 最大条数清理历史记录。 */
export async function cleanupHistory(
  retentionDays: number,
  maxRuns: number,
): Promise<CleanupResult> {
  return invoke<CleanupResult>("cleanup_history", { retentionDays, maxRuns });
}
