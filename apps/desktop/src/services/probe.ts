import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import {
  errorMessages,
  type ProbeError,
  type RunFinishedPayload,
  type RunSummary,
  type TickEvent,
} from "./contract";
import { DEFAULT_PROBE_TARGET } from "../data/pingTargets";

/**
 * `start_probe` 入参（tech-spec §3.2.1 冻结）。
 * 字段名 snake_case，与契约逐字一致；参数越界不在这里拦截，校验权在 Go 内核。
 */
export interface RunParams {
  target: string;
  count: number;
  size: number;
  timeout_ms: number;
  interval_ms: number;
}

/** 单次诊断的默认入参（ui-spec §7.1，v0.21）。表单初值与"首次进入自动开跑"共用这一份。 */
export const DEFAULT_RUN_PARAMS: RunParams = {
  target: DEFAULT_PROBE_TARGET,
  count: 50,
  size: 32,
  timeout_ms: 4000,
  interval_ms: 200,
};

export interface ProbeHandlers {
  onTick?: (tick: TickEvent) => void;
  onSummary?: (summary: RunSummary) => void;
  onError?: (error: ProbeError) => void;
  onFinished?: (finished: RunFinishedPayload) => void;
}

/** 启动一次探测，返回 Rust 生成的 `run_id`。 */
export async function startProbe(params: RunParams): Promise<string> {
  return invoke<string>("start_probe", { params });
}

/** 取消指定 run：杀进程树并标记 cancelled。 */
export async function cancelProbe(runId: string): Promise<void> {
  return invoke<void>("cancel_probe", { runId });
}

/* ------------------------------------------------------------------ *
 * 单次 run 封装：先 listen 再 invoke，修「首包竞态」。
 *
 * 后端边读 stdout 边 emit、不缓冲不重放；若先 invoke 后订阅，首包与
 * 早期 tick 会在订阅建立前丢失。这里改为：订阅先就位、事件先进缓冲，
 * invoke 返回 run_id 后按 run_id 回填，不丢不串。
 * ------------------------------------------------------------------ */

/** 四类 `probe:*` 事件的归并视图，便于按 run_id 回填。 */
type PendingEvent =
  | { kind: "tick"; payload: TickEvent }
  | { kind: "summary"; payload: RunSummary }
  | { kind: "error"; payload: ProbeError }
  | { kind: "finished"; payload: RunFinishedPayload };

/** 取事件携带的 run_id；`probe:error` 的全局错误允许为 null。 */
function eventRunId(event: PendingEvent): string | null {
  switch (event.kind) {
    case "tick":
      return event.payload.run_id;
    case "summary":
      return event.payload.run_id;
    case "error":
      return event.payload.run_id;
    case "finished":
      return event.payload.run_id;
  }
}

/** 一次 run 的控制句柄：取消、主动解除订阅、查询是否已收终态。 */
export interface ProbeRunController {
  readonly runId: string;
  /** 取消本次 run（杀进程树）；终态仍走 `onFinished`。 */
  cancel(): Promise<void>;
  /** 主动解除订阅（卸载 / 重开前清理）。 */
  dispose(): void;
  /** 是否已收到唯一终态并自动解订阅。 */
  readonly finished: boolean;
}

/**
 * 启动一次探测并订阅其事件。
 *
 * 不丢不串的保证：
 * 1. 先 `listen` 四条通道，事件统一进 `pending`；
 * 2. 再 `invoke("start_probe")`；失败则解订阅后向上抛，不留悬挂；
 * 3. `invoke` 返回 run_id 后回填：把 pending 中 `run_id` 匹配的事件按序投递；
 * 4. 回填后实时到达的事件仅在 `run_id` 匹配（error 允许 null）时投递，其余丢弃；
 * 5. 收到唯一终态 `probe:run-finished` 即 `unlisten`，不悬挂订阅。
 */
export async function runProbe(
  params: RunParams,
  handlers: ProbeHandlers,
): Promise<ProbeRunController> {
  const unlisteners: UnlistenFn[] = [];
  let settled = false;
  let currentRunId: string | null = null;
  let finished = false;
  const pending: PendingEvent[] = [];

  const unlistenAll = () => {
    for (const off of unlisteners) off();
    unlisteners.length = 0;
  };

  const matchesCurrentRun = (id: string | null): boolean =>
    id === null || id === currentRunId;

  const deliver = (event: PendingEvent) => {
    switch (event.kind) {
      case "tick":
        handlers.onTick?.(event.payload);
        break;
      case "summary":
        handlers.onSummary?.(event.payload);
        break;
      case "error":
        handlers.onError?.(event.payload);
        break;
      case "finished":
        handlers.onFinished?.(event.payload);
        finished = true;
        unlistenAll();
        break;
    }
  };

  const accept = (event: PendingEvent) => {
    if (!settled) {
      // run_id 尚未回填：先全量收进缓冲，等 invoke 返回后归属。
      pending.push(event);
      return;
    }
    if (matchesCurrentRun(eventRunId(event))) {
      deliver(event);
    }
    // 已 settle 但 run_id 不匹配：陈旧 / 其它 run 的事件，丢弃。
  };

  // 1) 先订阅（关键：避免首包竞态）。
  unlisteners.push(
    await listen<TickEvent>("probe:tick", (e) =>
      accept({ kind: "tick", payload: e.payload }),
    ),
  );
  unlisteners.push(
    await listen<RunSummary>("probe:summary", (e) =>
      accept({ kind: "summary", payload: e.payload }),
    ),
  );
  unlisteners.push(
    await listen<ProbeError>("probe:error", (e) =>
      accept({ kind: "error", payload: e.payload }),
    ),
  );
  unlisteners.push(
    await listen<RunFinishedPayload>("probe:run-finished", (e) =>
      accept({ kind: "finished", payload: e.payload }),
    ),
  );

  // 2) 再 invoke；失败则解订阅后向上抛（本地错误走 Command 的 Err）。
  let runId: string;
  try {
    runId = await startProbe(params);
  } catch (err) {
    unlistenAll();
    throw err;
  }

  // 3) 回填 run_id：把订阅建立到 invoke 返回期间收到的事件按序归属。
  settled = true;
  currentRunId = runId;
  for (const event of pending) {
    if (matchesCurrentRun(eventRunId(event))) {
      deliver(event);
    }
  }
  pending.length = 0;

  return {
    runId,
    cancel: () => cancelProbe(runId),
    dispose: () => {
      unlistenAll();
      finished = true;
    },
    get finished() {
      return finished;
    },
  };
}

/** 错误码翻中文文案；未知码回落原始 `message`（`message` 仅作兜底展示）。 */
export function probeErrorText(error: ProbeError): string {
  return (errorMessages as Record<string, string>)[error.code] ?? error.message;
}
