# 标准化错误码（error-codes）

> **唯一出处**：[`docs/tech-spec.md` 3.5](../../docs/tech-spec.md) 错误码表。本文件由 3.5 派生，**不另行定义新码**：新增或改名必须先改 tech-spec 3.5，再同步本文件、`ndjson.schema.json`、Go / Rust 实现与前端文案映射（技术设计文档第 7 节自查清单第 ① 条）。
>
> 关联契约：[`ndjson.schema.json`](ndjson.schema.json) 中的 `probeError`；Rust 镜像 `apps/desktop/src-tauri/src/contract.rs`；TS 镜像 `apps/desktop/src/services/contract.ts`。

## 1. 使用约定

- **两个出口，同一个结构**：
  - 运行期**异步**错误（Sidecar 崩溃、流解析失败、整 run 超时兜底）→ 经 `probe:error` 事件发送，并以 `probe:run-finished`（`status = "failed"`）收尾。
  - 请求-响应型**本地**错误（启动失败、参数校验、落库失败）→ 由对应 Tauri Command 直接 `Err(ProbeError)` 返回，不再额外发事件。
  - 前端必须同时处理两条路径，同一错误不得重复弹窗（tech-spec 3.4「错误出口约定」）。
- **单包超时不是错误**：`status = "timeout"` 属正常测量结果，只计入 `samples_sent` 与 `loss_rate`，**不产生 `ProbeError`**。只有“测量无法进行或流程中断”才发 `error`。
- **`code` 是稳定机器码**：前端按 `code` 查中文文案，`message` 只用于日志与“详情”，不能作为 UI 文案契约。新增前端文案时只加映射，不改 `code`。
- **`recoverable` 由本表固定**，实现侧不得自行取反或按场景改判。
- **HTTP 语义不适用**：本工具为本地进程通信，不使用 HTTP 状态码。

## 2. 错误码表

| `code` | 产生层 | `recoverable` | 触发场景 | 前端文案要点 |
| :--- | :--- | :--- | :--- | :--- |
| `PARAM_INVALID` | Go | `false` | CLI 参数缺失 / 越界（含 MVP 收到 `--mode tcp\|udp\|trace` 等未启用值） | 探测参数不合法 |
| `TARGET_INVALID` | Go | `false` | 目标域名 / IP 非法（含 MVP 不支持的 IPv6 目标） | 目标地址格式错误 |
| `DNS_RESOLVE_FAILED` | Go | `true` | 域名解析失败 | 无法解析目标域名 |
| `ICMP_INIT_FAILED` | Go | `false` | 系统 ICMP 调用初始化失败（网络栈异常 / 被安全软件拦截） | 无法初始化网络探测 |
| `ICMP_PRIVILEGE_REQUIRED` | Go | `false` | 当前用户无权创建 ICMP 套接字（Linux：既不能用免 root 的 ping socket，也不能开 raw socket；macOS：一律需要 root） | 需要更高权限才能探测 |
| `SIDECAR_SPAWN_FAILED` | Rust | `false` | 子进程启动失败（路径 / 权限 / 杀软） | 探测内核未能启动 |
| `SIDECAR_CRASHED` | Rust | `true` | 运行期进程异常退出（非取消） | 探测内核异常退出 |
| `STREAM_PARSE_FAILED` | Rust | `true` | stdout 出现非法 NDJSON 行 | 探测数据解析失败 |
| `RUN_TIMEOUT` | Rust | `true` | 超过 Rust 侧兜底时长后强杀（正常到点结束不产生此码） | 探测超时已中止 |
| `RUN_BUSY` | Rust | `true` | 已有 run 在运行（并发上限 1） | 已有体检正在进行 |
| `DB_NOT_WRITABLE` | Rust | `true` | `app_data_dir` 不可写且回退失败 | 历史记录无法保存 |
| `DB_WRITE_FAILED` | Rust | `true` | 落库事务失败 | 历史记录写入失败 |

合计 **12** 个错误码（Go 5 个、Rust 7 个）。

## 3. Go 退出码与错误码的映射

Go 进程级失败不逐事件发 `error`，而是向 `stderr` 输出单行 JSON 摘要并以非零退出码结束（tech-spec 3.1）；Rust 负责把退出码翻成 `ProbeError.code`：

| 退出码 | 含义 | Rust / 调用方映射 |
| :--- | :--- | :--- |
| `0` | 正常结束：含 100% 丢包，含 `-t` 被 `Ctrl+C` 结束后仍打印统计 | 不产生错误；`-n` 跑完 → `completed`，`-t` 中断 → `cancelled` |
| `2` | 参数非法（含目标格式非法、A 档传多个目标、`-n` 与 `-t` 同时给出） | `PARAM_INVALID` / `TARGET_INVALID` |
| `3` | 运行环境不满足（ICMP 无法初始化，如系统网络栈异常；或当前用户无权创建 ICMP 套接字） | `ICMP_INIT_FAILED` / `ICMP_PRIVILEGE_REQUIRED`（无具体 `stderr` 码时才整体判为 `ICMP_INIT_FAILED`） |
| `1` | 目标无法解析，或其他未预期错误 | `DNS_RESOLVE_FAILED`；无更具体码时按 `SIDECAR_CRASHED`（附 `stderr` 摘要到 `message`） |

`stderr` 摘要格式固定为单行 JSON：`{"level":"fatal","code":"<本表 code>","message":"<技术细节>"}`。若 `stderr` 无法解析，Rust 按退出码映射并在 `message` 中保留原始文本前 500 字符。

## 4. 已移除 / 未启用的码

| `code` | 状态 | 说明 |
| :--- | :--- | :--- |
| `RAW_SOCKET_DENIED` | 已移除（2026-12-19），**R3 复核仍不恢复**（2026-12-20） | Windows 用 `IcmpSendEcho`（免管理员、不开 raw socket）；R3 起 Linux / macOS 确实会走 raw socket 兜底，但这类失败统一用 `ICMP_PRIVILEGE_REQUIRED`（无权）或 `ICMP_INIT_FAILED`（其他）表达，不需要单独一个 raw socket 码。若将来需要区分"raw 被拒"与"完全无权"，再按 3.5 流程引入 |
| `EXPORT_FAILED` | 未启用（v0.2） | 随 JSON/CSV 导出功能一起补入 tech-spec 3.5；MVP 不提供导出，故不存在 |

## 5. 新增 / 改名错误码的流程

1. 先改 [`docs/tech-spec.md` 3.5](../../docs/tech-spec.md)（含 `code`、产生层、`recoverable`、触发场景、文案要点）；
2. 同步本文件对应行与「合计」计数；
3. 若该码会出现在 NDJSON 行里，检查 `ndjson.schema.json` 是否需要同步（当前 `code` 为自由字符串，通常无需改 Schema）；
4. 同步 Rust `ProbeError` / Go 常量 / 前端 `code → 文案` 映射三处实现；
5. 在提交信息里注明「契约变更」并引用 tech-spec 3.5。
