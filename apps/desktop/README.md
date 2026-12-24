# 桌面端实现说明（`apps/desktop`）

> 定位：本文是**桌面端的落地索引与现状快照**——目录职责、运行时链路、前端可见的接口面、易错口径、已知未做。
> **契约口径以 [`docs/tech-spec.md`](../../docs/tech-spec.md) 为唯一事实源**（§3.2 Rust 层 / §3.2.2 常驻采集契约 / §3.3 前端与持久化 / §3.4 冻结类型 / §3.5 错误码）；**界面显示什么、数字怎么算、什么时候说哪句话**见 [`docs/ui-spec.md`](docs/ui-spec.md)。与这两份冲突时，实现细节看本文，产品口径看 ui-spec，契约一律回 tech-spec。
>
> 快照时间：**2026-12-24** · 对应 **v1.0.0**（三页全部接通：常驻监测 / 单次诊断 / 设置；历史回放页已按用户决定删除）
> 相邻文档：[`core/netprobe/README.md`](../../core/netprobe/README.md)（探测内核）、[`docs/mvp-scope.md`](../../docs/mvp-scope.md) §6.2（桌面端验收清单）、[`release-notes/release-notes.md`](../../release-notes/release-notes.md)（打包与产物）
>
> 返回：[仓库总览](../../README.md) · [开发指南](../../docs/development.md) · [界面口径](docs/ui-spec.md)

---

## 0. 三分钟跑起来

```powershell
# 前置：内核产物必须就位（binaries\ 不入库，缺了真跑探测会失败）
powershell -File ..\..\scripts\build-sidecar.ps1
Copy-Item ..\..\core\netprobe\bin\netprobe.exe `
          src-tauri\binaries\netprobe-x86_64-pc-windows-msvc.exe

npm install
npm run tauri dev     # 同时起 Vite(1420) 与桌面窗口
```

前置工具链（Node 22+ / Rust stable / WebView2 / MSVC Build Tools / Go 1.27+）与全部门禁命令见 [开发指南](../../docs/development.md)；本文第 8 节是同一套命令的补充说明与坑位。

---

## 1. 技术栈

| 层 | 选型 | 约束 |
| :--- | :--- | :--- |
| 框架 | React 19 + TypeScript 5 | `tsc --noEmit` 是门禁，编译不过不进构建 |
| 构建 | Vite 7 | 开发端口固定 **1420**、`strictPort: true`（不静默换端口） |
| 样式 | Tailwind CSS v4 | 用 `@tailwindcss/vite` + `@import "tailwindcss"`，**不建** `tailwind.config.js`；主题靠 CSS 变量令牌（§7） |
| 组件 | 手写最小集 `components/ui` | **不用** shadcn CLI（交互式初始化，CI / 无头环境不可用） |
| 图表 | recharts 3 | 只有两处封装：`RttChart`（单次诊断曲线）、`BucketChart`（详情页 24h 桶图）；uPlot 已于 v0.12 移除 |
| 图标 | lucide-react | 仅图标，不引整套设计系统 |
| 桥接 | `@tauri-apps/api` v2 + `@tauri-apps/plugin-store` | 前端只用 `invoke` + `listen`；`plugin-store` 已在 `lib.rs` 注册，前端**目前零引用** |
| 桌面壳 | Tauri v2（Rust） | 依赖冻结在 tech-spec §3.2.1：`tauri`（`tray-icon`）、`rusqlite`（bundled）、`serde`、`serde_json`、`uuid`、`thiserror` |

**刻意不用**：react-router（三个 tab 用内部状态）、Redux / 状态库、i18n、CSS-in-JS。

---

## 2. 目录与职责

```text
apps/desktop/
├── index.html                      # #root 挂载点 + 启动占位页（boot-splash，样式内联，见 ui-spec §8.3）
├── package.json                    # dev / build / typecheck / tauri / judge:selftest
├── vite.config.ts                  # react + tailwindcss 插件，端口 1420 strictPort
├── tsconfig.json / tsconfig.node.json
├── docs/ui-spec.md                 # 界面与交互口径（§5.8 判定、§8.3 启动占位页、§8.4 启动热身）
├── src/
│   ├── main.tsx                    # createRoot + StrictMode，摘掉 boot-splash
│   ├── App.tsx                     # 三个 tab（监测 / 单次诊断 / 设置），单次诊断的 run 状态上提到这里
│   ├── styles.css                  # @import "tailwindcss" + 亮/暗双主题令牌（:root / .dark）
│   ├── lib/theme.ts                # nqc.theme 持久化 → <html class="dark">
│   ├── services/                   # 前端唯一的 invoke / listen 出口，页面不得直接 invoke
│   │   ├── contract.ts             # 冻结类型的 TS 镜像（前端唯一出处）+ 错误码文案
│   │   ├── monitor.ts              # 常驻监测 Command 封装 + 4 条事件订阅（tick / minute / state / identity）
│   │   ├── probe.ts                # 单次诊断 2 个 Command + 4 条 probe 事件
│   │   ├── judge.ts                # §5.8 判定内核（丢包四档 + 延迟修饰，纯函数）
│   │   ├── judge.selftest.ts       # 判定的 58 条自测用例（npm run judge:selftest）
│   │   ├── identity.ts             # 身份门槛常量（140 ms / ≥2）+ 大陆组异常计数
│   │   ├── warmup.ts               # 启动热身 3 秒：模块级时间戳、warmupRemainingMs、whenWarmupDone
│   │   ├── history.ts              # query_runs / query_run_ticks / cleanup_history（回放页已删，**当前无调用点**）
│   │   └── historyAdmin.ts         # clear_all_history（设置页「清除所有历史统计信息」）
│   ├── hooks/
│   │   ├── useMonitorData.ts       # 主界面数据中枢：tick 合并 / 1 Hz 统计 / 30 s 判定 / 60 s 健康条 / 3 s 热身
│   │   ├── useProbeRun.ts          # 单次诊断的 run 状态机（上提到 App，切 tab 不断订阅）
│   │   └── useEnvWarmup.ts         # 热身进度读数（只读 warmup.ts 的时间戳，自身不记状态）
│   ├── components/
│   │   ├── monitor/                # Ring（环形成功率）/ TargetRow / HealthBar / verdict（语气与文案）/ EnvWarmupOverlay
│   │   ├── charts/                 # RttChart（曲线：跟随右侧、拖动缩放、null 断线）/ BucketChart（桶图）
│   │   ├── ui/                     # Button / Card / Input / Table / Badge（手写最小集）
│   │   └── ThemeToggle.tsx
│   ├── data/pingTargets.ts         # 三组共 14 个目标 + 两个方向的元数据（目标清单唯一出处）
│   └── pages/                      # MonitorPage / ProbePage / SettingsPage / TargetDetail（弹窗）
└── src-tauri/                      # Rust 层
    ├── src/
    │   ├── lib.rs                  # 装配插件、初始化数据库、托盘、窗口显示门控（12 s 兜底）、退出回收
    │   ├── commands.rs             # 18 个 Command 的薄壳（参数校验后转给 monitor / probe / identity / db）
    │   ├── monitor.rs              # 常驻采集：进程登记、stdout 解析、内存聚合、跨分钟落库、断流自愈
    │   ├── sidecar.rs              # spawn / 杀进程树 / NDJSON 行解析 / hide_console（子进程不许弹黑窗）
    │   ├── identity.rs             # 启动时 14 个短命探测进程 → 中国境内 / 全球畅通
    │   ├── aggregate.rs            # 内存聚合器：逐包统计 + 分钟结算
    │   ├── db.rs                   # SQLite（app_data_dir/history.db）、建表、清理、查询
    │   ├── tray.rs / tray_tip.rs   # 托盘菜单与两行悬停提示
    │   └── contract.rs             # 冻结类型的 Rust 镜像 + 错误码
    ├── capabilities/default.json   # 只给 core:default + store:default（不开 shell / fs / dialog）
    ├── binaries/                   # 运行时 sidecar 存放处（.gitignore，本地产物）
    └── tauri.conf.json             # 主窗口 visible:false，页面就绪才 show（见 ui-spec §8.3）
```

前端文件的实际状态（不是"计划"）：所有页面与组件都已接业务；唯一"写好没接界面"的是 `services/history.ts`，唯一"注册了没使用"的是 `plugin-store` 与 `pause_monitor` / `resume_monitor`。

---

## 3. 运行时链路

### 3.1 启动

```text
Rust setup：db::init（建表 + 清过期分钟记录）→ identity::bootstrap（后台线程，14 个短命探测）
            → tray::init → 12 s 兜底线程（页面迟迟不就绪就强制显示）
页面加载完成（PageLoadEvent::Finished）→ show() + set_focus() → tray 菜单文案同步
前端 boot：等热身结束（3 s）→ get_identity → get_monitor_state
            ├─ 已有会话（窗口从托盘重开）：只对齐目标集
            └─ 没有会话：start_monitor({ targets, interval 500, timeout 4000, size 32 })
```

**热身这 3 秒不建会话**（ui-spec §8.4）：这期间只有身份判定那一轮试探在跑，包不进统计、不落库、不参与判定；遮罩显示「正在检测网络环境」，结束后自动进主界面。

### 3.2 常驻监测（主路径）

```text
每个目标一个 netprobe -t 进程（境内身份 10 个，全球身份 14 个）
   │ stdout 逐行 NDJSON（tick）
   ▼
monitor.rs  解析 → Aggregator 逐包统计 → emit monitor:tick（每包）
   │          跨分钟结算 → 写 minute_records → emit monitor:minute
   │          进程崩溃 / 全部 degraded → emit monitor:state
   ▼
前端  1 Hz   query_window_stats（当前展示窗口 + 两个方向合并）
      30 s   query_window_stats("10m")：判定专用，结论不许跟着每包抖
      60 s   query_minute_records：24 h 健康条
```

### 3.3 单次诊断

```text
ProbePage 表单 → start_probe → spawn netprobe --format ndjson ...
   │ stdout NDJSON → probe:tick / probe:summary / probe:error
   ▼
前端 追加 tick（内存上限 5000，曲线只取末 200 点）→ 进程退出 → probe:run-finished（唯一终态出口）
```

首次切到「单次诊断」会自动开跑一轮（默认 `mi.cn` / 50 包 / 200 ms / 4000 ms / 32 B），本次运行内只自动一次；之后由按钮控制。切 tab 不打断：run 状态与订阅在 `App` 层，由 `useProbeRun` 持有。

### 3.4 断流自愈

全部目标 `degraded` 后，采集线程收敛为**一个**恢复探测线程：每 3 秒用 `-n 1 -w 2000` 打 `8.8.8.8` / `223.5.5.5`（任一成功算该轮成功），连续 2 轮成功即重新 spawn 全部目标。探测包不进统计，也不更新 `last_tick`（否则静默判据会被自己喂活）。

---

## 4. 前端可见的接口面

18 个 Command 全部注册在 `lib.rs`，前端一律经 `services/` 调用：

| 分组 | Command | 前端封装 |
| :--- | :--- | :--- |
| 单次诊断 | `start_probe`、`cancel_probe` | `probe.ts` |
| 常驻监测 | `start_monitor`、`stop_monitor`、`set_monitor_targets`、`get_monitor_state` | `monitor.ts` |
| 常驻查询 | `query_window_stats`、`query_timeline`、`query_minute_records` | `monitor.ts` |
| 身份 | `get_identity`、`recheck_identity`、`probe_round`（设置页「查看日志」的逐目标明细） | `monitor.ts` |
| 历史 | `query_runs`、`query_run_ticks`、`cleanup_history`（**无调用点**）、`clear_all_history` | `history.ts` / `historyAdmin.ts` |
| 排障 | `pause_monitor`、`resume_monitor`（**无界面入口**，主界面「暂停」按钮已按用户决定删除） | 无 |

8 条事件（名字与载荷冻结）：

| 事件 | 载荷 | 前端处理 |
| :--- | :--- | :--- |
| `monitor:tick` | `TickEvent` | 只更新"刚刚"闪烁与行内迷你条，不触发统计查询 |
| `monitor:minute` | `MinuteRecord` | 更新底部「最近结算」 |
| `monitor:state` | `MonitorState` | 会话运行状态、`degraded` 名单 |
| `identity:changed` | `IdentityVerdict` | 身份徽标 + 目标集联动 |
| `probe:tick` / `probe:summary` / `probe:error` | `TickEvent` / `RunSummary` / `ProbeError` | 曲线、统计、错误提示 |
| `probe:run-finished` | `{ run_id, status }` | **唯一终态出口**：解订阅、徽标收尾 |

前端**只碰 Command 与事件**：不拿 PID、不发信号、不开 SQLite、不持 SQL。

---

## 5. 关键口径与易错点

- **类型唯一出处**：`services/contract.ts`（TS）/ `src-tauri/src/contract.rs`（Rust）/ `shared/protocol/ndjson.schema.json`（Schema）。组件里不得再声明同名或近似类型；改字段先改 tech-spec §3.4。
- **`null` 不是 `0`**：`status !== "ok"` 时 `rtt_ms` / `ttl` 必须为 `null`，图表靠断线表达超时，任何路径都不许拿 0 顶替。
- **时间一律 epoch 毫秒**（`timestamp` / `created_at` / `started_at` / `finished_at`），不是 ISO 字符串。
- **超时口径**：常驻采集显式 4000 ms，身份 / 恢复探测用 1500–2000 ms，不要靠"省略参数吃默认值"。内核是串行模型（发一包 → 等结果 → 等间隔），全超时目标每分钟只有约 12 包、健康目标约 58–60 包，`sent` 天生不是定值。
- **分钟记录**：进入下一分钟时结算一次写入、之后不可变；`success_rate === recv / sent`，`sent === 0` 的分钟**不写行**（缺测靠缺行表达，不写 0）。跨分钟窗口（10 分钟 / 30 分钟 / 24 小时）一律回到 `Σrecv / Σsent` 重算，**不要平均各分钟的 `success_rate`**。
- **`success_rate` ≠ `loss_rate`**：前者 1 = 全收（应用层、库表字段），后者 1 = 全丢（内核 `RunSummary` 的冻结字段，单次 run 口径），别互相换算着用。
- **判定在前端、数字在 Rust**：`services/judge.ts` 是唯一判定实现，窗口固定最近 10 分钟（与界面选的展示窗口无关）；延迟阈值 = `min(方向兜底, max(基线 P95 × 1.3, 60 ms))`，**P50 判偏高**；抖动 = `P95 > 50 ms 且 P95 / P50 ≥ 2.5`。口径见 ui-spec §5.8，改阈值要同步设置页「网络判断规则」卡片。
- **网络中断**：目标级「连续失败 ≥3 包 或 静默 >6 秒」→ 数据中断；方向级「≥3 个目标中断」→ 中断，此时百分比位置改报故障名（`—` / 「中断」），绝不显示 100%。
- **身份**：大陆组 7 个目标里 ≥2 个「超时或 RTT ≥ 140 ms」→ 全球畅通（`global`），否则境内；敏感组 4 个站点只在 `global` 下采集。
- **启动热身**：前 3 秒不建会话（见 §3.1），不要为了"让图表早点有数"把 `whenWarmupDone()` 去掉或改成并行。
- **子进程一律隐藏控制台**：所有 `Command::new` 都要过 `sidecar::hide_console`，否则 GUI 主程序会为每个孩子弹一个黑窗（`release-notes/release-notes.md` §6.6）。

---

## 6. 页面

| 页面 | 组成 | 数据来源 |
| :--- | :--- | :--- |
| `MonitorPage`（监测） | 顶栏（身份徽标 + 运行时长 + 四时间窗）+ 左右两栏（环形成功率 / 一句话结论 / 三个小指标 / 逐目标行 / 24 h 健康条） | `useMonitorData` |
| `TargetDetail`（行点开） | 四个窗口统计（同一目标不同口径）、24 h 时间轴（桶图 + 健康条 + 分钟记录表，点一格展开那一分钟，表限高约 5 行） | `query_window_stats` / `query_timeline` / `query_minute_records` |
| `ProbePage`（单次诊断） | 参数表单 + RTT 曲线（跟随右侧、拖动 / 滚轮缩放 / 双击复位）+ 统计 | `useProbeRun` |
| `SettingsPage`（设置） | 网络身份（重测 + 逐目标证据）、网络判断规则（阈值说明）、监测目标清单、本地数据（清除历史，二次确认） | `get_identity` / `recheck_identity` / `clear_all_history` |

`MonitorPage` 顶上那 3 秒由 `EnvWarmupOverlay` 盖住（只盖内容区，tab 与主题切换照常可用）。

---

## 7. 样式与主题

- **令牌制**：`styles.css` 用 CSS 变量定义 `--background / --foreground / --card / --muted / --border / --primary / --accent / --success / --warning / --destructive / --chart-*`，再经 `@theme inline` 映射成 Tailwind 色（`bg-background`、`text-muted-foreground`、`border-border`…）。**加颜色一律加令牌**，不要在组件里写 `#xxxxxx`。
- **亮 / 暗**：默认亮色，`<html class="dark">` 切换；主题偏好存在 `localStorage["nqc.theme"]`，`index.html` 里有同步脚本先上色再渲染（防闪白）。
- **选中态**：导航 tab 与时间窗 chips 选中时用实底 `bg-primary` + `text-primary-foreground` + `font-semibold`（`bg-accent` 对比度不够，v0.18 已改）。
- **语气与文案**：状态色只在 `components/monitor/verdict.tsx` 映射，别在页面里另造一套。
- 图表高度由父级弹性容器决定（`flex-1 min-h-0` + `ResponsiveContainer` 100% × 100%）。

---

## 8. 本地开发与门禁

在 `apps/desktop` 下：

```powershell
npm install
npm run typecheck    # tsc --noEmit
npm run judge:selftest   # 判定内核 58 条用例
npm run build        # typecheck + vite build，产物 dist/（已 gitignore）
npm run tauri dev    # 同时起 Vite(1420) 与 Tauri 窗口
```

Rust 层在 `src-tauri` 下：`cargo check --all-targets` 与 `cargo test`（95 个用例）。出安装包见 [`release-notes/release-notes.md`](../../release-notes/release-notes.md)。

坑位：

1. **sidecar 必须在位**：`tauri dev` 前把内核产物复制为 `src-tauri\binaries\netprobe-x86_64-pc-windows-msvc.exe`（该目录不入库）。
2. `build.rs` 在缺文件时会临时把 `externalBin` 置空并打 `cargo:warning`：所以 `cargo check` 不需要 exe，但真跑探测必须要——看到这条 warning 不是 bug。
3. 需要 WebView2 运行时；1420 端口被占用会直接启动失败（`strictPort`），不会自动换端口。
4. 打包前先杀掉正在跑的桌面端与 10–14 个 `netprobe` 进程，否则 release 目录里的 exe 被占用会写不进去。

---

## 9. 改代码前请先看这几条

1. **契约变更顺序**：tech-spec §3.4 → `ndjson.schema.json` → `contract.ts` / `contract.rs` → 实现。反向改会被 Schema 校验和 Rust 单测挡住。
2. **数据只走语义化 Command**：前端不打开 SQLite、不持任意 SQL。
3. **依赖不越表**：`package.json` / `Cargo.toml` 的清单冻结在 tech-spec §3.2.1，新增前先改文档。
4. **能力不越界**：`capabilities/default.json` 只给 `core:default` + `store:default`，不开 shell / fs / dialog。
5. **一处校验**：参数范围由 Go 内核校验，Rust 只挡空目标，前端不做重复的范围拦截（UI 的 min/max 只作提示）。
6. **内核只认一个主机名**：一次调用一个 `--target`；网络身份、目标分组、健康评分都是应用层业务，不下发给 `netprobe`，也不进 `TickEvent` / `RunSummary`。内核自己会拒绝多目标（`PARAM_INVALID`），"14 个目标"只能是 14 次调用。
7. **不要为了"每秒一次"去 spawn 进程**：一次 spawn 10–30 ms，还会触发杀软扫描。正确做法是 `-t` 常驻 + `--interval`，让节奏留在进程内部。

---

## 10. 已知未做

- 代码签名、自动更新（`tauri-plugin-updater`）、CI 流水线（`.github/workflows/`）都还没有；发布产物靠本机手动打包。
- 设置页只做展示与清理：`settings.json` 的键已在 tech-spec 冻结，但前端尚未读写（`plugin-store` 零引用），所以"保留天数 / 条数"目前不可在界面里改，走默认值（90 天 / 1000 条）。
- 历史回放页已删；`services/history.ts` 三个 Command 保留但无界面。
- `pause_monitor` / `resume_monitor` 无界面入口（真机上点「暂停」会卡住窗口），仅作排障与自动化用。
- `RUN_TIMEOUT` 错误码有文案没有产生点（后端还没做 run 级总时长上限）。
