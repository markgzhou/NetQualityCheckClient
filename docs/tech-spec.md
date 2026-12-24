# 技术设计文档（tech-spec）

> 本文即早期所称的 “TDD（Technical Design Document）”。为避免与 Test-Driven Development 混淆，正式称谓统一使用 **tech-spec / 技术设计文档**。

- **文档版本**：v0.14
- **最近更新**：2026-12-24
- **变更摘要**：v0.14（2026-12-24）—— **主窗口改为"页面就绪后再显示"**：`tauri.conf.json` 主窗口新增 `"visible": false`，`lib.rs` 用 `on_page_load` 在 `PageLoadEvent::Finished` 时 `show()` + `set_focus()` 并 `tray::sync_menu_label()`；`setup` 起一个兜底线程，**12 秒**仍未就绪就强制显示并打日志（防止开发服务器没起时程序"看不见但活着"）。起因：v0.27 的 `index.html` 内联占位页只覆盖"HTML 到手、JS 未跑"那一段，而真机白屏主要发生在**HTML 还没到**的更早阶段（窗口先出、DOM 后到），占位页无从显示。另：`vite.config.ts` 的 `server.watch.ignored` 增加 `**/src-tauri/**`，避免 vite 去 watch cargo 编译产物写下 `.dll` 时报 `EBUSY` 把 dev 进程带崩。v0.13（2026-12-24）—— 托盘菜单「退出」改为**先消失、再收尾**：`app.exit(0)` 之后清理在 `RunEvent::ExitRequested` / `Exit` 里同步跑（杀 10 个目标进程树 + 关库，实测 1–2 秒），这期间窗口和托盘图标一直挂在屏幕上，用户看到的是"点了退出却卡一下"。改为菜单点击时**先 `window.hide()` + `tray.set_visible(false)`**，再 `app.exit(0)` 走原有收尾路径；退出语义（唯一真退出入口、清理逻辑）不变。见 §3.2.2 六之二。v0.12（2026-12-24）—— 新增 §3.2.2 **三之四「断流自动重连」**：断网时 10 个采集进程会在 0.5 秒内全部 `degraded`（致命码直降级、不重试），此后一个 tick 也不产生，网络恢复后状态会**永久停在「网络中断」**；改为断流期间**只保留一个恢复探测线程**，每 **3000 ms** 用 `-n 1 -w 2000` 打 `8.8.8.8` / `223.5.5.5`（任一成功即算该轮成功），**连续 2 轮成功**即判定恢复并重新 spawn 全部目标；探测包不进统计、不更新 `last_tick`，**仍不改 `core/netprobe`**。v0.11（2026-12-24）—— `TargetStat` 追加两个**只读、不落库**的数据新鲜度字段：`consecutive_fail: u32`（最近连续失败包数）与 `silent_ms: Option<u64>`（距最近一次 tick 的毫秒数），语义、合并口径与 **6 秒静默门槛**见 §3.2.2 三之三。起因：断网 / 飞行模式下 sidecar 退出或降级后不再产生 tick，窗口里只剩断网前的成功样本，界面会一直显示 100%「正常」；**U 层兜底，不改 `core/netprobe`**（用户 2026-12-24 决定）。v0.10（2026-12-21）—— 托盘菜单那一项改为**随窗口可见性改字**（可见 → 「隐藏主窗口」，隐藏 → 「显示主窗口」），推翻 v0.8 "固定文案不做动态"的取舍；实现要求：`show_hide` 菜单项句柄需在托盘初始化后长期持有，隐藏/显示各自路径结束后调用一次 `sync`，且 `sync` **只读 `window.is_visible()`** 再写文案（不在内存里翻转布尔）。v0.9（2026-12-21）—— ① 新增 Command `clear_all_history`（`ClearAllResult`）：清空 `minute_records`/`runs`/`ticks`/`targets`/`identity_changes` 五张表，**同时把内存聚合 `MonitorCtx.agg` 重置为 `Aggregator::new()`**（否则清库后 1 Hz 查询仍会读回旧数字），**保留 `identity_state`**（身份判定不是采集统计），采集会话与进程不受影响；② `pause_monitor` / `resume_monitor` **保留但取消界面入口**——主界面「暂停」按钮已删（真机点击会卡死窗口、连点变未响应），命令仅供排障与自动化测试；`已暂停` 状态因此正常路径不可达。v0.8（2026-12-22）—— ① `tauri` 特性启用 `["tray-icon"]`（托盘必需，**不新增依赖条目**）；② 新增「托盘与窗口生命周期」契约（§3.2.3）：关窗 = 隐藏、托盘左键显示、右键菜单「显示/隐藏」「退出」、**仅「退出」真退出**、悬停提示给最近 1 分钟两方向状态；③ `bundle.icon` 落地为一套由 `npm run tauri icon` 派生的图标（母版 `src-tauri/icons-master/app-icon.png`）；④ 关窗不再 `shutdown_all`（旧实现会在隐藏窗口时把采集杀掉）。v0.7（2026-12-22）—— 身份判定新增「境外特征」判据：大陆组 7 个目标里若 **≥2 个**出现「单包超时」或「单包 RTT ≥ 140 ms」，直接判 `global`（中国境外网络），原「受限组 4/4 全通」退为兜底；判定顺序改为 待定(大陆≤3/7) → 境外特征 → 受限组未测待定 → 4/4 全通 → 境内。v0.6（2026-12-21 深夜）—— 封锁组目标调整：移除 `meta.com`（大陆实测常可达，244 ms，作反向探针不可靠），换成 `youtube.com`，并新增 `chatgpt.com`；封锁组 3 → 4，判定门槛 3/3 → **4/4 全通**，内置目标总数 13 → 14。v0.5（2026-12-21 晚，M2-C v2）——§3.2.2 三处契约调整：① 常驻采集 `--interval` 1000 → **500**（`MonitorConfig.interval_ms` 默认 500）；② 身份判定**收紧为"受限组 4/4 全通才算全球畅通，否则一律境内"**，取消 1/3 通的灰区；③ `IdentityEvidence` 新增 `hosts`（逐目标明细），`identity_state` 加 `evidence_json`，`user_version` 2 → 3，支撑设置页「查看日志」；④ §3.3 明确单次诊断曲线用全局包序号 + 跟随/平移/缩放。v0.4（2026-12-20）**Ping 内核优先**——MVP 拆为 A 档（M1 单目标 CLI ping）与 B 档（M2–M3 桌面端）；3.1 CLI 改为 `-n` / `-t` / `-w` / `-l` / `--interval` / `--format`，删除 `--duration` 与 `--concurrency`（后者随 B 档）；退出码明确“解析失败 → 1”；新增 text 模式输出样例；v0.3.1（2026-12-19）契约文件落地——`shared/protocol/ndjson.schema.json`、`shared/protocol/error-codes.md`、`apps/desktop/src-tauri/src/contract.rs`、`apps/desktop/src/services/contract.ts` 与 `shared/protocol/samples/` 已生成，Schema 与样例行经 Ajv 正向 / 反向校验通过；v0.3 按 MVP 基线收敛（见 `docs/mvp-scope.md`）——平台仅 Windows x64、探测仅 ICMP Ping、事件收敛为 `tick` / `summary` / `error`（`hop` 预留）、并发默认 4 / 上限 16、移出导出与脱敏、重排里程碑；v0.2 补齐 CLI 与退出码、`HopEvent.protocol` 与 `schema_version`、`RunSummary` 粒度与统计口径、3.5 错误码表
- **目标平台**：**Windows x64（MVP）**；macOS / Linux 见 `docs/backlog.md`，不在 MVP 承诺范围
- **核心定位**：面向非技术人员的桌面网络体检工具——MVP 为「多目标周期 ICMP Ping」：URL / 域名 / IPv4 目标、按可调间隔重复探测、实时延迟与丢包图表、结束统计与本地历史
- **上游参考**：调研借鉴 `xykt/NetQuality` 的检测思路与模块拆分理念，但端侧重构为可独立分发、低内存、免装运行时的桌面架构
- **文档用途**：技术评审、架构对齐、开发启动依据
- **MVP 范围基线**：[`docs/mvp-scope.md`](mvp-scope.md)（2026-12-19 人工确认）——本文的功能细节不得超出该基线；移出项见 [`docs/backlog.md`](backlog.md)
- **背景纪要**：“为什么这么选”的讨论背景与备选方案**不入库**（1.0 beta 收口时移出仓库，避免公开仓库承担内部讨论成本）；**最终可执行契约以本文 3.1–3.5、5、6、7 为准**

> **本文是项目唯一的最终技术契约（Single Source of Truth）**：架构、数据类型、模块 API 与已定稿结论均以本文为准。后续小决策直接更新本文对应章节，**不再为每个点拆分散 ADR**（流程约定见第 7 节）。

---

## 1. 系统架构概述

```text
+-------------------------------------------------------------------+
|                        Tauri v2 Desktop App                       |
|  +-----------------------------+   +---------------------------+  |
|  |   React + Vite + TS UI      |   |   Rust Backend (src-tauri) |  |
|  |  - 一键体检 / 场景切换       |   |  - Sidecar 生命周期管理   |  |
|  |  - 延迟图表 (滑动窗口/丢包)  |   |  - stdout(NDJSON)/stderr  |  |
|  |  - 配置 Store / 历史查询     |   |  - 超时取消 / 并发信号量  |  |
|  +--------------^--------------+   +-------------^-------------+  |
|                 | invoke / event                 | spawn / pipe   |
+-----------------|--------------------------------|----------------+
                  |                                |
                  v                                v
+----------------------------------+  +------------------------------+
| Local Persistence                |  | Go Sidecar: netprobe         |
| - Config: tauri-plugin-store     |  | - ICMP/TCP/UDP/Trace 探测    |
| - History: SQLite (索引/分页)    |  | - 单进程多目标并发调度       |
+----------------------------------+  | - 自动降级与错误码输出       |
                                      +------------------------------+
```

> 图注（2026-12-20 分档）：**MVP-A（M1）只做单目标 CLI ping**；**MVP-B（M2–M3）** 才做单 run 内多目标并发（`--concurrency` 默认 4 / 上限 16）与前端图表 / 历史。图中的 TCP / UDP / Trace、自动降级链、报告导出组件、场景切换（场景预设）均按**后续版本预留**理解。

## 2. 项目目录结构（Monorepo）

```text
network-quality-check-client/
├── apps/
│   └── desktop/                          # Tauri v2 桌面端应用
│       ├── src/                          # React + Vite + TypeScript 前端
│       │   ├── components/               # 目标卡片、延迟图表组件（报告导出为后续版本）
│       │   ├── hooks/                    # Tauri 事件订阅、节流缓冲、状态钩子
│       │   ├── pages/                    # 总览、实时探测、历史记录、设置
│       │   ├── services/                 # invoke 封装与类型定义（contract.ts = 3.4 的 TS 镜像，前端唯一出处）
│       │   └── App.tsx
│       ├── src-tauri/                    # Rust 桥接层与打包配置
│       │   ├── binaries/                 # 构建注入的各平台 netprobe（建议忽略入库）
│       │   ├── capabilities/             # Tauri v2 权限声明
│       │   ├── src/
│       │   │   ├── main.rs
│       │   │   ├── lib.rs
│       │   │   ├── contract.rs           # 4 个冻结类型的 Rust/serde 镜像：Tick/Hop/RunSummary/ProbeError
│       │   │   ├── sidecar.rs            # 进程管理唯一收口：仅 start_run/cancel_run/shutdown_all，跨平台差异内部隔离
│       │   │   └── db.rs                 # SQLite 迁移/读写/清理（rusqlite bundled，统一持久化，只读写冻结类型）
│       │   ├── Cargo.toml
│       │   └── tauri.conf.json
│       ├── package.json
│       └── vite.config.ts
├── core/
│   └── netprobe/                         # Go 探测内核（独立模块，用法/编译/测试见 core/netprobe/README.md）
│       ├── go.mod                        # module netqualitycheck/netprobe；唯一依赖 golang.org/x/sys
│       ├── go.sum
│       ├── README.md                     # 内核的使用、编译、测试、依赖与已知限制（唯一使用者文档）
│       ├── cmd/netprobe/
│       │   ├── main.go                   # 装配：cli → probe → stats → output；退出码、Ctrl+C、stderr 单行 JSON
│       │   └── main_test.go
│       └── internal/
│           ├── cli/                      # 参数解析与校验（不碰 DNS / 网络 / 渲染）
│           ├── probe/                    # ping 实现：icmp_windows.go(IcmpSendEcho) / icmp_linux.go(ping socket→raw) / icmp_darwin.go(dgram→raw，需 root) / icmp_packet.go(平台无关校验和与 IP 头 TTL 解析) / icmp_other.go(其余平台 stub)；trace / tcp / udp 后续版本
│           ├── fallback/                 # 预留未建：降级策略（MVP 不需要，Windows IcmpSendEcho 免特权）
│           ├── stats/                    # 纯函数统计：loss / min / avg / max / p95
│           └── output/
│               ├── text/                 # 人读文本（仿 ping.exe）
│               └── ndjson/               # NDJSON 流式事件（给桌面端）
├── shared/
│   └── protocol/                         # 前后端/跨语言契约
│       ├── ndjson.schema.json            # 逐行事件 Schema
│       ├── error-codes.md                # 标准化错误码说明（由 tech-spec 3.5 派生）
│       └── samples/                      # 联调样例：tick / summary / error 的 NDJSON + text 模式参考输出（hop 暂不提供）
├── scripts/
│   ├── build-sidecar.ps1                 # Windows 构建（产物 core/netprobe/bin/netprobe.exe）+ `-h` 冒烟
│   ├── smoke-ping.ps1                    # 真机冒烟：三域名 text 断言 + ndjson 契约断言（不进 go test）
│   ├── check-cross.ps1                   # 三平台五目标交叉 build/vet 门禁（windows/amd64、linux/amd64+arm64、darwin/amd64+arm64）
│   └── build-sidecar.sh                  # 预留未建：Linux / macOS 构建脚本（当前非 Windows 侧只有手工 go build，见 core/netprobe/README.md §7.2 / §7.3）
├── docs/
│   ├── tech-spec.md                      # 本技术设计文档
│   ├── development.md                    # 开发指南：环境、构建、门禁、脚本、常见故障
│   ├── mvp-scope.md                      # MVP 范围基线（功能矩阵、差异清单、验收口径）
│   ├── images/                           # README 用界面截图（app-light.png / app-dark.png）
│   └── backlog.md                        # 移出 MVP 的功能池（含版本目标）
├── release-notes/
│   └── v1.0.0.md                         # 版本发布说明：功能亮点、判定口径、已知限制、门禁结果
├── .github/
│   └── workflows/
│       └── release.yml                   # 构建、校验与打包流水线（MVP：Windows；三端后续）
├── .gitignore
└── README.md
```

> **落地状态**：MVP 范围已于 2026-12-19 确认（[`docs/mvp-scope.md`](mvp-scope.md)），项目处于 **M1 中段**：`shared/protocol/`（Schema / 错误码 / 样例）与两处类型镜像已落地，探测内核待实现。已落地：根目录 [`README.md`](../README.md)、[`docs/`](.)、[`shared/protocol/`](../shared/protocol/) 全集，以及 `apps/desktop/src/services/contract.ts`、`apps/desktop/src-tauri/src/contract.rs` 两个文件；`core/`、`apps/` 的其余内容、`scripts/`、`.github/` 仍为目标结构，随 M1–M3 逐步创建。

## 3. 核心模块职责与通信契约

### 3.1 Go Sidecar（`core/netprobe`）

- **输入（MVP-A）**：仅 CLI 参数，不提供 `stdin` 控制通道；`-t` 连续模式由 `Ctrl+C`（SIGINT）结束并打印统计。取消 run 由 Rust 侧终止进程实现（见 3.2）。
- **定位（2026-12-20）**：M1 只交付**单目标** CLI ping，参数对齐 Windows `ping.exe` 的基础集；多目标与 `--concurrency` 随 M2 启用。

| 参数 | 短写 | 必填 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- | :--- |
| `--target` | — | 是 | — | 目标 URL / 域名 / IPv4，**单值**；URL 由 Go 提取主机名后再解析。传多个 → `PARAM_INVALID`（A 档单目标） |
| `--count` | `-n` | 否 | 4 | 发包次数，1–10000；与 `-t` 互斥（同时给出按 `PARAM_INVALID`） |
| `--continuous` | `-t` | 否 | 关 | 连续 ping 直到 `Ctrl+C`；结束时仍打印统计，run 终态 `cancelled` |
| `--size` | `-l` | 否 | 32 | echo 载荷字节数，0–65500；text 输出的 `bytes=` 即此值 |
| `--timeout` | `-w` | 否 | 4000 ms | 单包超时，100–60000 ms（对齐 Windows ping 默认 4000） |
| `--interval` | — | 否 | 1000 ms | 相邻两次发包间隔，200–60000 ms；`-n` 多次与 `-t` 连续时生效（不使用 `-i`，避免与 ping 的 TTL 开关混淆） |
| `--format` | — | 否 | `text` | `text`：人读输出，仿 `ping.exe`；`ndjson`：输出 3.4 事件，供 Tauri / 自动化 |
| `--mode` | — | 否 | `icmp` | MVP 仅 `icmp`；`tcp` / `udp` / `trace` 为后续版本预留值，MVP 收到即返回 `PARAM_INVALID` |
| `--run-id` | — | 否 | Go 自动生成 UUID | 正常运行时由 Rust 在 `start_run` 生成并注入；**单独调试运行时可省略** |
| `-h` / `--help` | `-h` | 否 | — | 打印用法到 `stdout` 并**以退出码 `0` 结束**（不是错误，2026-12-20 补充）。实现层约定：`cli.Parse` 对 `-h` 返回可判别的 `cli.ErrHelp`，`main` 打印用法后 `exit 0`，**不得**与其他参数错误混用同一退出码——R2 落地 |

> 目标写法（2026-12-20 补充）：`--target <v>` 与「裸值」等价，`netprobe 8.8.8.8` 即为裸值写法；**只允许一个目标**，`--target` 出现两次或裸值与 `--target` 混用都按多目标报 `PARAM_INVALID`。

- **输出规范**：
  - `--format text`（默认）：`stdout` 为人读文本，逐包一行 + 结束统计，格式仿 `ping.exe`：

    ```text
    Pinging example.com [93.184.216.34] with 32 bytes of data:
    Reply from 93.184.216.34: bytes=32 time=23ms TTL=54
    Reply from 93.184.216.34: bytes=32 time=25ms TTL=54
    Request timed out.
    Reply from 93.184.216.34: bytes=32 time=24ms TTL=54

    Ping statistics for example.com:
        Packets: Sent = 4, Received = 3, Lost = 1 (25% loss),
    Approximate round trip times in milli-seconds:
        Minimum = 23ms, Maximum = 25ms, Average = 24ms
    ```

    超时行固定为 `Request timed out.`；目标无法解析等致命错误不进 `stdout`，走 `stderr` + 退出码（见下）。text 模式不打印 p95——p95 只出现在 NDJSON `summary` 里。
  - `--format ndjson`：`stdout` **仅输出 NDJSON**（每行一个 JSON 对象，实时 flush），禁止夹杂无关文本；事件级错误（可恢复错误）一律以 `type:"error"` 走 `stdout`。Tauri 启动时固定传 `--format ndjson`。
  - `stderr`（两种模式一致）：只用于**进程级**诊断——参数非法、启动失败、目标解析失败、系统能力不可用、内部 panic 等导致无法正常开始探测的致命错误；输出单行 JSON 摘要（`{"level":"fatal","code":"...","message":"..."}`）并配合非零退出码，不承载逐事件错误。
- **退出码（2026-12-20 定稿）**：`0` 正常结束（含 100% 丢包、含 `-t` 被 `Ctrl+C` 结束、含 `-h/--help`）；`2` 参数非法（`PARAM_INVALID` / `TARGET_INVALID`）；`3` 运行环境不满足（`ICMP_INIT_FAILED` / `ICMP_PRIVILEGE_REQUIRED`）；`1` 目标无法解析（`DNS_RESOLVE_FAILED`）或其他未预期错误。Rust 侧据此区分“正常结束 / 配置错误 / 环境不满足 / 解析失败”。
- **事件类型清单**（字段级冻结定义见 3.4，本节不重复列举，避免两处漂移）：
  - `tick`：单次 ICMP 采样，`protocol` 在 MVP 恒为 `icmp`
  - `summary`：单目标汇总，字段见 3.4 `RunSummary`
  - `error`：标准化错误，字段见 3.4 `ProbeError`，`code` 取值限于 3.5 错误码表
  - `hop`：**后续版本（Trace）启用**，MVP 不产出；契约定义保留在 3.4，避免后续改 Schema

> 上述四类事件的字段级冻结定义（`TickEvent` / `HopEvent` / `RunSummary` / `ProbeError`）见 **3.4**；Go 输出的 JSON 字段名、类型与可空性必须与 3.4 及 `shared/protocol/ndjson.schema.json` 一致，不得在实现中自行增删字段。MVP 的实现只需产出 `tick` / `summary` / `error` 三类。

### 3.2 Tauri Rust 层（`apps/desktop/src-tauri`）

- 负责 `externalBin` 路径解析、任务 ID 映射与窗口关闭时的子进程清理；将 `stdout` 行转发为 Tauri Event（如 `probe:tick`、`probe:summary`、`probe:error`），避免前端直接接触系统命令。
- **并发模型（2026-12-19 定稿，2026-12-20 分档）**：Rust 侧全局同时只允许 **1** 个 run（信号量容量固定为 1，MVP 不开放多 run 并发）；单个 run 内的多目标并发由 Go 进程按 `--concurrency` 在其内部完成——**该参数随 M2（B 档）启用，M1 不提供**。
- **取消与回收（2026-12-19 定稿）**：MVP 不实现 `stdin` 取消指令；用户取消、启动新 run 前清理或窗口/应用退出时，Rust 直接终止并回收整个 Sidecar 进程树——Windows 建议用 Job Object 绑定生命周期防孤儿，Unix 分支（独立进程组 `killpg`、`SIGTERM` 宽限 + `SIGKILL` 兜底）为后续版本预留；被取消 run 的终态（如 `cancelled` / `aborted`）由 Rust 侧标记落库，前端依据 run 状态与已收事件收尾。
- **模块门面与平台隔离（2026-12-19 评审补充，强制）**：跨平台进程启动 / 杀进程逻辑统一收口在 `sidecar.rs` **单文件**内，对外只暴露以下三个函数；run 状态机、并发信号量、PID / 进程组与 `#[cfg(windows)]` / `#[cfg(unix)]` 回收差异全部是该文件的私有实现，不向 `lib.rs`、`db.rs` 或前端泄漏平台分支：

```rust
// 签名示意：函数名、职责与“仅三个公开函数”的边界冻结；M1 以可编译代码为准
pub fn start_run(params: RunParams, app: AppHandle) -> Result<RunId, ProbeError>;
pub async fn cancel_run(run_id: RunId) -> Result<(), ProbeError>;
pub async fn shutdown_all(); // 仅由窗口关闭 / 应用退出钩子（lib.rs）调用
```

- **前端可见的运行面**：前端只能调用 Tauri Command（内部转调上述三函数）并监听 `probe:tick` / `probe:summary` / `probe:error`（`probe:hop` 为后续版本、MVP 不触发）与唯一终态通知 `probe:run-finished`（载荷仅 `{ run_id, status }`，`status ∈ completed | cancelled | aborted | failed`）；前端**不感知**任何进程状态机、PID、信号或平台差异，也不直接调用这三个 Rust 函数。

### 3.2.1 M2 落地契约（2026-12-20 补充，写卡片前先看这一节）

> 目的：M1 已经把内核与契约做实，M2 开始动 Tauri 工程。为避免 worker 各自猜（脚手架怎么建、Command 叫什么、表怎么建），本节把**实现前必须先定的东西**全部冻结。与 3.2 / 3.3 / 3.4 冲突时以本节更具体的条款为准。

**切片（先做垂直切片，不铺开）**

| 切片 | 内容 | 依赖 |
| :--- | :--- | :--- |
| **M2-A（先做）** | 单目标垂直切片：Tauri 工程骨架 → `start_probe` 起 Sidecar（`--format ndjson`）→ 转发 `probe:*` 事件 → 实时曲线 → 落库 → 历史列表/详情 → 设置（间隔/超时/次数/保留策略）→ 自动清理 | 内核已具备单目标 NDJSON（M1 完成） |
| **M2-B（后做）** | ~~多目标 + `--concurrency`（默认 4、1–16）、并发 16 压测、目标组 UI、NSIS 安装包~~ | ⚠️ **2026-12-21 作废**：内核**不扩多目标**（见 3.2.2）。多目标由应用层"一个目标一个进程"实现；`--concurrency` 不再实现，相关压测改测"20 进程并发"。NSIS 安装包移入 M3。 |
| **M2-C（现行主线）** | 常驻采集：N 个单目标 `netprobe -t` 进程 → `monitor:*` 事件 → 分钟记录落库 → 四时间窗统计 → 身份判定 → 简洁态主界面 | 见 **3.2.2**（2026-12-21 新增，取代 M2-B） |

**`RunParams`（`start_probe` 的入参，M2-A 冻结）**

```rust
pub struct RunParams {
    pub target: String,      // URL / 域名 / IPv4，单目标；校验交给 Go，Rust 只挡空串
    pub count: u32,          // 1..=10000，默认 4
    pub size: u32,           // 0..=65500，默认 32
    pub timeout_ms: u32,     // 100..=60000，默认 4000
    pub interval_ms: u32,    // 200..=60000，默认 1000
}
```

- Rust 侧固定拼：`--target <t> --format ndjson --mode icmp --count --size --timeout --interval --run-id <uuid v4>`；**不传 `-t`**（连续探测由 UI 触发新 run 实现，M2-A 不做无限 run）。
- `run_id` 由 Rust `start_run` 生成 UUID v4 并注入；Go 每行原样回带。
- 参数越界不在这里拦，交给 Go（保证「一处校验」），但 Rust 需把 Go 的 `stderr` 单行 JSON 翻成 `ProbeError` 返回。

**Tauri Command（前端只认这 5 个 + 2 个事件通道）**

| Command | 入参 | 返回 | 说明 |
| :--- | :--- | :--- | :--- |
| `start_probe` | `params: RunParams` | `Result<String /*run_id*/, ProbeError>` | 内部转 `sidecar::start_run`；并发信号量满 → `RUN_BUSY` |
| `cancel_probe` | `run_id: String` | `Result<(), ProbeError>` | 内部转 `sidecar::cancel_run`，杀进程树并标 `cancelled` |
| `query_runs` | `page: u32`（从 1 起）、`page_size: u32`（默认 20，上限 100） | `Result<Paged<RunSummary>, ProbeError>` | 按 `created_at DESC` 分页；`Paged = { items, total }` |
| `query_run_ticks` | `run_id: String`、`target: String` | `Result<Vec<TickEvent>, ProbeError>` | 详情页逐包回放，按 `timestamp ASC` |
| `cleanup_history` | `retention_days: u32`、`max_runs: u32` | `Result<{ deleted_runs: u32 }, ProbeError>` | 每次 run 结束后由 Rust 在空闲时机自动调一次；设置页也可手动触发。**只按保留期 / 条数清 `runs`（连带 `ticks`），不等于"清空用户全部历史"**——后者见 `clear_all_history` |

**事件（`app.emit`，名字与载荷冻结）**

| 事件 | 载荷 | 时机 |
| :--- | :--- | :--- |
| `probe:tick` | `TickEvent` | stdout 每个 `type:"tick"` 行 |
| `probe:summary` | `RunSummary` | Go 的 `type:"summary"`（Rust 补 `created_at`、`status` 后转发） |
| `probe:error` | `ProbeError` | stdout `type:"error"` 行，或运行期异步错误 |
| `probe:run-finished` | `{ run_id: string, status: "completed" \| "cancelled" \| "aborted" \| "failed" }` | 每次 run 唯一终态，**必须发**，前端据此收尾 |

**SQLite（`db.rs` 自建，`PRAGMA user_version` 做迁移版本，M2-A 起始版本 = 1）**

```sql
PRAGMA journal_mode = WAL;

CREATE TABLE IF NOT EXISTS runs (
  run_id        TEXT    NOT NULL,
  target        TEXT    NOT NULL,
  protocol      TEXT    NOT NULL,           -- RunSummary.protocol
  status        TEXT    NOT NULL,           -- completed / cancelled / aborted / failed
  created_at    INTEGER NOT NULL,           -- epoch ms
  started_at    INTEGER,                    -- 可空
  finished_at   INTEGER,                    -- 可空
  min_ms        REAL,                       -- 可空
  avg_ms        REAL,
  p95_ms        REAL,
  loss_rate     REAL    NOT NULL,
  samples_sent  INTEGER NOT NULL,
  samples_recv  INTEGER NOT NULL,
  error_json    TEXT,                       -- ProbeError 序列化，status != failed 时为 NULL
  PRIMARY KEY (run_id, target)
);
CREATE INDEX IF NOT EXISTS idx_runs_created ON runs(created_at DESC);
CREATE INDEX IF NOT EXISTS idx_runs_target  ON runs(target, created_at DESC);

CREATE TABLE IF NOT EXISTS ticks (
  id        INTEGER PRIMARY KEY AUTOINCREMENT,
  run_id    TEXT    NOT NULL,
  target    TEXT    NOT NULL,
  timestamp INTEGER NOT NULL,
  protocol  TEXT    NOT NULL,
  status    TEXT    NOT NULL,
  rtt_ms    REAL,                           -- 超时/不可达 = NULL，禁止 0
  ttl       INTEGER                         -- 未知 = NULL
);
CREATE INDEX IF NOT EXISTS idx_ticks_run ON ticks(run_id, target, timestamp);
```

- 写入一律**批量事务**（攒 32 条或每 500 ms flush 一次，先到者触发），不逐条 commit。
- 数据库文件：`app_data_dir()/history.db`（父目录不存在则 `create_dir_all`）；初始化失败不得 `expect()` panic，返回 `DB_NOT_WRITABLE`。
- `ticks.rtt_ms/ttl` 的 `NULL` 语义与 3.4 一致：`status != "ok"` 必须 `NULL`。

**工程与依赖（M2-A 冻结，用 `cargo add` 之前先看这张表）**

| 位置 | 项 | 取值 / 版本 |
| :--- | :--- | :--- |
| `src-tauri/Cargo.toml` | crate | `name = "netqualitycheck-desktop"`，`edition = "2021"`，`[lib] crate-type = ["staticlib","cdylib","rlib"]` |
| | Rust 依赖 | `tauri = { version = "2", features = ["tray-icon"] }`（v0.8：托盘需要该特性，属既有依赖的特性开关，**不是新依赖**）、`tauri-build = "2"`、`tauri-plugin-store = "2"`、`rusqlite = { version = "0.37", features = ["bundled"] }`、`serde = { version = "1", features = ["derive"] }`、`serde_json = "1"`、`uuid = { version = "1", features = ["v4"] }`、`thiserror = "2"` |
| `src-tauri/tauri.conf.json` | `productName` | `Network Quality Check` |
| | `identifier` | `com.netqualitycheck.desktop` |
| | `bundle.targets` | `["nsis"]`（M2-B 才真正打包，M2-A 只需能跑 `tauri dev`） |
| | `bundle.icon` | `["icons/32x32.png","icons/128x128.png","icons/128x128@2x.png","icons/icon.icns","icons/icon.ico"]`（v0.8；由 `npm run tauri icon src-tauri/icons-master/app-icon.png` 生成，不手写） |
| | `bundle.externalBin` | `["binaries/netprobe"]`（对应文件 `src-tauri/binaries/netprobe-x86_64-pc-windows-msvc.exe`，构建前由脚本从 `core/netprobe/bin/` 拷入并改名） |
| | `build.devUrl` / `frontendDist` | `http://localhost:1420` / `../dist` |
| | `build.beforeDevCommand` / `beforeBuildCommand` | `npm run dev` / `npm run build` |
| `src-tauri/capabilities/default.json` | permissions | `core:default`、`store:default`（不启 dialog / fs / shell，M2-A 用不到；sidecar 由 Rust 侧 `Command::new` 启动，不开放 shell 插件） |
| `apps/desktop/package.json` | 前端依赖 | `react ^19`、`react-dom ^19`、`@tauri-apps/api ^2`、`@tauri-apps/plugin-store ^2`、`uplot ^1.6` |
| | 开发依赖 | `vite ^7`、`@vitejs/plugin-react ^5`、`typescript ^5`、`@types/react ^19`、`@types/react-dom ^19`、`tailwindcss ^4`、`@tailwindcss/vite ^4`、`@tauri-apps/cli ^2`（两个 `@types/*` 为 `tsc --strict` 必需，属 devDependencies，不算运行时依赖） |
| | scripts | `dev`（`vite`，端口 1420）、`build`（`tsc --noEmit && vite build`）、`tauri`（`tauri`）、`typecheck`（`tsc --noEmit`） |

- **不引 shadcn CLI**（需要交互式初始化，CI/无头环境不可用）：样式基线用 Tailwind，组件在 `src/components/ui/` 手写最小集（Button / Card / Input / Table / Badge）。
- Tailwind v4 用 `@tailwindcss/vite` 插件 + `@import "tailwindcss";`，不建 `tailwind.config.js`。

**前端目录（M2-A）**

```text
apps/desktop/
├── index.html
├── package.json / vite.config.ts / tsconfig.json
└── src/
    ├── main.tsx                      # 挂载 + 路由（不引 react-router，用内部 tab 状态即可）
    ├── App.tsx                       # 顶部导航：实时探测 / 历史 / 设置
    ├── services/
    │   ├── contract.ts               # 已存在（冻结类型 + 错误码文案）
    │   ├── probe.ts                  # invoke('start_probe'|'cancel_probe') + 事件订阅封装
    │   └── history.ts                # invoke('query_runs'|'query_run_ticks'|'cleanup_history')
    ├── components/charts/LatencyChart.tsx   # uPlot 唯一封装，滑动窗口 200 点
    └── pages/{ProbePage,HistoryPage,SettingsPage}.tsx
```

**落地状态（2026-12-20 R4）**：本节冻结的骨架已实现并可编译可测——前端 `apps/desktop`（`npm install` + `npm run build` 通过，`tsc --noEmit` 零错误）、后端 `apps/desktop/src-tauri`（`cargo check --all-targets` 退出 0，`cargo test` 22 用例全绿：contract 5 / db 8 / sidecar 5 / commands 2 + 真进程冒烟 2）。**未验证**：`tauri dev` 端到端（需图形桌面 + 先复制 sidecar 到 `src-tauri/binaries/`）、NSIS 打包、多目标与 `--concurrency`。真实进程链路已由 `sidecar::tests::real_sidecar_stream_smoke` 与 `kill_tree_stops_long_running_sidecar` 覆盖。

**设置项（`tauri-plugin-store` 的 `settings.json`，键名 2026-12-20 冻结）**

| 键 | 类型 | 默认 | 用途 | M2-C 后的归属 |
| :--- | :--- | :--- | :--- | :--- |
| `targets` | `string[]` | `["weibo.cn"]` | 目标列表（M2-A 只用第一个；M2-B 起全用） | **改由 `pingTargets.ts` + Rust 映射表提供**，此键仅作旧档兼容读入 |
| `count` | `number` | `4` | 每次 run 的发包次数 | 仅 run 路径（开发工具页）使用。**注意**：单次诊断页的表单默认值是前端常量（v0.19 起 **50** 包 / **200 ms**），与本键默认值无关——UI 不改写这几个键，旧档兼容逻辑也不受影响 |
| `size` | `number` | `32` | 载荷字节数 | 沿用，映射到 `MonitorConfig.size` |
| `timeout_ms` | `number` | `4000` | 单包超时 | 沿用，映射到 `MonitorConfig.timeout_ms` |
| `interval_ms` | `number` | `1000` | 发包间隔 | 沿用，映射到 `MonitorConfig.interval_ms` |
| `concurrency` | `number` | `4` | M2-B 生效；M2-A 恒按 1 处理 | **作废**（2026-12-21），不读不写 |
| `retention_days` | `number` | `90` | 自动清理保留天数 | 仅 run 路径 |
| `max_runs` | `number` | `1000` | 自动清理保留条数上限 | 仅 run 路径 |
| `auto_cleanup` | `boolean` | `true` | 是否在 run 结束后自动清理 | 仅 run 路径 |
| `minute_retention_days` | `number` | `30` | **新增**：分钟记录保留天数 | M2-C 主用 |
| `identity_mode` | `"auto" \| "manual"` | `"auto"` | **新增**：身份判定模式 | M2-C |
| `manual_identity` | `string \| null` | `null` | **新增**：手动指定身份时存值 | M2-C |

> 键名一旦冻结，读写两侧只能增键、不能改名；缺键一律取上表默认值（老档兼容），**不升** `settings.json` 版本号。

**构建期兜底（`build.rs`，2026-12-20 由 W2 落地，PM 认可）**

Tauri v2 有两个"干净检出就编不过"的坑，已在 `apps/desktop/src-tauri/build.rs` 里用**不污染仓库**的方式绕过，写进文档是为了避免下一个人当成 bug 改掉：

1. `bundle.externalBin` 指向 `binaries/netprobe-<triple>.exe`，但该目录被 `.gitignore` 忽略；`tauri-build` 在文件缺失时直接报 `resource path … doesn't exist`。→ 缺文件时 build.rs 用 `TAURI_CONFIG` 临时 merge-patch 把 `externalBin` 置 `null`（只影响本次构建与打包，`tauri.conf.json` 保持契约原样），并打印 `cargo:warning`。**要打真包时先跑 `scripts/build-sidecar.ps1` 并把产物拷成 `binaries/netprobe-x86_64-pc-windows-msvc.exe`。**
2. Windows 目标要求 exe 资源图标（默认 `icons/icon.ico`）。M2-A 不入库图标 → build.rs 在 `OUT_DIR` 生成 16×16 占位 ico 传给 `WindowsAttributes::window_icon_path`，正式图标留到 M2-B。

**`Cargo.lock` 入库**：`apps/desktop/src-tauri/Cargo.lock` 属应用 crate，**随仓库提交**（保证依赖树可复现）；`core/netprobe/go.sum` 同理。

**`max` 字段口径**：`RunSummary` **没有** `max_ms`（tech-spec 3.4 冻结字段集不含它）。UI 的 `max` 一律由前端从本轮收到的 `ticks` 里 `status == "ok"` 的 `rtt_ms` 现算，**不落库、不进 summary**；历史详情页同理从 `query_run_ticks` 的样本派生。要改这个口径必须先改 3.4 与 Schema。

**M2-A 显式不做**：多目标、`--concurrency`、导出 / 脱敏、主题切换、i18n、代码签名、自动更新。

### 3.2.2 常驻采集契约（M2-C，2026-12-21 新增，取代 3.2.1 的 M2-B 规划）

> 定位：M2-A 是"点一次、跑 N 包、留一条 run 记录"的**一次性探测**。产品定稿后（见 [`apps/desktop/docs/ui-spec.md`](../apps/desktop/docs/ui-spec.md)）改为**开机即常驻、每目标每 0.5 秒一包、按分钟聚合**。本节冻结这条路线的接口、表与进程模型；与 3.2.1 冲突处（`-t` 不传、逐包入库、并发恒 1、M2-B 加 `--concurrency`）**以本节为准**。
>
> **内核零改动**：本节全部落在 Rust 与前端。`core/netprobe` 已是"单目标 + `-t` 连续 + NDJSON"的合格形态，`cli.go` 的 `Parse` 本身就会拒绝多个 `--target`（返回 `PARAM_INVALID`「只支持单目标（A 档）」），这条约束由内核强制，不是靠调用方自觉。

**一、目标与进程模型（一个目标 = 一个进程）**

- N 个目标 = **N 个常驻、彼此不知情的 `netprobe` 进程**，由 Rust 逐个 spawn。内置 14 个目标；进程总数上限 **20**，超限拒绝。

固定命令行（每个进程只有 `<host>` 与 `<run_id>` 不同）：

```text
netprobe --target <host> --format ndjson --mode icmp -t --interval 500 -w 4000 -l 32 --run-id <uuid>
```

- `-t`：连续模式，间隔由进程内部 `--interval` 计时。**禁止**每包为每个目标重新 spawn（一天 170 万次、单次 10–30 ms，且触发杀软扫描）。
- `-w 4000`：单包超时**显式传**，不依赖内核默认值（内核默认也是 4000，合法 100–60000）。
- `--interval 500`：**M2-C v2（2026-12-21 晚）从 1000 收紧到 500**，见 ui-spec §4.5。内核默认值仍是 1000（3.1 不改），500 在合法区间 200–60000 内，只由 Rust 显式传。
- `--run-id`：**每个进程在其生命周期内固定一个 UUID**（Rust 生成），重启该进程时换新 UUID，便于日志区分；`TickEvent.run_id` 语义不变。
- **串行模型**：内核是"发一包 → 等结果 → 等 interval → 发下一包"，故周期 = RTT + interval。健康目标约 **115–120 包/分钟**；全超时目标约 **13 包/分钟**（4 s 超时 + 0.5 s 间隔）。**每分钟包数不是常数**，统计一律以实际 `sent` 为分母。
- 生命周期：登记 PID → 独立读该进程 stdout → 崩溃后按 1 s / 2 s / 5 s 退避重启，最多 3 次（仍失败标 `degraded`）→ 暂停/停止/退出时结束进程树（Windows Job Object 或 `taskkill /T`）→ 退出后**不得残留** `netprobe.exe`。
- 进程退出时可能输出的 `summary` **一律忽略**（那是半截数据的收尾输出）；统计只认 Rust 自己聚合的分钟记录。

**二、`MonitorConfig`（`start_monitor` 入参）**

```rust
pub struct MonitorConfig {
    pub targets: Vec<String>, // 纯 host 列表，"mi.cn" / "8.8.8.8"；不带 region、不带身份
    pub interval_ms: u32,     // 200..=60000，默认 500（v2：从 1000 收紧）
    pub timeout_ms: u32,      // 100..=60000，默认 4000
    pub size: u32,            // 0..=65500，默认 32
}
```

> **不要**把 `region` / `identity` 加进这里，也不要让一个进程带多个 host。分组与身份是应用层映射表（host → region）的事，只在落库、统计、渲染时挂上去。

**三、Tauri Command（13 个）**

| Command | 入参 | 返回 | 说明 |
| :--- | :--- | :--- | :--- |
| `start_monitor` | `config: MonitorConfig` | `Result<MonitorHandle, ProbeError>` | 建会话并按 `targets` 逐个 spawn；`MonitorHandle = { monitor_id, started_at, targets }` |
| `pause_monitor` | — | `Result<(), ProbeError>` | 结束全部进程但保留会话与内存数据；不写收尾行 |
| `resume_monitor` | — | `Result<(), ProbeError>` | 重新 spawn，从下一分钟开始计 |
| `stop_monitor` | — | `Result<(), ProbeError>` | 结束进程树、清会话；**当前未满一分钟的累计直接丢弃** |
| `set_monitor_targets` | `targets: Vec<String>` | `Result<(), ProbeError>` | 增量增删：只起/停受影响的进程，不重启整个会话 |
| `probe_round` | `hosts: Option<Vec<String>>`、`timeout_ms: Option<u32>` | `Result<Vec<RoundResult>, ProbeError>` | 身份判定/重测：对每个 host 并行起一次 `-n 1` 短命进程；`RoundResult = { host, sent, recv }`；**结果不进统计、不落 minute_records**。`hosts` 省略（或空）= 三组 14 个目标全测；`timeout_ms` 省略 = 4000（启动判定内部固定用 1500） |
| `get_identity` | — | `Result<IdentityVerdict, ProbeError>` | `IdentityVerdict = { identity, decided_at, evidence: IdentityEvidence, mode }`；`IdentityEvidence = { mainland_recv, mainland_total, overseas_recv, overseas_total, blocked_recv, blocked_total, hosts: Vec<HostProbe> }`，`HostProbe = { host, group: "mainland"\|"overseas"\|"blocked", sent, recv, rtt_ms: Option<f64> }`（**v2 新增 `hosts`**：逐目标明细，供设置页「查看日志」核对，顺序固定为境内 7 → 海外 3 → 受限 4）；从未判定时 `identity = null` |
| `recheck_identity` | — | `Result<IdentityVerdict, ProbeError>` | 重跑判定轮、落 `identity_state`、变化时写 `identity_changes` 并发 `identity:changed` |
| `get_monitor_state` | — | `Result<MonitorState, ProbeError>` | `MonitorState = { running, paused, started_at, targets, degraded }`；`targets: Vec<String>` 为当前采集目标（顺序即前端传入顺序），`degraded: Vec<DegradedTarget>` 为**当前处于降级态**的目标（重试 3 次仍崩溃 / 解析失败），`DegradedTarget = { host, reason: String, code: String }`（`code` 取自错误码表，`reason` 为内核 stderr 摘要，≤200 字节）；恢复后自动从 `degraded` 移除并再发一次 `monitor:state` |
| `query_window_stats` | `window: String`（`"1m"\|"10m"\|"30m"\|"24h"`）、`hosts: Option<Vec<String>>` | `Result<WindowStats, ProbeError>` | `WindowStats = { targets: Vec<TargetStat>, total: TargetStat }`；`hosts = None` → 会话全部目标；`hosts = Some(v)` → 只聚合 `v` 并把合并结果放进 `total`、`targets = []`（**方向级统计**用这个口子：多目标时按 tick 合并样本取分位，**不是**各目标分位取平均）。`TargetStat = { host, sent, recv, success_rate: Option<f64>, rtt_p50: Option<f64>, rtt_p95: Option<f64>, baseline_p95_ms: Option<f64>, timeout_runs: Option<TimeoutRuns>, consecutive_fail: u32, silent_ms: Option<u64> }`，`TimeoutRuns = { count: u32, max_len: u32 }`（窗口内"连续非 ok"的段数与最长段，供前端识别间歇性断连；**只对 `1m`/`10m`/`30m` 计算**，`24h` 返回 `None`——判定窗口恒为 10 分钟，24 小时不做断连判定）；`sent == 0` 时全部数值字段为 `None`（前端显示 `—`） |
| `query_timeline` | `host: String`、`window: String` | `Result<Vec<Bucket>, ProbeError>` | `Bucket = { t, rtt_p50, lost, sent }`；粒度 1s / 3s / 9s / 60s 由 window 决定 |
| `query_minute_records` | `host: String`、`from: i64`、`to: i64`、`limit: u32` | `Result<Vec<MinuteRecord>, ProbeError>` | 24h 健康条与时间机器快照 |
| `clear_all_history` | — | `Result<ClearAllResult, ProbeError>` | **v0.9 新增**：清空全部已采集数据——五张表 `minute_records` / `runs` / `ticks` / `targets` / `identity_changes` 一次事务内 `DELETE`，**并同步重置内存聚合**（锁 `MonitorCtx.agg` 后 `*agg = Aggregator::new()`），否则清库后 1 Hz 的 `query_window_stats` 仍从内存读回旧数字，用户会认为"没清干净"；**不删 `identity_state`**（一次性判定结论，不是统计）；不打断采集会话、不结束任何进程；返回 `ClearAllResult = { minute_records: u64, runs: u64, ticks: u64, targets: u64, identity_changes: u64 }`（各表实际删除行数，供前端写结果行）；与 `cleanup_history`（只按保留期/条数清 `runs`）**语义不同，不复用** |

- 旧的 5 个 Command（`start_probe` / `cancel_probe` / `query_runs` / `query_run_ticks` / `cleanup_history`）**不下线**，供开发工具页与回归使用；主界面不再调用。
- `pause_monitor` / `resume_monitor` 可视实现合成 `set_monitor_paused(paused: bool)`，功能等价。**v0.9 起两者都没有界面入口**：主界面「暂停」按钮已删（真机点击会让窗口卡住，连点变未响应），命令保留仅供排障与自动化测试调用，前端不得再 `invoke` 它们。

**三之二、判定归属：Rust 出数字，前端出结论（2026-12-21 定，采纳外部评审算法）**

- Rust 只提供**数字与基线**：`sent/recv/success_rate`、`rtt_p50/rtt_p95`、`baseline_p95_ms`、`timeout_runs`。不输出"轻度丢包 / 波动 / 不可达"这类结论。
- 前端负责**判定与文案**：丢包四档 + 样本门槛（n ≥ 100）、判定顺序仲裁、延迟修饰、间歇性断连、六状态枚举与全部中文文案。算法口径见 `apps/desktop/docs/ui-spec.md` **§5.8**。
- 理由：阈值全部是**待实测校准的初值**，放前端改一次不用重编 Rust；判定本身就是文案的一部分，与文案同处一地方便一起审。
- `baseline_p95_ms` 算法：取最近 24 小时的**分钟级 `rtt_p95`** 序列（即 `minute_records.rtt_p95`，最多 1440 点），再对序列取一次 P95（最近秩法）。**不保存 24 小时逐包数据**。有效点数 < 60 时返回 `None`（冷启动），前端只用兜底阈值。
- 方向级（中国方向 / 国际方向）统计一律走 `query_window_stats(window, Some(hosts))`，host → 方向的映射只存在于前端 `pingTargets.ts`，Rust 不认识"方向"这个概念。

**三之三、数据新鲜度字段（v0.11，2026-12-24，用户决定）**

断网 / 飞行模式下会出"界面仍显示 100%、结论仍写正常"的假象：单包探测失败会让 sidecar 退出或降级，之后**一个 tick 也不再产生**，而窗口统计只认"到达的 tick"，于是 10 分钟窗口里只剩断网前的成功样本，`success_rate` 恒为 1.0。为在上层兜住这条路径（**不改 `core/netprobe`**），`TargetStat` 追加两个只读字段：

- `consecutive_fail: u32` —— 该目标**最近连续失败**的包数：最近一包 ok 则为 `0`；无样本为 `0`。由聚合器在 `ingest` 时维护（无 rtt → `+1`，有 rtt → 清零）。
- `silent_ms: Option<u64>` —— 距**最近一次 tick** 的毫秒数；本次会话该目标从未出过包时为 `None`。由采集上下文 `MonitorCtx`（与会话同生命周期）在收到 tick 时按 host 记下 `last_tick_at`（`Mutex<HashMap<String, i64>>`），`query_window_stats` 用 `now - last_tick_at` 现算；采集未运行 / 无会话时一律 `None`。

规则：

- 两个字段**不落库、不进 `minute_records`**，只从内存读；`hosts = Some(..)` 的合并结果里，`total.consecutive_fail` 取各目标**最大值**，`total.silent_ms` 取**最小值**。
- **静默门槛是 6 秒，不是 1.5 秒**：`netprobe` 串行发包，一包超时要等满 `-w 4000` 才写出 tick，再叠加 500 ms 间隔，全超时状态下 tick 间隔约 4.5 s。判定用 `silent_ms > 6000`；改 `-w` 或 `--interval` 必须同步这个门槛。
- 用途（判定仍在前端，见 `apps/desktop/docs/ui-spec.md` §5.8.7）：目标级"连续失败 ≥ 3 包"或"静默 > 6 秒"→ 该目标显示**数据中断**；中国大陆方向出现 **≥ 3 个**这样的目标 → 方向级结论 **网络中断**（用户口径：3 个大陆站点同时连续 3 次超时/丢包即视为网络中断或不正常）。
- 这两个字段只解决"没有新包"的可观测性，**不代表真的发过那些包**：`sent/recv/success_rate` 仍是真实 tick 的累计，不允许伪造发包。所以"网络中断"期间百分比可能停在旧值——由前端在 `offline` 状态下**不展示百分比**，改为显示中断状态。

**三之四、断流自动重连（v0.12，2026-12-24，用户决定）**

断网（飞行模式 / 拔网线）时 `netprobe` 的第一包就返回 `StatusError`，内核按 `fatal(SIDECAR_CRASHED)` 立即退出；上层 `drain_stderr` 读到 `level=fatal` 就登记致命码，读线程退出后**跳过 1/2/5 秒三次退避直接 `degraded`**。结果：10 个采集进程在 0.5 秒内全灭，此后**一个 tick 也不再产生**。界面靠"静默"判据显示中断（这部分是对的），但网络恢复后也没有任何进程再去探测——状态永久停在「网络中断」，只能手动暂停/继续或重启应用。为补上"恢复"这条腿（**仍不改 `core/netprobe`**）：

- **进入断流态的条件**：采集会话运行中，会话内 `degraded` 目标 **≥ 3 个**，且其中**至少一个**的降级错误码属于 `SIDECAR_CRASHED` / `DNS_RESOLVE_FAILED` / `SIDECAR_SPAWN_FAILED`（即"可能是网络问题"）。判定只看会话内 `TargetEntry` 的降级标记，**不查 DB、不新增契约字段**；`ICMP_PRIVILEGE_REQUIRED` 这类权限/参数错误**不触发**（重试也没用）。副作用是"用户手动杀掉 ≥3 个 `netprobe`"也会被当成断流处理——它的结局就是一次自愈，网络通时 2 轮确认后自动回到采集，**不需要为此再加判据**。
- **断流态只保留一个恢复探测线程**（全局唯一，`MonitorRegistry` 持有）。主采集线程**不复活**已 `degraded` 的目标——保持"一次性网络故障不要把 10 个进程刷成死循环"的既有取舍。
- **探测节奏**：每 **3000 ms** 一轮；每轮依次探测 `8.8.8.8` 与 `223.5.5.5`，各跑一次 `-n 1 -w 2000`（`--format ndjson`）。**任一目标成功即记该轮成功**——只用 8.8.8.8 会在"境外被封、境内正常"的网络上一辈子恢复不了。
- **恢复确认**：**连续 2 轮成功**（约 3–6 秒）才判定网络已恢复；中间任意一轮失败把连续计数清零，继续 3 秒一轮。
- **恢复动作**：重新 spawn 全部目标线程（复用 `resume` 的 spawn 片段，但**不改 `paused`**、不清窗口统计、不动 `last_tick`），清掉所有 `degraded` 标记，发一次 `monitor:state`，探测线程自行退出。覆盖 `entries` 前先对旧条目 `stop_and_kill()`：真实断流下旧条目早已降级退出，但"只有 3 个目标断、其余 7 个还活着"时若不先杀，被覆盖的旧 `Arc<TargetEntry>` 会让那 7 个 `netprobe -t` 变成没人回收的孤儿进程。恢复后前端 1 Hz 查询自然读到新 tick，"网络中断"自动消失。
- **探测线程何时退出**：会话 `pause` / `stop` / 应用退出 → 立即停止；已确认恢复 → 自然退出。任何时刻最多 1 个恢复进程在跑。
- **探测流量不进任何统计**：不落 `ticks` / `minute_records`，不发 `monitor:tick` / `monitor:error`，不进 `Aggregator`，**也不更新 `MonitorCtx.last_tick`**（否则静默判据会被自己的健康检查喂活，界面永远不判中断）。
- **常量（初值，待实测校准）**：`RECOVERY_INTERVAL = 3s`、`RECOVERY_TIMEOUT_MS = 2000`、`RECOVERY_CONFIRM_ROUNDS = 2`、`RECOVERY_HOSTS = ["8.8.8.8", "223.5.5.5"]`、`RECOVERY_MIN_DEGRADED = 3`、`RECOVERY_ELIGIBLE_CODES = ["SIDECAR_CRASHED", "DNS_RESOLVE_FAILED", "SIDECAR_SPAWN_FAILED"]`。探测命令行与常驻采集同形（`--mode icmp --format ndjson -n 1 -w 2000 -l 32 --run-id recovery-<uuid>-<host>`），落单次 `-n 1` 进程、**不常驻**。
- **前端提示**：断流期间橙色条追加"正在自动重连…"（纯文案，不新增契约字段），口径见 `apps/desktop/docs/ui-spec.md` §5.8.9。

**四、事件（4 个新增，`probe:*` 保留）**

| 事件 | 载荷 | 时机 |
| :--- | :--- | :--- |
| `monitor:tick` | `TickEvent`（字段不变） | 每个进程每包一行，境内 20 条/s、全球 26 条/s（`--interval 500`） |
| `monitor:minute` | `MinuteRecord` | 每分钟收口后，每个有数据的目标 1 条 |
| `monitor:state` | `MonitorState` | 起/停/单目标降级（v0.9 起界面无暂停入口，`paused` 字段仅为兼容保留） |
| `identity:changed` | `IdentityVerdict` | 身份落库后发生变化时 |

- `probe:tick` / `probe:summary` / `probe:error` 继续承载 run 路径与**所有错误**；`ProbeError` 结构不变，新会话不另造错误事件。

**五、SQLite（`user_version` 1 → 2 → 3；只加表 / 只加列，不改旧列）**

- `1 → 2`（R3 已落地）：新增 `targets` / `minute_records` / `identity_state` / `identity_changes` 四表。
- `2 → 3`（v2 新增）：`identity_state` 加一列 `evidence_json TEXT`（存整个 `IdentityEvidence` 的 JSON，含 `hosts` 逐目标明细），旧库 `ALTER TABLE ... ADD COLUMN` 后该列为 `NULL`，读取时视为"这次判定没有逐目标日志"，前端显示解释文案而不是空表。

```sql
CREATE TABLE IF NOT EXISTS targets (
  host          TEXT PRIMARY KEY,
  display_name  TEXT,
  region        TEXT NOT NULL CHECK (region IN ('mainland','overseas','blocked')),
  first_seen_at INTEGER NOT NULL,   -- epoch ms
  last_seen_at  INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS minute_records (
  host            TEXT    NOT NULL,
  minute_start    INTEGER NOT NULL,   -- 该分钟对齐起点，epoch ms，整分钟
  first_packet_at INTEGER NOT NULL,   -- 该分钟第一包实际发出时间，epoch ms
  sent            INTEGER NOT NULL CHECK (sent > 0),
  recv            INTEGER NOT NULL CHECK (recv >= 0 AND recv <= sent),
  success_rate    REAL    NOT NULL CHECK (success_rate >= 0.0 AND success_rate <= 1.0),
  rtt_min         REAL,
  rtt_avg         REAL,
  rtt_p95         REAL,
  identity        TEXT    NOT NULL,   -- 该分钟所属采集会话的身份快照，落库时由 Rust 补写，内核不产出
  PRIMARY KEY (host, minute_start)
);
CREATE INDEX IF NOT EXISTS idx_minute_start ON minute_records(minute_start DESC);

CREATE TABLE IF NOT EXISTS identity_state (
  id             INTEGER PRIMARY KEY CHECK (id = 1),   -- 单行表
  identity       TEXT NOT NULL,        -- 内部值用 mainland / global，展示文案由前端映射
  decided_at     INTEGER NOT NULL,
  mainland_recv  INTEGER NOT NULL, mainland_total INTEGER NOT NULL,
  overseas_recv  INTEGER NOT NULL, overseas_total INTEGER NOT NULL,
  blocked_recv   INTEGER NOT NULL, blocked_total  INTEGER NOT NULL,
  mode           TEXT NOT NULL DEFAULT 'auto' CHECK (mode IN ('auto','manual')),
  evidence_json  TEXT                  -- v3 新增：整个 IdentityEvidence（含 hosts 逐目标明细）的 JSON；旧库行为 NULL
);

CREATE TABLE IF NOT EXISTS identity_changes (
  id           INTEGER PRIMARY KEY AUTOINCREMENT,
  changed_at   INTEGER NOT NULL,
  from_identity TEXT,                  -- 首次判定为 NULL
  to_identity  TEXT NOT NULL,
  evidence_json TEXT NOT NULL          -- 该次判定的三组回包数
);
```

- **`sent == 0` 的分钟不写行**（一个包都没发：刚启动、暂停、进程重启中）。缺测用"缺行"表达，不写 `success_rate = 0` 的假数据。
- `success_rate` **必须等于** `recv / sent`，存原值不四舍五入（`CHECK` 只挡区间，等值由写入路径保证）。
- 写入时机：进入下一分钟后 1 秒内，**该分钟所有目标的行一个事务批量提交**；未满一分钟的数据在暂停（仅排障路径）/ 停止 / 退出 / 单进程重启时**直接丢弃**，不写收尾行。**v0.9 起界面不提供暂停**，正常使用只会有"停止 / 退出"两种丢弃场景。
- 跨分钟窗口（10 分钟 / 30 分钟 / 24 小时）**一律 `Σrecv / Σsent` 重算**，不得平均各分钟的 `success_rate`（每分钟包数不等）。
- `runs` / `ticks` 表保留（迁移到 v2 不动它们），但常驻会话**不写**这两张表；逐包只在内存环形缓冲（每目标 1800 条 ≈ 30 分钟）。
- 清理：`minute_records` 按 `minute_retention_days`（默认 30）删除，启动后与每 24 小时各一次，失败不阻断主流程，报 `DB_WRITE_FAILED`。

**六、身份判定（只做一次，应用层）**

**按顺序求值，第一条命中即返回**（v0.7）：

| 顺序 | 条件 | 结果（`identity`） | 展示 |
| :--- | :--- | :--- | :--- |
| 1 | 大陆组 ≤ 3 / 7（`mainland_total == 0` 或 `mainland_recv < 4`） | `null`（待定） | 网络环境待定 |
| 2 | 大陆组中「`recv == 0`」或「`rtt_ms >= 140.0`」的目标数 ≥ **2** | `global` | 全球畅通（= 中国境外网络） |
| 3 | 受限组一个都没测（`blocked_total == 0`） | `null`（待定） | 网络环境待定 |
| 4 | 受限组 = 4 / 4（**全通**） | `global` | 全球畅通 |
| 5 | 其余（受限组 ≤ 3 / 4） | `mainland` | 中国境内畅通 |

- **v0.7「境外特征」判据（2026-12-22，用户决定）**：`MAINLAND_BAD_MIN = 2`、`MAINLAND_SLOW_RTT_MS = 140.0`。逐目标计数，`recv == 0`（超时）与 `rtt_ms >= 140.0`（慢）各记 1 个异常，同一目标不重复计；`recv > 0` 但 `rtt_ms == None` 视为**不异常**（无法证明慢）。140 ms 的取法：大陆内部互 ping 常态 10–60 ms，跨境 150–350 ms，取常态上沿作保守下限。该规则需要 `evidence.hosts` 的单包 RTT；只传部分 host 的调用同样按可用证据计算。
- **为什么第 1 条优先于第 2 条**：大陆组只回 3 个时无法区分"境外"与"本地线路坏了 / ICMP 被安全软件整体拦截"；此时判 `global` 会把受限组 4 个进程也拉起来，得到一整栏红色。要求 `mainland_recv >= 4` 后，第 2 条只会命中"线路大体可用、但有几处明显够不到"的场景。

- **受限组目标（v0.6 / ui-spec v0.11）**：`google.com`、`youtube.com`、`x.com`、`chatgpt.com` 共 4 个。原 `meta.com` 已移除——它在大陆实测常可达（244 ms），当"大陆应不可达"的反向探针不可靠。
- **v2 判定收紧（2026-12-21 晚，用户决定）**：受限组必须 **4/4 全通**才判 `global`，只要有一个不通就判 `mainland`；原来"1/3 通 → 待定"的灰区**取消**。理由见 ui-spec §6.2：单个受限目标"通"多半是污染解析或半通，判成待定会让界面长期停在灰区且不采集受限组，用户反而没有可用口径。大陆组 4/7 门槛保留，仅作"本地线路是否可信"的卫生检查。
- **两个"证据不足"边界仍然是 `null`**（不硬判）：① 大陆组 `≤ 3/7`；② **受限组一个都没测**（`blocked_total == 0`，例如调用方只传了大陆组的 host 给 `probe_round`）。启动判定永远测全 14 个目标，走不到第 ② 条；它只保护"部分目标重测"这条口子。
- 判定必须**逐目标留证据**：`probe_round` 已返回每个 host 的 `{host, sent, recv}`，`identity.rs` 需把它们连同 `group`、单包 `rtt_ms` 一起放进 `evidence.hosts` 并随 `evidence_json` 落库，否则设置页「查看日志」（ui-spec §6.6）没有数据可显示。旧库 `evidence_json IS NULL` 时 `hosts` 返回空数组，前端自行提示。

- **身份快照的落地细节（R5 实现）**：身份可能在会话建立**之前**就判定完成（启动即判），因此 Rust 侧把最近一次身份存在模块级缓存里，`start_monitor` 建会话时从缓存取初值，`set_identity_snapshot` 同时更新缓存与当前会话 —— 否则第一分钟的 `minute_records.identity` 会永远是 `pending`。
- 判定轮固定 `-n 1 -w 1500`，14 个并行、只错开 20 ms；**结果不写 `minute_records`**，只写 `identity_state`（变化时追加 `identity_changes`）。
- 只在启动时判定一次；重测由用户触发（`recheck_identity`）或"应达组连续 10 分钟全丢包"时提示。`identity_mode = "manual"` 时以 `manual_identity` 为准，判定只作展示。
- `blocked` 组只对 `global` 身份采集；`mainland` / 待定时不采集、不下发进程。

**六之二、托盘与窗口生命周期（v0.8 新增）**

> 一句话：**窗口可以关，进程不能死**。关窗只隐藏，采集照跑；只有托盘菜单的「退出」会走真正的退出路径。

| 事件 | 行为 | 实现要点 |
| :--- | :--- | :--- |
| `WindowEvent::CloseRequested` | **隐藏窗口**，不退出 | `api.prevent_close()` + `window.hide()`；**绝不**在这里调 `sidecar::shutdown_all()` / `monitor::shutdown_all()`（旧实现会顺手杀采集） |
| 托盘左键（单击 / 双击） | 显示主窗口并置前 | `TrayIconEvent::Click{button:Left}` → `show()` + `unminimize()` + `set_focus()`；菜单**不**在左键弹出（`show_menu_on_left_click(false)`） |
| 托盘右键 | 弹出菜单 | 菜单两项：`show_hide`、`quit`。**v0.10 起 `show_hide` 的文案随可见性改字**：窗口可见 → 「隐藏主窗口」，窗口隐藏 → 「显示主窗口」（v0.8 的"固定文案「显示 / 隐藏主窗口」"作废）。要求：① 菜单项句柄长期持有（`MenuItem` 存进 `Mutex<Option<…>>` 或等价结构）；② 每次 `hide()` / `show()` 之后调一次同步函数；③ 同步函数**只读 `window.is_visible()`**，读不到按"隐藏"处理；④ 建菜单时先同步一次兜底 |
| 菜单 `show_hide` | 按当前 `is_visible()` 取反 | 隐藏走 `hide()`，显示走 `show()+set_focus()` |
| 菜单 `quit` | **唯一真退出**，且**先消失再收尾** | 点击后**同一个回调里按序**：① `get_webview_window("main")` → `hide()`；② `tray_by_id("nqc-tray")` 对应的托盘 → `set_visible(false)`（图标立刻从通知区消失，不等事件循环）；③ 再 `app.exit(0)`。真正的清理仍在 `RunEvent::ExitRequested` / `Exit`（`sidecar::shutdown_all()` + `monitor::shutdown_all()`），**这两步都要保持幂等、可重复调用**。原因：清理是同步的（杀 10 个目标进程树 + 关库，实测 1–2 秒），会阻塞事件循环，用户看到「点了退出却卡住」 |
| 悬停提示 | 首帧设一次，之后每 5 s 刷新 | 后台线程，`tray.set_tooltip(Some(text))`；文本由 `tray_tip::tooltip_text(&db)` 产出。**建托盘时不设 tooltip**：Windows 会把"创建时那条"与"刷新那条"同时记在托盘项上（真机 UIA 读到的 Name 是两条拼接），悬停会看到启动瞬间的旧值 |

**悬停提示的数据来源**（与主界面 1 分钟窗口同口径，不另算一套）：

```text
中国大陆  = window_stats(Window::M1, Some(identity::MAINLAND_HOSTS), db).total
国际      = window_stats(Window::M1, Some(intl_hosts), db).total
intl_hosts = identity::OVERSEAS_HOSTS                        // 境内 / 待定身份
           = identity::OVERSEAS_HOSTS + identity::BLOCKED_HOSTS   // 全球畅通身份
```

- `success_rate == None` → 写 `—`（禁止写 `0%`）；`rtt_p50 == None` → 写 `—`；
- 成功率保留一位小数，延迟取整；
- 该函数**只读**，不写库、不发事件，可在任意线程调用；
- 托盘提示拿不到数据（DB 未就绪 / 采集未启动）时退化为 `中国大陆 — ｜ 国际 —`，并在文本末尾补状态词（`未启动` / `已暂停`）。**v0.9 起界面无法暂停**，`已暂停` 后缀实际不可达，保留仅为排障。

**隐藏期间不发事件（v0.8 收口）**：窗口隐藏后 `AppHandle::emit` 一律失败（`failed to send message to the webview`），旧实现在真机上 20 秒刷 305 行 stderr。因此 `monitor::AppEmitter` 的四个 emit（`tick` / `minute` / `error` / `state`）**先判主窗口 `is_visible()`，不可见就静默返回**，不写日志；读不到可见性时按"可见"处理，不因读失败而丢事件。丢掉的 tick 不需要补：前端 `useMonitorData` 有 1 Hz 窗口统计查询 + 30 s 判定查询，重新显示后一轮内自愈。

**图标资源**：`src-tauri/icons-master/app-icon.png` 是唯一母版（1024×1024），`src-tauri/icons/**` 全部由 CLI 生成并提交；改图标只改母版再重跑命令，不手改派生文件。

**七、错误码复用（不新增码）**

| 场景 | `code` | 说明 |
| :--- | :--- | :--- |
| 某个进程 spawn 失败 | `SIDECAR_SPAWN_FAILED` | 标该目标 `degraded`，其他目标继续 |
| 进程运行期异常退出 | `SIDECAR_CRASHED`（`recoverable = true`） | 触发退避重启；3 次后停止重试 |
| 已有会话在跑又调 `start_monitor` | `RUN_BUSY` | **语义更新**：从"并发上限 1 的 run"改为"已有监控会话" |
| 进程数超上限 20 | `PARAM_INVALID` | Rust 侧直接拒绝，`message` 给出当前目标数与上限 |
| 落库失败 / 库不可写 | `DB_WRITE_FAILED` / `DB_NOT_WRITABLE` | 与 run 路径一致 |
| 单个目标解析失败 | `DNS_RESOLVE_FAILED` | 该目标整行标"域名解析失败"，不参与统计 |

> 本节**不新增错误码**，因此 `error-codes.md` / 3.5 / `contract.ts` 的码集合不变；`RUN_BUSY` 的中文文案可放宽为「已有体检在进行」。

**八、与 3.4 冻结类型的关系**

- `TickEvent` / `RunSummary` / `HopEvent` / `ProbeError` **一个字段都不改**，NDJSON Schema 与 `schema_version = 1` 保持原样。
- 新增的 `MonitorConfig` / `MinuteRecord` / `IdentityVerdict` / `WindowStats` / `RoundResult` 是**应用层类型**，只镜像在 `contract.rs` 与 `services/contract.ts`，**不进 NDJSON Schema**（它们从不出现在 stdout）。
- `MinuteRecord` 字段即第五节表的列名（`success_rate` 为 `f64`，`rtt_*` 为 `Option<f64>`）。

**九、`sidecar.rs` 门面变更**

现有 3 个函数（`start_run` / `cancel_run` / 探活）保持不变；新增一个**进程登记表**模块（建议同文件内 `MonitorRegistry`）：

| 能力 | 契约 |
| :--- | :--- |
| `start_monitor(config)` | 逐个 spawn、登记 `host → (pid, run_id, child, stdout task)`；任一失败不影响其他 |
| `stop_all()` / `pause()` / `resume()` | 结束或重建全部进程树；幂等 |
| `set_targets(hosts)` | 差集起停，已在跑的不动 |
| 崩溃处理 | 每条读任务结束即判定是否需重启；退避 1/2/5 s，最多 3 次 |
| 退出钩子 | 应用退出时 `stop_all()` + Job Object 兜底，保证无残留 |

> 3.2 里"并发上限固定 1"的约束**仅对 run 路径有效**；monitor 路径的并发上限是"进程数 ≤ 20"。

### 3.3 前端 UI、图表与持久化（`apps/desktop/src` + `src-tauri/src/db.rs`）

- **UI 技术栈（2026-12-19 定稿，2026-12-21 校正）**：React + Vite + TypeScript + Tailwind CSS，构建严谨、专业的网络诊断工具界面。**不引 shadcn CLI**——早期写的是"Tailwind + shadcn/ui"，但 shadcn 需要交互式初始化、CI/无头环境不可用，实际落地为 `src/components/ui/` 手写最小集（Button / Card / Input / Table / Badge），与 3.2.1「工程与依赖」一致。
- **实时图表（2026-12-19 定稿，2026-12-21 晚修订）**：固定使用 `uPlot`，在 React 侧统一封装（`components/charts/LatencyChart.tsx`），全应用共用同一封装；超时/丢包以断线或标记点呈现，不填 `0 ms`；批量 flush / `requestAnimationFrame` 节流控制重绘频率。**单次诊断页（`ProbePage`）的 x 轴用全局包序号而不是"窗口内下标"**（否则第 201 包起整条曲线会重排，见 ui-spec §7.1），并支持跟随最新 / 拖动平移 / 滚轮缩放 / 双击复位；常驻采集页仍用固定滑动窗口。历史与统计页在当前阶段不引入第二套图库（如 Lightweight Charts、ECharts）；如后续确有需要，按第 7 节“最小契约”流程先更新本文与 3.4 类型，再引入依赖。
- **配置存储（`tauri-plugin-store`）**（2026-12-19 MVP 收敛，2026-12-21 随 M2-C 调整）：设置项以 3.2.1「设置项」表的**最后一列为准**——常驻采集用 `minute_retention_days` / `identity_mode` / `manual_identity` + 沿用 `interval_ms` / `timeout_ms` / `size`；run 路径的 `count` / `retention_days` / `max_runs` / `auto_cleanup` 保留但只服务开发工具页；`concurrency` **作废**。IP 脱敏开关随导出功能一起后置到 v0.2，MVP 不提供。
- **历史存储（2026-12-19 定稿）**：由 Rust 侧 `src-tauri/src/db.rs` 统一负责，依赖 `rusqlite` 并启用 `bundled` 特性（SQLite 随应用编译，免系统依赖）；承担建表迁移、批量事务写入、语义化查询、按天数/条数清理与 DB 文件管理。数据库文件优先置于 Tauri `app_data_dir`（首次运行创建父目录），初始化失败时做可写性探测并向用户提示与回退，不做无提示 `expect()` 崩溃；按 `run_id`、`created_at`、`target` 建索引（主键 `(run_id, target)`），MVP 支持列表分页与单次详情；历史对比为后续版本（见 `docs/backlog.md`）。
- **常驻采集的存储（2026-12-21 补充）**：`runs` / `ticks` 是 run 路径的表；常驻采集写 **3.2.2 第五节的 `minute_records` / `targets` / `identity_state` / `identity_changes`**，`user_version` 由 1 升到 2。两条路径共用同一个 `history.db` 与同一个 `db.rs`，但**互不写对方的表**。逐包数据不落库，只在 Rust 内存里保留最近 30 分钟（每目标 1800 条）。
- **自动清理默认策略（2026-12-19 补充）**：默认**开启**，保留最近 **90 天或最多 1000 条** run 记录（先到者为准）；设置页可改天数 / 条数或关闭；清理在每次 run 结束后的空闲时机执行，失败不阻断主流程，仅上报 `DB_WRITE_FAILED` 类可恢复错误。
- **前端数据访问边界**：前端不直接打开 SQLite、不持有任意 SQL，只调用 Rust 暴露的语义化 Command（MVP：`query_runs`、`query_run_ticks`、`cleanup_history`）；`export_run` 与 JSON/CSV 导出为**后续版本（v0.2）**，届时一并启用 dialog / fs 插件、npm 包与 capabilities 权限并补回脱敏开关。

### 3.4 冻结的核心类型（写 `db.rs` / `sidecar.rs` 前先冻结）

- **先行规则（2026-12-19 评审补充）**：在让 AI 生成 `db.rs`、`sidecar.rs` 与 Go 输出代码之前，先冻结下列 4 个跨层类型——`RunSummary`、`TickEvent`、`HopEvent`、`ProbeError`——作为唯一契约；`shared/protocol/ndjson.schema.json` 由本节派生，Rust 侧在 `src-tauri/src/contract.rs` 以 `serde` 结构体镜像，TS 类型放在 `apps/desktop/src/services/contract.ts`。任何字段名、类型、枚举或可空性变更，都必须先改本节与 Schema，再改实现，禁止在生成代码时临时增删字段。
- **落地状态（2026-12-19）**：上述 5 个文件已生成——`ndjson.schema.json`（draft 2020-12）、`error-codes.md`、`contract.rs`、`services/contract.ts`、`samples/*.ndjson`。已执行的校验：Schema 为合法 JSON 且经 Ajv（2020-12 严格模式）编译通过；6 条样例行全部通过；10 条反向用例（超时填 `0`、ok 填 `null`、缺必填字段、多出未冻结字段、非法枚举、`failed` 无 `error`、`completed` 带 `error`、`loss_rate` 越界等）全部被拒绝；错误码表与 `contract.ts` 的码集合一致（2026-12-19 为 11 个；2026-12-20 R3 新增 `ICMP_PRIVILEGE_REQUIRED` 后为 **12 个**，`error-codes.md` / `tech-spec` 3.5 / `contract.ts` 三处已对齐）；`contract.ts` 经 `tsc --strict` 通过（并做了“写错码 → 报错 → 回滚”的反向验证）。`contract.rs` 已于 2026-12-20 在独立 crate（`serde` derive + `serde_json`）中编译通过，`cargo test` 的 5 个单测（tick 往返、超时序列化为 `null`、failed 汇总带 error、本地错误无 run 上下文、错标签/未知字段被拒）全绿；M2 建好 `src-tauri` 骨架后需在工程内复跑一次。
- **通用约定**：NDJSON 每行一个事件，以 `type` 判别（`tick` / `hop` / `summary` / `error`）；`schema_version` 当前固定 `1`——**生产者（Go CLI）必须每行都带，位置紧跟 `type` 之后**（与 `shared/protocol/samples/*.ndjson` 逐字节一致），**消费者（Rust / TS）按可选字段解析**，缺省视为 `1`，以兼容历史行；`timestamp` 统一为 **Unix epoch 毫秒（UTC，number）**，SQLite 以 `INTEGER` 存储；`run_id` 为字符串 UUID，由 Rust 在 `start_run` 时生成并经 `--run-id` 注入，Go 在每行事件中原样回带；所有 RTT 字段单位为毫秒（`number | null`），超时 / 不可达必须为 `null`，**禁止用 `0` 填充**。

```ts
/** 探测协议；MVP 只产出 icmp，tcp / udp 为后续版本预留值（trace 的逐跳数据将来走 HopEvent，其 protocol 记录底层发包协议） */
type ProbeProtocol = "icmp" | "tcp" | "udp";

/** 单次采样 / 单跳的探测状态（M1 落 Schema 时枚举只允许扩展，不删改已有值） */
type ProbeStatus = "ok" | "timeout" | "unreachable" | "error";

/** 1) 单次探测采样 —— NDJSON type:"tick"，经 probe:tick 转发，批量写入时序表 */
interface TickEvent {
  type: "tick";
  run_id: string;
  timestamp: number; // Unix epoch ms（UTC）
  target: string; // 目标域名或 IP，与 Go 收到的输入保持一致
  protocol: ProbeProtocol;
  status: ProbeStatus;
  rtt_ms: number | null; // status !== "ok" 时必须为 null
  ttl: number | null; // 仅 icmp（含 trace 路径）有意义；tcp / udp 普通探测恒为 null
}

/** 2) 路由跳数明细 —— NDJSON type:"hop"，经 probe:hop 转发，供路由表渲染；MVP 不产出（Trace 后续版本启用） */
interface HopEvent {
  type: "hop";
  run_id: string;
  timestamp: number;
  target: string;
  protocol: ProbeProtocol; // trace 底层发包协议（icmp / udp）；与 tick 的 protocol 同枚举
  hop: number; // 跳序号，从 1 开始
  ip: string | null; // 超时跳无响应 IP 时为 null
  status: ProbeStatus;
  rtt_ms: number | null; // 超时跳为 null，禁止填 0
  asn: string | null; // 预留字段：MVP 恒为 null（允许 Go 缺省该键）
  geo: GeoInfo | null; // 预留字段：MVP 恒为 null（允许缺省）；启用富化前不冻结其子结构
}

/**
 * 3) 单目标汇总 / 历史记录核心行
 * Go 发 type:"summary"；Rust 补充 run 身份、时间戳与权威终态后落库并返回前端。
 * 粒度（2026-12-19 补充）：一行 = 一个 (run_id, target)，SQLite 主键为复合键 (run_id, target)，run 级信息不单独建表。
 *   一次 run 有 N 个目标、正常结束时落 N 行；run 被取消/中止时，已产生采样的目标落真实汇总
 *   （status 取 Rust 权威终态），未开始或未完成的目标**不落行**，避免伪造样本统计；前端以已落行 + probe:run-finished 收尾。
 * 注意：type 仅用于 NDJSON / 事件判别，落 SQLite 时无需为其建列。
 */
interface RunSummary {
  type: "summary";
  run_id: string;
  target: string;
  protocol: ProbeProtocol;
  status: "completed" | "cancelled" | "aborted" | "failed"; // Rust 权威终态；Go summary 到达时记为 completed
  created_at: number; // Unix epoch ms：落库时间，历史列表排序与自动清理字段
  started_at: number | null; // 该目标首次采样时间；无采样为 null
  finished_at: number | null; // 汇总生成 / run 终态时间
  min_ms: number | null; // 仅统计 status = "ok" 的样本
  avg_ms: number | null; // ok 样本的算术平均
  p95_ms: number | null; // ok 样本 RTT 的最近秩法（nearest-rank）第 95 百分位；ok 样本数为 0 时为 null
  loss_rate: number; // 0..1（0.125 = 12.5%）；分母为 samples_sent；samples_sent = 0 时记 0，前端以 samples_sent = 0 展示“无样本”而非 100% 丢包
  samples_sent: number; // 发包数（由 Go summary 提供）
  samples_recv: number; // 收包数（由 Go summary 提供）
  error: ProbeError | null; // status = "failed" 时填写
}

/** 4) 标准化错误 —— NDJSON type:"error"，经 probe:error 转发；Rust 本地错误经 Command 返回同一结构（见下方“错误出口约定”） */
interface ProbeError {
  type: "error";
  run_id: string | null; // Sidecar 启动前的错误允许为 null
  timestamp: number;
  target: string | null; // 与具体目标无关的全局错误为 null
  code: string; // 稳定机器码（如 SIDECAR_SPAWN_FAILED / ICMP_INIT_FAILED / TARGET_INVALID），前端按 code 映射中文文案
  message: string; // 技术细节，仅用于日志与“详情”，不作为正式 UI 文案契约
  recoverable: boolean;
}

/** geo 仅为占位预留；MVP 不实现，启用离线 / 在线富化时另走决策并先冻结子结构 */
type GeoInfo = Record<string, unknown>;
```

- **错误出口约定（2026-12-19 补充）**：请求-响应型本地错误（启动失败、参数校验、落库失败）由对应 Tauri Command 直接返回 `Err(ProbeError)`，不再额外发事件；运行期异步错误（Sidecar 崩溃、流解析失败、整 run 超时兜底）经 `probe:error` 事件发送，并以 `probe:run-finished`（`status = "failed"`）收尾。前端必须同时处理这两条路径，且同一错误不重复弹窗。
- **落库与 Command 边界**：`db.rs` 的写入 / 查询函数只接受和返回上述类型（或其明确的行映射结构）；列表类 Command 统一返回分页结构（如 `{ items: RunSummary[]; total: number }`）。前端 `services/` 不得再定义与上述字段冲突的同名类型；`RunSummary` 同时作为历史列表、详情头部以及 v0.2 导出的结构来源，高频 `TickEvent` 走批量事务写入，不逐行单条提交。
- **已确认的契约细节（2026-12-19 定稿）**：① `timestamp` 取 epoch 毫秒（SQLite 存 `INTEGER`），不使用 RFC3339 字符串；② `run_id` 由 Rust 在 `start_run` 时生成并经 `--run-id` 注入，Go 在每行事件中原样回带；单独调试运行时该参数可省略，由 Go 自动生成 UUID（见 3.1）。二者均属冻结约定，如需变更按第 7 节流程先改本节与 Schema。

### 3.4.1 RTT 精度与 `*_ms` 换算口径（2026-12-20 补，R1 实测后定稿）

- **取值来源（`status = "ok"` 才有 RTT）**：优先用 Windows `IcmpSendEcho` 回填的 `RoundTripTime`（整毫秒）；**本机实测 loopback 该值恒为 0**，此时回退本地 `QueryPerformanceCounter` 计时（亚毫秒，实测 0.19–0.6 ms），若仍为 0 再回退 `time.Since`。三条路径都属“本地测量”，不区分来源字段。
- **统计层保留精确值**：Go `internal/stats` 的 `min / avg / max / p95` 一律按 `time.Duration`（纳秒）精确计算，**不做毫秒截断**。原因（2026-12-20 实测）：逐样本毫秒截断会让 `avg < min`（2 个 1.6 ms 样本 → `min=1.6ms, avg=1ms`），亚毫秒是本机 loopback 的常态，不能留这个洞。
- **毫秒换算只在输出层做**：`rtt_ms` / `min_ms` / `avg_ms` / `p95_ms` 都是 `number`，**允许小数**，保留 3 位（`round(ms * 1000) / 1000`）。
- **text 模式仿 `ping.exe`**：`time=<n>ms` 为整数毫秒（四舍五入），`0 < rtt < 1 ms` 显示 `time<1ms`；汇总行 `Minimum / Average / Maximum` 也是整数毫秒。
- **`ttl` 未知一律 `null`**：只有 `status = "ok"` 且确实取到值时才填整数；取不到（timeout / unreachable / 未回填）填 `null`，**禁止用 0 占位**。Schema 允许 0 是为了兼容旧数据，不是允许实现填 0。

### 3.5 错误码表（`ProbeError.code` 唯一出处，2026-12-19 补充）

`shared/protocol/error-codes.md` 由本节派生，不另行定义新码。新增或改名必须先改本节，再改 Schema、Go / Rust 实现与前端文案映射。

| `code` | 产生层 | `recoverable` | 触发场景 | 前端文案要点 |
| :--- | :--- | :--- | :--- | :--- |
| `PARAM_INVALID` | Go | 否 | CLI 参数缺失 / 越界 | 探测参数不合法 |
| `TARGET_INVALID` | Go | 否 | 目标域名/IP 非法 | 目标地址格式错误 |
| `DNS_RESOLVE_FAILED` | Go | 是 | 域名解析失败 | 无法解析目标域名 |
| `ICMP_INIT_FAILED` | Go | 否 | 系统 ICMP 调用初始化失败（网络栈异常 / 被安全软件拦截） | 无法初始化网络探测 |
| `ICMP_PRIVILEGE_REQUIRED` | Go | 否 | 当前用户无权创建 ICMP 套接字（Linux：ping socket 被 `net.ipv4.ping_group_range` 禁用且 raw socket 也无权；macOS：一律需 root） | 需要更高权限才能探测 |
| `SIDECAR_SPAWN_FAILED` | Rust | 否 | 子进程启动失败（路径 / 权限 / 杀软） | 探测内核未能启动 |
| `SIDECAR_CRASHED` | Rust | 是 | 运行期进程异常退出（非取消） | 探测内核异常退出 |
| `STREAM_PARSE_FAILED` | Rust | 是 | stdout 出现非法 NDJSON 行 | 探测数据解析失败 |
| `RUN_TIMEOUT` | Rust | 是 | 超过 Rust 侧兜底时长后强杀（正常到点结束不产生此码） | 探测超时已中止 |
| `RUN_BUSY` | Rust | 是 | run 路径：已有 run 在跑（并发上限 1）；monitor 路径：**已有监控会话**（见 3.2.2 第七节） | 已有体检正在进行 |
| `DB_NOT_WRITABLE` | Rust | 是 | `app_data_dir` 不可写且回退失败 | 历史记录无法保存 |
| `DB_WRITE_FAILED` | Rust | 是 | 落库事务失败 | 历史记录写入失败 |

> 约定：单包超时属于**正常测量结果**（`status = "timeout"`），不产生 `ProbeError`；只有测量无法进行或流程中断才发 `error`。导出相关错误码（`EXPORT_FAILED`）随 v0.2 导出功能再补入本表。

## 4. 平台兼容性与权限边界（MVP：Windows）

| 平台 | 打包形态 | 重点关注项 |
| :--- | :--- | :--- |
| **Windows x64（MVP）** | NSIS 安装包 + `netprobe-*.exe` | 防火墙 / 杀软拦截、SmartScreen（未签名阶段的提示）、代码签名（正式发布前补齐）、非管理员运行 |
| **macOS** | 后续版本（DMG / App Bundle） | 不在 MVP 范围，见 `docs/backlog.md` |
| **Linux (Ubuntu / Debian)** | 后续版本（DEB / AppImage） | 不在 MVP 范围，见 `docs/backlog.md` |

- **平台基线（2026-12-19 MVP 收敛）**：GUI 仅承诺 **Windows 10 1803 及以上 x64**（需 WebView2 运行时），且要求**非管理员权限可完整运行**（ICMP 走系统 `IcmpSendEcho`，不依赖 raw socket）。macOS 12+ / Ubuntu 22.04+ 的桌面打包基线在启用对应平台时再复核。
- **非 Windows 现状（2026-12-20，R3 已落地）**：`core/netprobe` 的 ICMP 实现已扩到三平台（`icmp_windows.go` / `icmp_linux.go` / `icmp_darwin.go`，其余平台仍为 `icmp_other.go` stub）。**Linux / macOS 现在既能编译也能真探测**，口径如下：
  - **Windows**：`IcmpSendEcho`，免管理员（不变）。
  - **Linux**：优先 `SOCK_DGRAM`+`IPPROTO_ICMP`（ping socket，免 root，取决于 `net.ipv4.ping_group_range`）；不可用时退到 `SOCK_RAW`（需 root 或 `CAP_NET_RAW`）；两者都无权 → `ICMP_PRIVILEGE_REQUIRED` + 退出码 3，`message` 必须给出可执行建议。实测：WSL2（`ping_group_range=1 0`）root 走 raw 通；放开 range 后非 root 走 dgram 也通（loopback 3/3、`weibo.cn` 3/3 TTL=53）。
  - **macOS**：ICMP 一律需要 root（系统自带 `ping` 即 setuid root），因此 macOS 上**"免管理员"承诺不成立**，无权时报 `ICMP_PRIVILEGE_REQUIRED`。桌面端（B 档）在 macOS 上如何获取该权限（特权助手 / 引导用户手动授权）属 B 档议题，不在本档解决。**macOS 目前只验证到交叉编译（arm64/amd64），无实机运行记录。**
  - 非 Windows 的 TTL 取值：dgram 路径读 `IP_RECVTTL` 控制消息，raw 路径读 IP 头第 8 字节；拿不到一律填 `0`（= 未知），不得臆造。
  - 权限判别顺序固定：先 `errors.Is(err, probe.ErrPrivilegeRequired)`（→ `ICMP_PRIVILEGE_REQUIRED`），再 `ErrInitFailed`（→ `ICMP_INIT_FAILED`），两者退出码都是 3。
  - 桌面端打包（NSIS/DMG/DEB）与平台基线复核仍属 backlog「macOS / Linux」条目。

## 5. 安全、隐私与评审关注点

- **供应链安全**：Sidecar 二进制纳入 CI 校验（SHA-256），避免运行时从不受信任来源动态下载脚本。
- **默认隐私保护（2026-12-19 MVP 收敛）**：MVP 全程本地运行，不上传目标、IP 与探测结果，也不生成分享链接；JSON/CSV 导出与 IP 脱敏随 v0.2 一起提供，届时导出 / 分享**默认脱敏**，覆盖目标 IP、本机公网 IP 与全部 hop IP。
- **ASN / 归属边界（2026-12-19 定稿）**：MVP 不接入离线 ASN/Geo 库，也不调用在线 IP 归属查询；`hop` 事件（Trace 后续版本）仅输出 IP / RTT 等测量事实，Schema 预留可选 `asn` / `geo` 字段但保持缺省/空值。未来若启用归属富化，优先本地离线库、默认关闭，并按第 7 节流程先更新本文契约（字段与隐私文案）再实现。
- **合规与开源声明**：若引入第三方探测库或参考脚本片段，需逐一核对 `LICENSE` 并在“关于”页保留声明。

## 6. 建议分阶段里程碑（MVP 收敛版）

1. **M1（契约与 Ping 内核）**：3.4 的 4 个核心类型字段已冻结，契约文件已于 2026-12-19 落地（见 3.4「落地状态」）。剩余工作：实现 `netprobe` 的**单目标 ICMP Ping**（Windows `IcmpSendEcho`，非管理员可用），CLI 支持 `-n` / `-t` / `-w` / `-l` / `--interval` / `--format text|ndjson`，text 输出仿 `ping.exe`、ndjson 输出 `tick` / `summary` / `error`，`RunSummary` 统计（min/avg/max/p95/丢包）与单测、反向验证。**验收以命令行手测清单为准**（见 `docs/mvp-scope.md` 6.1）。
2. **M2（桌面端 MVP）**：打通 Tauri Sidecar 流式事件（单 run、取消回收）、实时探测页与 `uPlot` 延迟图表、`rusqlite` 历史列表 / 详情、设置页与自动清理；前端经语义化 Command 访问。（**2026-12-21 注**：M2-A 骨架已落地；产品形态改为常驻采集，M2-B 中"多目标 + `--concurrency`"已作废，改走下面的 M2-C，契约见 3.2.2。）

   **M2-C 分五步，每步可单独验收：**
   1. **脚手架就位**：把内核产物放到 `src-tauri/binaries/netprobe-x86_64-pc-windows-msvc.exe`，用 `tauri dev` 端到端跑通一次 run 路径（起窗口 → 探测 → 事件 → 落库 → 历史可见），并修掉首包竞态与切 tab 卸载两个已知缺陷；
   2. **进程管理器**：`MonitorRegistry` 管 N 个单目标进程（起 / 停 / 暂停（仅排障）/ 重启 / 整树回收），含"退出后无残留 `netprobe.exe`"的自动化验收；
   3. **聚合与落库**：内存环形缓冲（30 分钟）+ 分钟收口写 `minute_records` + `query_window_stats`（1m / 10m / 30m）；
   4. **新主界面**：环形结论 + 目标列表 + 时间窗切换（替换 `ProbePage`，旧页留作开发工具）；
   5. **身份与全天视图**：`probe_round` 判定 + 动态目标集 + 24 小时健康条 + 时间机器浮层。
3. **M3（Windows 交付）**：NSIS 打包与 CI 校验（含 Sidecar 注入与 SHA-256）、进程回收压测、非管理员与防火墙/杀软场景验收、内测交底；代码签名列入发布前事项。

## 7. 文档与决策流程约定（最小契约）

- **唯一事实源（2026-12-19 评审补充，现行规则）**：本文 `docs/tech-spec.md` 是项目唯一的最终技术契约——系统架构、目录结构、NDJSON 字段与冻结类型（3.4）、Rust 模块门面（3.2）、决策定稿结论与里程碑均直接维护在本文。后续小决策（选型、字段、函数边界、流程微调等）**不再**按点拆成 `2_*.md`、`3_*.md`、`4_*.md` 等分散 ADR，由开发者 / AI 直接更新本文对应章节（涉及对外概览时同步根 `README.md`），避免多份纪要口径漂移、增加 AI 读取与冲突校对成本。
- **变更与废弃标注**：本文的更新直接在对应条目用“（YYYY-MM-DD 定稿 / 补充）”行内标注；早期背景纪要已移出仓库（见文档头部说明），不再维护第二份纪要。原规划中的 `docs/adr/` 暂不创建；未来若需要带评审、状态流转的正式 ADR 流程，再另行约定它与本目录的边界。
- **MVP 范围为上位约束（2026-12-19 补充）**：本文任何字段、模块与里程碑都不得超出 [`docs/mvp-scope.md`](mvp-scope.md) 的 MVP 基线；移出项统一登记在 [`docs/backlog.md`](backlog.md)，不在正文里留“已废弃但仍在描述”的内容。
- **改契约时的自查清单（2026-12-19 补充）**：① 动 3.4 字段 / 枚举 / 3.5 错误码 → 同步 `shared/protocol/ndjson.schema.json`、`shared/protocol/error-codes.md`、`contract.rs` 与 `services/` 下的 TS 类型；② 动技术栈或目录结构 → 同步根 `README.md` 的「仓库结构」、`docs/development.md` 与 `apps/desktop/README.md` 的「技术栈」；③ 动里程碑或阶段状态 → 同步 README 的「能做什么 / 快速开始」与 `docs/mvp-scope.md` 的阶段说明；④ 动功能范围 → 同步 `docs/mvp-scope.md` 与 `docs/backlog.md`。
