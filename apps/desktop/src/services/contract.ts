/**
 * 冻结的跨层类型 —— `docs/tech-spec.md` 3.4 的 TS 镜像（前端唯一出处）。
 *
 * 契约规则：
 * - 字段名、类型、枚举值、可空性与 tech-spec 3.4、《shared/protocol/ndjson.schema.json》、
 *   `apps/desktop/src-tauri/src/contract.rs` 逐字一致；
 * - 增删字段或改可空性 → 先改 tech-spec 3.4 与 Schema，再改本文件与 `contract.rs`；
 * - RTT 类字段一律 `number | null`，超时 / 不可达必须是 `null`，**禁止用 0 填充**；
 * - `timestamp` / `created_at` / `started_at` / `finished_at` 均为 Unix epoch 毫秒（number）。
 *
 * 其他文件（组件、hooks）一律从这里 import，不得自行声明同名或近似类型。
 */

/** 契约版本，当前固定为 1；NDJSON 行缺省视为 1。 */
export const SCHEMA_VERSION = 1 as const;

/** 探测协议；MVP 只产出 `icmp`，`tcp` / `udp` 为后续版本预留值。 */
export type ProbeProtocol = "icmp" | "tcp" | "udp";

/** 单次采样 / 单跳结果状态；枚举只允许扩展，不删改已有值。 */
export type ProbeStatus = "ok" | "timeout" | "unreachable" | "error";

/** run / 目标级权威终态，由 Rust 侧判定（Go 的 summary 到达时记为 `completed`）。 */
export type RunStatus = "completed" | "cancelled" | "aborted" | "failed";

/** 前端可见的运行面终态通知载荷（`probe:run-finished`）。 */
export interface RunFinishedPayload {
  run_id: string;
  status: RunStatus;
}

/** 1) 单次探测采样 —— NDJSON `type:"tick"`，经 `probe:tick` 转发。 */
export interface TickEvent {
  type: "tick";
  schema_version?: number; // 缺省视为 SCHEMA_VERSION
  run_id: string;
  timestamp: number; // Unix epoch ms（UTC）
  target: string; // 目标域名或 IP，与 Go 收到的输入保持一致
  protocol: ProbeProtocol;
  status: ProbeStatus;
  rtt_ms: number | null; // status !== "ok" 时必须为 null
  ttl: number | null; // 仅 icmp 有意义；tcp / udp 普通探测恒为 null
}

/** 2) 路由逐跳明细 —— NDJSON `type:"hop"`；MVP 不产出（Trace 后续版本）。 */
export interface HopEvent {
  type: "hop";
  schema_version?: number;
  run_id: string;
  timestamp: number;
  target: string;
  protocol: ProbeProtocol; // trace 底层发包协议（icmp / udp）
  hop: number; // 跳序号，从 1 开始
  ip: string | null; // 超时跳无响应 IP 时为 null
  status: ProbeStatus;
  rtt_ms: number | null; // 超时跳为 null，禁止填 0
  asn?: string | null; // 预留：MVP 恒为 null 或缺省
  geo?: GeoInfo | null; // 预留：MVP 恒为 null 或缺省
}

/**
 * 3) 单目标汇总 / 历史记录核心行。
 *
 * 粒度：一行 = 一个 `(run_id, target)`，SQLite 主键为复合键 `(run_id, target)`，run 级信息不单独建表。
 * 取消 / 中止时，仅已产生采样的目标落行（`status` 取 Rust 权威终态）；未开始或未完成的目标不落行。
 */
export interface RunSummary {
  type: "summary";
  schema_version?: number;
  run_id: string;
  target: string;
  protocol: ProbeProtocol;
  status: RunStatus;
  created_at: number; // 落库时间：历史列表排序与自动清理字段
  started_at: number | null; // 该目标首次采样时间；无采样为 null
  finished_at: number | null; // 汇总生成 / run 终态时间
  min_ms: number | null; // 仅统计 status = "ok" 的样本
  avg_ms: number | null;
  p95_ms: number | null; // ok 样本最近秩法（nearest-rank）第 95 百分位；ok 样本数为 0 时为 null
  loss_rate: number; // 0..1；分母 samples_sent；samples_sent = 0 时记 0
  samples_sent: number;
  samples_recv: number;
  error: ProbeError | null; // status = "failed" 时填写
}

/** 4) 标准化错误 —— NDJSON `type:"error"`；Command 的 `Err` 返回同一结构。 */
export interface ProbeError {
  type: "error";
  schema_version?: number;
  run_id: string | null; // Sidecar 启动前的错误允许为 null
  timestamp: number;
  target: string | null; // 与具体目标无关的全局错误为 null
  code: ProbeErrorCode;
  message: string; // 技术细节，仅用于日志与“详情”
  recoverable: boolean;
}

/** 归属占位预留；MVP 不实现。 */
export type GeoInfo = Record<string, unknown>;

/** 历史列表 / 详情分页结构（tech-spec 3.4「落库与 Command 边界」）。 */
export interface Paged<T> {
  items: T[];
  total: number;
}

/**
 * 错误码 —— 与 `shared/protocol/error-codes.md`（由 tech-spec 3.5 派生）逐条对应。
 * 新增码先改 tech-spec 3.5，再改这里与 `errorMessages`。
 */
export const PROBE_ERROR_CODES = [
  "PARAM_INVALID",
  "TARGET_INVALID",
  "DNS_RESOLVE_FAILED",
  "ICMP_INIT_FAILED",
  "ICMP_PRIVILEGE_REQUIRED",
  "SIDECAR_SPAWN_FAILED",
  "SIDECAR_CRASHED",
  "STREAM_PARSE_FAILED",
  "RUN_TIMEOUT",
  "RUN_BUSY",
  "DB_NOT_WRITABLE",
  "DB_WRITE_FAILED",
] as const;

export type ProbeErrorCode = (typeof PROBE_ERROR_CODES)[number];

/** UI 文案映射（`message` 不作为正式文案）。未收录的 code 回退到通用提示。 */
export const errorMessages: Record<ProbeErrorCode, string> = {
  PARAM_INVALID: "探测参数不合法",
  TARGET_INVALID: "目标地址格式错误",
  DNS_RESOLVE_FAILED: "无法解析目标域名",
  ICMP_INIT_FAILED: "无法初始化网络探测",
  ICMP_PRIVILEGE_REQUIRED: "需要更高权限才能探测",
  SIDECAR_SPAWN_FAILED: "探测内核未能启动",
  SIDECAR_CRASHED: "探测内核异常退出",
  STREAM_PARSE_FAILED: "探测数据解析失败",
  RUN_TIMEOUT: "探测超时已中止",
  RUN_BUSY: "已有体检正在进行",
  DB_NOT_WRITABLE: "历史记录无法保存",
  DB_WRITE_FAILED: "历史记录写入失败",
};

/** 取错误码对应的中文文案；未知 code 不抛错，返回通用提示。 */
export function probeErrorMessage(code: string): string {
  return (errorMessages as Record<string, string>)[code] ?? "探测发生错误，请查看详情";
}

/** 类型守卫：判断一个 NDJSON 解析结果是不是四条契约事件之一。 */
export function isContractEvent(
  value: unknown,
): value is TickEvent | HopEvent | RunSummary | ProbeError {
  if (typeof value !== "object" || value === null) return false;
  const t = (value as { type?: unknown }).type;
  return t === "tick" || t === "hop" || t === "summary" || t === "error";
}

/* ------------------------------------------------------------------ *
 * 应用层类型（tech-spec §3.2.2「常驻采集契约」M2-C）。
 *
 * - 只镜像在 `contract.ts` / `contract.rs`，**不进 NDJSON Schema**（它们不出现在 stdout）；
 * - 与上方 4 个冻结类型（TickEvent / HopEvent / RunSummary / ProbeError）互不影响，
 *   一个字段都不改动；
 * - `success_rate` 一律 `number | null`：`null` = 无样本（UI 显示 `—`），禁止用 0 代替；
 * - `identity` 内部值用 `"mainland" | "global" | null`，中文文案由 UI 映射。
 * ------------------------------------------------------------------ */

/** 网络身份内部值；`null` = 未判定 / 待定。 */
export type MonitorIdentity = "mainland" | "global" | null;

/** `start_monitor` 入参；`targets` 是纯 host 列表，不带 region、不带身份。 */
export interface MonitorConfig {
  targets: string[]; // "mi.cn" / "8.8.8.8"
  interval_ms: number; // 200..=60000，默认 500
  timeout_ms: number; // 100..=60000，默认 4000
  size: number; // 0..=65500，默认 32
}

/** `start_monitor` 返回的会话句柄。 */
export interface MonitorHandle {
  monitor_id: string;
  started_at: number; // Unix epoch ms
  targets: string[];
}

/** 单目标降级信息（进程起不来 / 连续崩溃 / 内核报致命码）。 */
export interface DegradedTarget {
  host: string;
  reason: string; // ≤200 字节，技术细节，只进日志与详情
  code: ProbeErrorCode | string; // 复用 tech-spec §3.5 错误码
}

/** 会话状态（`get_monitor_state` 返回 / `monitor:state` 载荷）。 */
export interface MonitorState {
  running: boolean;
  paused: boolean;
  started_at: number | null; // 未建会话时为 null
  targets: string[];
  degraded: DegradedTarget[]; // 采集失败的目标；空数组 = 全部正常
}

/**
 * 连续非 ok 游程（给 §5.8 的"小样本退化判据"与"间歇性断连"用）。
 * 只在 1m / 10m / 30m 计算；24h 返 `null`（全天游程统计无意义）。
 */
export interface TimeoutRuns {
  count: number; // 游程段数
  max_len: number; // 最长一段的包数
}

/** 单目标窗口统计；`sent == 0` 时 `success_rate = null`（前端显示 `—`）。 */
export interface TargetStat {
  host: string;
  sent: number;
  recv: number;
  success_rate: number | null;
  rtt_p50: number | null;
  rtt_p95: number | null;
  /** 24h 基线 P95（ms）；样本不足 60 点或方向级合并统计时为 `null` */
  baseline_p95_ms: number | null;
  timeout_runs: TimeoutRuns | null;
  /** 最近连续失败包数（最近一包 ok 为 0；无样本为 0）。v0.22：内存态，不落库 */
  consecutive_fail: number;
  /** 距最近一次 tick 的毫秒数；本次会话该目标从未出包为 `null`。v0.22：内存态，不落库 */
  silent_ms: number | null;
}

/** 窗口统计：目标明细 + 汇总（`hosts` 给了就把明细合并成一条，`targets` 为空）。 */
export interface WindowStats {
  targets: TargetStat[];
  total: TargetStat; // host == "total"
}

/** 时间轴上的一格（`query_timeline`）。 */
export interface Bucket {
  t: number; // 桶起点，epoch ms
  rtt_p50: number | null;
  lost: number; // 丢包数
  sent: number; // 发包数
}

/** 每目标每分钟一条的落库记录（列名见 tech-spec §3.2.2 第五节）。 */
export interface MinuteRecord {
  host: string;
  minute_start: number; // 该分钟对齐起点，epoch ms，整分钟
  first_packet_at: number; // 该分钟第一包实际发出时间，epoch ms
  sent: number; // sent > 0
  recv: number; // 0 <= recv <= sent
  success_rate: number; // recv / sent，0..1，存原值不四舍五入
  rtt_min: number | null;
  rtt_avg: number | null;
  rtt_p95: number | null;
  /**
   * 落库时 Rust 写的身份快照。R3 阶段恒为 `"pending"`；R5 起为 `"mainland" | "global"`。
   * 内核不产出这个字段，所以前端按 `string` 收，不做枚举收窄。
   */
  identity: string;
}

/** 身份判定单轮里单个 host 的结果（`probe_round`），不进统计、不落 minute_records。 */
export interface RoundResult {
  host: string;
  sent: number;
  recv: number;
}

/** 判定轮里单个目标所属的组（与 `pingTargets.ts` 的 region 同值，但这里是**契约**，不从数据层引） */
export type HostGroup = "mainland" | "overseas" | "blocked";

/**
 * 判定轮的逐目标明细（tech-spec §3.2.2 `IdentityEvidence.hosts`，v3 新增）。
 *
 * 只用于设置页「查看日志」核对"到底哪几个通了"，不参与任何统计；
 * 顺序由后端保证（境内 7 → 海外 3 → 受限 4），前端**按数组顺序渲染，不自己排序**。
 */
export interface HostProbe {
  host: string;
  group: HostGroup;
  sent: number;
  recv: number;
  /** 单包 RTT；不回包是 `null`，**不是 0** */
  rtt_ms: number | null;
}

/** 身份判定证据：三组各回了几个 + 逐目标明细。 */
export interface IdentityEvidence {
  mainland_recv: number;
  mainland_total: number;
  overseas_recv: number;
  overseas_total: number;
  blocked_recv: number;
  blocked_total: number;
  /** v3 新增；旧库记录（只有分组计数）为空数组，界面据此走"旧记录"空态 */
  hosts: HostProbe[];
}

/** 身份判定结论；从未判定时 `identity = null`。 */
export interface IdentityVerdict {
  identity: MonitorIdentity;
  decided_at: number | null; // 从未判定时为 null
  evidence: IdentityEvidence;
  mode: "auto" | "manual";
}
