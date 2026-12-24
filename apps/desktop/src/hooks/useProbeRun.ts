import { useCallback, useEffect, useRef, useState } from "react";
import {
  runProbe,
  type ProbeRunController,
  type RunParams,
} from "../services/probe";
import type {
  ProbeError,
  RunStatus,
  RunSummary,
  TickEvent,
} from "../services/contract";

export type ProbePhase = "idle" | "running" | RunStatus;

/** 内存上限：图表滑动窗口 200 点，这里保留最近 5000 条防止长 run 无限增长。 */
const TICK_CAP = 5000;

/** 把未知异常规整成 `ProbeError`（Tauri invoke 拒绝时通常已携带该结构）。 */
function asProbeError(err: unknown, runId: string | null): ProbeError {
  const candidate = err as Partial<ProbeError> | null;
  if (candidate && typeof candidate === "object" && typeof candidate.code === "string") {
    return candidate as ProbeError;
  }
  return {
    type: "error",
    run_id: runId,
    timestamp: Date.now(),
    target: null,
    code: "SIDECAR_SPAWN_FAILED",
    message: String(err),
    recoverable: false,
  };
}

export interface ProbeRunView {
  phase: ProbePhase;
  runId: string | null;
  ticks: TickEvent[];
  /**
   * 已被 `TICK_CAP` 裁掉的老包数，即 `ticks[0]` 的全局序号 − 1。
   *
   * 图表用它还原 x 轴：`ticks` 只是滑动窗口，包序号必须跟着 run 走，
   * 不能因为裁剪而打回 1（换 run 时随 `setTicks([])` 一起归零）。
   */
  tickBase: number;
  summary: RunSummary | null;
  error: ProbeError | null;
  running: boolean;
  start(params: RunParams): Promise<void>;
  stop(): Promise<void>;
}

/**
 * run 状态与事件订阅的宿主钩子。
 *
 * 把它挂在 `App`（而非页面）上：切 tab 时页面会卸载，但本钩子随 App 常驻，
 * 订阅不断、run 状态不重置；页面只做展示。卸载时统一 `dispose`，不留悬挂订阅。
 */
export function useProbeRun(): ProbeRunView {
  const [phase, setPhase] = useState<ProbePhase>("idle");
  const [runId, setRunId] = useState<string | null>(null);
  const [ticks, setTicks] = useState<TickEvent[]>([]);
  const [tickBase, setTickBase] = useState(0);
  const [summary, setSummary] = useState<RunSummary | null>(null);
  const [error, setError] = useState<ProbeError | null>(null);

  const controllerRef = useRef<ProbeRunController | null>(null);
  /** 本次 run 已收包数（= 最后一包的全局序号），只增不减，换 run 时归零。 */
  const receivedRef = useRef(0);

  const start = useCallback(async (params: RunParams) => {
    // 已有未结束的 run 时忽略重复点击。
    if (controllerRef.current && !controllerRef.current.finished) return;

    setError(null);
    setSummary(null);
    setTicks([]);
    // 换 run 归零：包序号从 1 重新开始，裁剪计数一并清零。
    setTickBase(0);
    receivedRef.current = 0;

    try {
      const controller = await runProbe(params, {
        onTick: (tick) => {
          // 先按"已收包数"算出要裁掉多少（绝对量，不是增量），再更新窗口：
          // 收包计数放在 updater 外面，`setTicks` 的 updater 保持纯函数——
          // StrictMode 会双调 updater，把 `setTickBase` 塞进去会一次记 2。
          receivedRef.current += 1;
          const trimmed = receivedRef.current - TICK_CAP;
          if (trimmed > 0) setTickBase(trimmed);
          setTicks((prev) => {
            const next = [...prev, tick];
            return next.length > TICK_CAP ? next.slice(-TICK_CAP) : next;
          });
        },
        onSummary: (s) => setSummary(s),
        onError: (e) => {
          setError(e);
          setPhase("failed");
        },
        onFinished: (f) => {
          setRunId(null);
          setPhase(f.status);
          controllerRef.current = null;
        },
      });

      // 极小概率：run 在回填阶段就收到终态（如参数导致立即失败）。
      // 此时终态已由 onFinished 落地，不再保留句柄。
      if (controller.finished) {
        controllerRef.current = null;
        return;
      }

      controllerRef.current = controller;
      setRunId(controller.runId);
      setPhase("running");
    } catch (err) {
      controllerRef.current = null;
      setError(asProbeError(err, null));
      setPhase("failed");
    }
  }, []);

  const stop = useCallback(async () => {
    const controller = controllerRef.current;
    if (!controller) return;
    try {
      await controller.cancel();
    } catch (err) {
      setError(asProbeError(err, controller.runId));
    }
  }, []);

  // App 卸载时兜底解订阅。
  useEffect(() => {
    return () => {
      controllerRef.current?.dispose();
      controllerRef.current = null;
    };
  }, []);

  return {
    phase,
    runId,
    ticks,
    tickBase,
    summary,
    error,
    running: phase === "running",
    start,
    stop,
  };
}
