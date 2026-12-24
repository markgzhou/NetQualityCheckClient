# MVP 范围基线（mvp-scope）

- **状态**：**v1.2**（2026-12-20 调整；v1.1 于 2026-12-20、v1.0 于 2026-12-19 人工确认）
- **本次调整摘要**：MVP-B 再切一层——**M2-A = 单目标垂直切片**（第 1、2、5、6、7、8 条），**M2-B = 多目标与交付**（第 3、4 条 + `--concurrency` 内核改动 + NSIS 安装包）。切分与技术契约见 `docs/tech-spec.md` §3.2.1。
- **定位**：产品范围基线。`docs/tech-spec.md` 的功能细节不得超出本文件；本文件不定义字段级实现，字段以 tech-spec 3.4 为准。
- **变更规则**：调整范围先改本文件，再改 tech-spec，最后才允许写代码或派卡；移出项登记在 [`backlog.md`](backlog.md)。

---

## 1. 一句话定义

MVP = 面向非技术用户的 **Windows 桌面 Ping 体检工具**，分两档交付：

- **MVP-A（M1，当前唯一交付目标）**：`netprobe` 命令行**单目标** ping，能力对齐 Windows `ping.exe` 的基础集（次数、连续、载荷大小、单包超时），输出逐包结果与结束统计。先把“ping 测得准、跑得稳”做扎实。
- **MVP-B（M2–M3）**：Tauri 桌面端——多目标并行 ping、实时延迟 / 丢包图表、本地历史回看；探测一律复用 MVP-A 的内核，不另写一套。

两档合计仍是原来的 MVP 范围，只是把“内核先能用”提到前面验收。

---

## 2. 范围矩阵

| 能力 | 档位 | 取舍 / 验收口径 |
| :--- | :--- | :--- |
| 平台 | **A** | **探测内核三平台可运行**：Windows x64（10 1803+，免管理员）/ Linux（x86_64、arm64；优先免 root 的 ping socket，系统禁用时退 raw socket 需 root 或 `CAP_NET_RAW`）/ macOS（Intel、Apple Silicon；ICMP 需 root）。**桌面端 GUI 仍仅 Windows**（安装包属 B 档） |
| 目标输入 | **A** | URL / 域名 / IPv4；`https://example.com/a`、`example.com`、`8.8.8.8` 都能 ping |
| 探测协议 | **A** | 仅 ICMP Echo。Windows 走 `IcmpSendEcho`（不依赖 raw socket）；Linux / macOS 走 BSD 套接字（权限口径见下行） |
| 目标数量 | **A** | **单目标**；传多个目标 → `PARAM_INVALID`，多目标随 B 档启用 |
| 次数与连续 | **A** | `-n` 次数默认 **4**（1–10000）；`-t` 连续直到 `Ctrl+C`，中断后仍打印统计 |
| 单包超时 | **A** | `-w` 默认 **4000 ms**（100–60000，对齐 Windows ping） |
| 载荷大小 | **A** | `-l` 默认 **32** 字节（0–65500） |
| 发包间隔 | **A** | `--interval` 默认 1000 ms（200–60000）；`-n` 多次与 `-t` 连续时生效 |
| 输出 | **A** | 默认 `--format text`（仿 `ping.exe`：逐包行 + 统计）；`--format ndjson` 输出 tech-spec 3.4 事件供 Tauri / 自动化 |
| 统计 | **A** | 发包 / 收包 / 丢包率 / min / avg / p95，与 `RunSummary` 字段一致；text 模式打印 min/avg/max 与丢包（`max` 只在前端文本输出里派生，**不属 summary 字段**，见 tech-spec §3.2.1「max 字段口径」） |
| 退出码 | **A** | `0` 正常（含 100% 丢包）/ `1` 目标解析失败或其他 / `2` 参数非法 / `3` ICMP 初始化失败或**权限不足**（`ICMP_INIT_FAILED` / `ICMP_PRIVILEGE_REQUIRED`） |
| 多目标 + 并发 | **B** | 多目标（建议上限 50）、`--concurrency` 默认 4（1–16） |
| 实时图表 | **B** | `uPlot` 滑动窗口 200 点；超时断线或标记，不填 0 ms |
| 历史 | **B** | SQLite 落库 + 列表 + 详情；重启后仍在，详情可回看逐包 |
| 自动清理 | **B** | 默认开启（90 天 / 1000 条） |
| 设置项 | **B** | 目标列表、间隔、单包超时、并发、保留策略 |
| 安装包 | **B** | NSIS 安装包，内测不签名 |

---

## 3. 已确认的实现口径（2026-12-19，人工拍板）

| # | 问题 | 结论 | 连带影响 |
| :--- | :--- | :--- | :--- |
| 1 | ICMP 实现路径 | **Windows `IcmpSendEcho`（iphlpapi）**，非管理员可用，不走 raw socket | 错误码移除 `RAW_SOCKET_DENIED`、新增 `ICMP_INIT_FAILED`；`fallback` 模块 MVP 不需要 |
| 2 | 探测次数模式（2026-12-20 改） | **`-n` 次数（默认 4）+ `-t` 连续**；取消原来的“定时长自动结束” | tech-spec 3.1 删除 `--duration`；`-t` 由 `Ctrl+C` 结束并打印统计，run 终态 `cancelled`；`-n` 跑完为 `completed` |
| 3 | 多目标与并发（B 档） | 多目标，`--concurrency` 默认 **4**、范围 **1–16**；A 档单目标不使用该参数 | M2 起启用；A 档传入未定义参数按 `PARAM_INVALID` 处理；上限待压测复核 |
| 4 | 安装形态 | **NSIS 安装包**，内测阶段不签名（接受 SmartScreen 提示） | 签名列入发布前事项（backlog） |
| 5 | IPv6 | **MVP 不支持** | 输入 IPv6 时按 `TARGET_INVALID` 给出明确提示 |
| 6 | 输出格式（2026-12-20 新增） | 默认 `text`（仿 `ping.exe` 逐包 + 统计）；`--format ndjson` 输出 tech-spec 3.4 事件 | tech-spec 3.1 写明两种模式的 stdout 分工；Tauri 启动时固定传 `--format ndjson` |
| 7 | 载荷大小（2026-12-20 新增） | `-l` 默认 **32** 字节，范围 0–65500 | 只影响 echo 载荷与 text 输出；NDJSON 事件**不新增字段**，避免改契约 |
| 8 | 单包超时默认值（2026-12-20 改） | `-w` 默认 **4000 ms**（原 1000），范围 100–60000 | 对齐 Windows ping 行为；tech-spec 3.1 参数表同步 |

---

## 4. 明确移出 MVP

TCP 握手探测、Traceroute、UDP 收发、macOS / Linux、三端 CI、代码签名、JSON/CSV 导出与 IP 脱敏、历史对比与高级筛选、IPv6、ASN/Geo 富化、场景预设、综合评分 / 报告页、多语言、主题。

全部登记在 [`backlog.md`](backlog.md)，含目标版本与依赖。

---

## 5. 文档收敛执行记录（2026-12-19 起，持续更新）

- [x] `README.md`：首段改为 Ping MVP；支持平台收敛为 Windows；技术栈补 `IcmpSendEcho`；仓库结构补 `docs/mvp-scope.md`、`docs/backlog.md`；本地开发概览改为 Windows 优先；使用说明替换“TCP 降级”为“防火墙拦截提示”。
- [x] `docs/tech-spec.md`：版本升至 v0.3；平台/定位/MVP 基线引用；§1 图注标注预留能力；§2 目录树按 MVP 注释；3.1 CLI 改为 `--duration` 定时长、并发默认 4 / 上限 16、事件收敛为 `tick`/`summary`/`error`（`hop` 预留）；3.3 设置项与导出后置；3.4 预留类型加注；3.5 错误码换 `ICMP_INIT_FAILED`、移除导出码；§4 平台表仅 Windows；§5 隐私说明改为“MVP 不导出不脱敏”；§6 里程碑重排为 M1 内核 / M2 桌面 / M3 Windows 交付；§7 新增范围上位约束与自查第 ⑤ 条。
- [x] 新建 `docs/backlog.md`。
- [x] 原 `ai_worker_tasks/MVP_scope.md` 内容并入本文件后移除，PM 文档引用同步更新。
- [x] 契约文件落地（M1）：`shared/protocol/ndjson.schema.json`、`shared/protocol/error-codes.md`、`apps/desktop/src-tauri/src/contract.rs`、`apps/desktop/src/services/contract.ts`、`shared/protocol/samples/*.ndjson`；Schema 与样例已做正反校验（详见 tech-spec 3.4「落地状态」）。
- [x] 2026-12-20 交付分档：拆出 MVP-A（CLI ping 内核）；tech-spec 3.1 CLI 改为 `-n` / `-t` / `-w` / `-l` / `--format`，**删除 `--duration` 与 `--concurrency`（后者随 B 档）**；`error-codes.md` 退出码映射同步（解析失败 → `1`）。
- [x] 2026-12-20 环境核验：Go 1.27.5 / cargo 1.100.1 / rustc 1.100.1（msvc）/ VS2022 Build Tools / Node 22.23.2 / WebView2 155 均可用；`contract.rs` 在独立 crate 中 `cargo test` 5/5 通过；`GOPROXY` 需切 `https://goproxy.cn,direct`。

---

## 6. MVP 验收清单（人工可手测）

### 6.1 MVP-A · 命令行内核（M1 必过）

> 参数语义、输出逐字格式、构建与测试方式见 [`core/netprobe/README.md`](../core/netprobe/README.md)；第 5 条的 Schema 校验与第 6–9 条的退出码可先用 `scripts\smoke-ping.ps1` + 手工命令过一遍。第 4 条（`-t` + `Ctrl+C`）**目前没有自动化覆盖**，必须人工手测。

1. `netprobe example.com`：默认 4 次，输出 4 行逐包结果（`Reply from … bytes=32 time=… TTL=…` 或超时行）+ 结束后统计（发出 / 收到 / 丢失 / 丢失率 / min / avg / max）。
2. `netprobe -n 10 -w 1000 8.8.8.8`：次数与单包超时按参数生效。
3. `netprobe -l 1024 example.com`：text 输出 `bytes=1024`，目标仍能正常应答。
4. `netprobe -t example.com`：持续发包；`Ctrl+C` 后仍打印统计并按 `0` 退出（run 终态 `cancelled`）。
5. `netprobe --format ndjson -n 3 example.com`：`stdout` 每行都是合法 NDJSON，逐行过 `shared/protocol/ndjson.schema.json` 校验，末行为 `summary`。
6. `netprobe not-a-host.invalid`：`stderr` 单行 JSON（`code` 为 `DNS_RESOLVE_FAILED`），退出码 `1`。
7. `netprobe -n 0 example.com`、`netprobe -l 99999 example.com`：退出码 `2`（`PARAM_INVALID`）。
8. `netprobe a.example b.example`：A 档只支持单目标，退出码 `2`。
9. `netprobe -h` / `netprobe --help`：打印用法并以退出码 `0` 结束（帮助不是错误）。

**跨平台（R3 起纳入 MVP-A 验收）**

10. Linux：`go build` 后 `netprobe -n 4 127.0.0.1` → 4 行 `Reply from 127.0.0.1: bytes=32 time=… TTL=…`，`Sent = 4, Received = 4`，退出码 `0`；TTL 必须 > 0（不是 0/未知）。**状态：已通过（2026-12-20，WSL2 实跑 4/4、TTL=64；公网 `weibo.cn` 3/3 TTL=53/54）。**
11. Linux 权限两种状态都要验：① 放开 `net.ipv4.ping_group_range` 或 root → 探测可用；② 普通用户且 ping socket 被禁用、又无 `CAP_NET_RAW` → 退出码 `3`、`stderr` 单行 JSON 的 `code` 为 `ICMP_PRIVILEGE_REQUIRED`，`message` 含可执行建议。**状态：已通过（① root 走 raw、放开 range 后非 root 走 dgram 均通；② `su nobody` 实测 `code=ICMP_PRIVILEGE_REQUIRED`、exit 3、stdout 0 字节）。**
12. macOS：`GOOS=darwin go build` / `go vet` 通过；实机（`sudo`）手测由人工完成，未实机前文档必须标"未验证"。**状态：编译侧已通过（darwin/amd64 + arm64 build/vet 均 0，`check-cross.ps1` 5/5）；实机侧仍未验证，文档已标"未验证"。**

### 6.2 MVP-B · 桌面端（M2–M3）

> 切片（2026-12-20 补）：**M2-A = 单目标垂直切片**，含第 1、2、5、6、7、8 条；**M2-B = 多目标与交付**，含第 3、4 条 + NSIS 安装包 + `--concurrency` 内核改动。分片口径见 tech-spec §3.2.1。

1. 输入 `https://example.com/a`、`example.com`、`8.8.8.8` 各能开始探测并显示延迟曲线。
2. 断网后状态变为超时，图表断线且不出现 0 ms。
3. 同时测 4 个目标，各自曲线独立，互不串值。（**M2-B**）
4. 把并发从 4 调到 16，不崩溃、不卡死，单目标统计口径不变。（**M2-B**，需先给内核加 `--concurrency`）
5. 关闭应用再打开，历史列表仍能看到上次记录，详情能回看逐包数据。
6. 把保留天数改成 1 天，历史里过期记录被清理。
7. 全程不使用管理员权限运行。
8. 目标填写非法（如 `http://` 空主机）或填 IPv6 时，给出明确错误提示而不是崩溃。

---

## 7. 风险与提示

- **未签名安装包**会触发 SmartScreen 警告，内测可接受，正式发布前补签名。
- **ICMP 被防火墙拦截**时用户会看到“全超时”，必须有“目标无响应，可能被防火墙/安全软件拦截”的提示文案。
- **并发调大**后 Windows 上 ICMP 句柄与线程开销上升，需在 M1 压测后回填上限。
- 范围一旦确认，新增需求一律先进 backlog，不在实现中夹带。
