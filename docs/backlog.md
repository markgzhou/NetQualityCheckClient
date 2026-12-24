# 功能池（backlog）

- **状态**：现行
- **最近更新**：2026-12-20（R3 收轮：三平台内核落地，新增「内核健壮性」小节登记 R3 遗留项）
- **用途**：存放**移出 MVP** 的功能与后续增强，保证 `docs/tech-spec.md` 正文不出现“已废弃但仍在描述”的内容，同时不丢需求。
- **取回规则**：任何一项要进入开发，先改 [`mvp-scope.md`](mvp-scope.md) 的范围矩阵与验收口径，再改 `tech-spec.md` 对应章节，最后才允许写代码或派卡；不允许在实现里偷偷加。

## 1. 探测能力

| 项 | 说明 | 目标版本 | 依赖 / 备注 |
| :--- | :--- | :--- | :--- |
| TCP 握手探测 | 对指定端口发起 TCP 连接，测握手耗时与可达性 | v0.2 | 复用 `tick` / `summary`，`protocol = "tcp"` |
| Traceroute | 逐跳路由，启用已冻结的 `HopEvent` 与 `probe:hop` | v0.2 | 需要 `internal/fallback` 与 hop 渲染 |
| UDP 收发 | UDP 探测与丢包统计 | 待评估 | 无握手，丢包/延迟语义与验收口径需先设计 |
| IPv6 目标 | 支持 IPv6 地址探测 | 待评估 | 影响目标校验、`Icmp6SendEcho` 与文案 |

## 2. 数据与导出

| 项 | 说明 | 目标版本 | 依赖 / 备注 |
| :--- | :--- | :--- | :--- |
| JSON / CSV 导出 | 由 Rust 生成内容并经保存对话框落盘 | v0.2 | 需 dialog / fs 插件 + capabilities；错误码 `EXPORT_FAILED` 届时补入 3.5 |
| IP 脱敏 | 导出 / 分享前脱敏目标 IP、本机公网 IP（hop IP 随 Trace 一起） | v0.2 | 与导出同批实现，默认开启 |
| 历史对比 | 多次 run 的统计与曲线对比 | v0.2 | 依赖历史列表/详情完成 |
| 分页高级筛选 | 按目标、时间段、丢失率筛选 | 待评估 | 基础分页已在 MVP 内 |

## 3. 平台与发布

| 项 | 说明 | 目标版本 | 依赖 / 备注 |
| :--- | :--- | :--- | :--- |
| macOS 支持 | DMG / App Bundle、Gatekeeper 公证 | v0.3 | 需要 mac 构建环境与签名。**内核前置已解除**（2026-12-20 R3：`icmp_darwin.go` 已实现，dgram→raw 兜底，交叉编译 arm64/amd64 均通过）。**仍缺**：① macOS 真机运行验证（当前零实机记录）；② 桌面端在 macOS 上索要权限的方式（特权助手 / 引导 `sudo`）属 B 档议题；③ 签名与公证 |
| Linux 支持 | DEB / AppImage，Ubuntu 22.04+ / Debian 12+ x86_64 | v0.3 | 需要 `glibc` 兼容验证。**内核前置已解除**（`icmp_linux.go` 已实现：ping socket 优先、raw 兜底；WSL2 内 root 与非 root 均实测通）。**仍缺**：`scripts/build-sidecar.sh`、容器/无特权环境的权限提示文案打磨 |
| 三端 CI | release.yml 覆盖三端构建与校验 | v0.3 | 与上两项同批（`scripts/check-cross.ps1` 可作 CI 的 build/vet 门禁内核） |
| 代码签名 | Windows 代码签名证书与签名流程 | 正式发布前 | 未签名阶段接受 SmartScreen 提示 |

## 3.1 内核健壮性（R3 收轮遗留，2026-12-20）

| 项 | 说明 | 目标版本 | 依赖 / 备注 |
| :--- | :--- | :--- | :--- |
| dgram 不可达识别 | Linux / macOS 的 ping socket 分支订阅 `IP_RECVERR` 并读 `MSG_ERRQUEUE`，把真实 ICMP type 3 映射成 `unreachable` 而非 `timeout` | 待评估 | 现状：dgram 只能靠超时；raw 分支已支持 type 3。会影响 `tick.status` 分布，改前先确认对 B 档图表的影响 |
| raw 不可达归属校验 | 解析 ICMP type 3 内嵌的原始 IP/ICMP 请求头，确认属于本次探测再报 `unreachable` | 待评估 | 现状未校验，多目标 / 高噪声网络理论上可能误判 |
| raw 回包校验和核对 | Linux / macOS raw 分支校验收到的 ICMP 校验和 | 待评估 | 现状用 type + id + seq + 载荷 pattern 四重过滤，不校校验和 |
| 单测权限守卫 | `probe_test.go` 的 `TestNewPingerAndCloseIsIdempotent`、`TestPingAfterClose` 直接断言 `NewPinger()` 成功，Linux 非 root 下必 FAIL | ~~下轮~~ **R4 已完成**（2026-12-20） | 改用 `newPingerOrSkip`；PM 复验：WSL `su nobody` 下两条 SKIP 不 FAIL |
| 校验和实现去重 | `icmp_linux.go` 的 `linuxChecksum` 与 `icmp_packet.go` 的 `icmpChecksum` 是同一算法两份实现 | ~~下轮~~ **R4 已完成**（2026-12-20） | 已删副本、统一到 `icmp_packet.go`；新增 `TestLinuxPacketChecksumBuild` 硬编码向量回归用例 |
| `check-cross.ps1` 语义细分 | 脚本对所有 build/vet 失败统一报 `[FAIL]`，无法区分「平台未就绪」与「回归」 | 待评估 | 三平台已就绪，优先级下降；再出现过渡期时补 |
| `RUN_TIMEOUT` 无人产生 | `shared/protocol/error-codes.md` 里 Rust 层的 `RUN_TIMEOUT` 在 M2-A 没有实现点（无 run 级超时） | M2-B | 要么实现「单 run 总时长上限」，要么从错误码表移除；**不许**表里有码、代码永不产生 |
| 桌面端正式图标 | M2-A 由 `build.rs` 在 `OUT_DIR` 生成 16×16 占位 ico；仓库无 `apps/desktop/src-tauri/icons/` | M2-B | 出正式 icns/ico 后删掉占位分支，`bundle.icon` 回归 `tauri.conf.json` |
| 桌面端 e2e 自测 | M2-A 后端 `cargo test` 已含真进程冒烟（起 sidecar / 杀进程树），但**没有** `tauri dev` 端到端（起窗口 → 开始探测 → 收到四条事件 → 落库 → 历史可见） | M2-A 收口前 | 需 GUI 环境；建议下一轮由人工跑一次并截图，或补 Playwright + WebView2 自动化的最小用例 |

## 4. 产品增强

| 项 | 说明 | 目标版本 | 依赖 / 备注 |
| :--- | :--- | :--- | :--- |
| ASN / Geo 富化 | 归属信息展示 | 不做（维持 2026-12-19 决策） | 若启用：优先本地离线库、默认关闭、先改契约 |
| 场景预设 / 一键体检 | 预置目标组（如“常用网站”“内网网关”） | 待评估 | 依赖 MVP 稳定后的用户反馈 |
| 综合评分 / 报告页 | 体检结论与评分 | 待评估 | 需先定义评分口径 |
| 多语言 | 界面国际化 | 待评估 | MVP 仅中文 |
| 主题 | 深色 / 浅色 | 可选 | 不阻塞任何里程碑 |
