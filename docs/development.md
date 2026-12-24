# 开发指南（环境 · 构建 · 门禁 · 排障）

> 面向要改这个仓库的人：从零把项目跑起来、改完怎么自检、卡住了先看哪几条。
> 想先用起来不想改代码，看根目录 [README 的「快速开始」](../README.md#快速开始从源码跑起来) 就够了。
> 契约口径以 [`tech-spec.md`](tech-spec.md) 为唯一事实源；内核与桌面端各自的细节见 [core/netprobe/README.md](../core/netprobe/README.md) 与 [apps/desktop/README.md](../apps/desktop/README.md)。

---

## 1. 环境要求

| 组件 | 版本要求 | 用途 | 本仓库实测 |
| :--- | :--- | :--- | :--- |
| Windows | 10 1803+ / 11 x64 | 桌面端只交付 Windows | Windows 11 专业版 26300（普通用户） |
| WebView2 运行时 | 随 Edge / 系统更新一般已存在 | Tauri 窗口依赖它 | 155.0.4283.45 |
| Node.js | 22 LTS+ | 前端构建与 Vite | v22.23.2 / npm 10.9.8 |
| Rust | stable（cargo 1.100 一线） | 桌面端 Rust 层 | cargo 1.100.1 · rustc 1.100.1 |
| Visual Studio Build Tools | VS 2022，含 VC Tools x86/x64 | Rust MSVC 链接 | 链接通过 |
| Go | ≥ 1.27 | 编译探测内核 | go1.27.5 windows/amd64 |
| PowerShell | 5.1+ | 跑 `scripts\*.ps1` | 5.1 与 7.6.4 均可 |

> 只跑桌面端、不改内核时，Go **仍然需要一次**——要用它编出 `netprobe.exe` 交给桌面端；如果已经有别人编好的内核产物，可以不装 Go。

---

## 2. 一次性准备

国内网络拉 Go 依赖会超时，先指一个能用的模块镜像（写进用户级配置，一次即可）：

```powershell
go env -w GOPROXY=https://goproxy.cn,direct
```

前端依赖用 `npm install`（仓库里 `apps/desktop/package.json` 已锁版本区间；本机 registry 指 `npmmirror` 更快）。

---

## 3. 构建探测内核并交给桌面端

```powershell
# 仓库根执行：编译内核 + 自动跑一次 `netprobe -h` 断言退出码 0
powershell -File scripts\build-sidecar.ps1

# Tauri 的 externalBin 认这个固定文件名，必须复制过去（binaries\ 不入库）
Copy-Item core\netprobe\bin\netprobe.exe `
          apps\desktop\src-tauri\binaries\netprobe-x86_64-pc-windows-msvc.exe
```

两个容易误会的点：

- `src-tauri\build.rs` 在找不到上面那个 exe 时会临时把 `externalBin` 置空并打一条 `cargo:warning`。所以 **`cargo check` / `cargo test` 不需要 exe**，但真跑探测必须有它；看到那条 warning 不是 bug。
- 内核产物（`core/netprobe/bin/`）与 `src-tauri/binaries/` 都在 `.gitignore` 里，不要提交。

---

## 4. 启动桌面端

```powershell
cd apps\desktop
npm install
npm run tauri dev      # 同时起 Vite(1420) 与 Tauri 窗口
```

- 开发端口固定 **1420**（`strictPort: true`），被占用会直接失败而不是换端口。
- 窗口**等页面加载完成才显示**（`tauri.conf.json` 里主窗口 `visible: false`，`lib.rs` 的 `on_page_load` 里 `show()`）。所以 dev 冷启动时会先等几秒才看到窗口，看到的第一帧是启动占位页「程序正在启动…」，不会先给一块白屏。
- 只想在浏览器里调界面：`npm run dev` 起 Vite，用 `http://localhost:1420` 打开——但 `invoke` / `listen` 那套 Tauri 桥接在浏览器里不可用，数据页会空。

---

## 5. 门禁（改完必须全绿）

| 位置 | 命令 | 期望 |
| :--- | :--- | :--- |
| `core/netprobe` | `go test ./...` | 6 个包 60 个顶层用例全绿（Linux 非 root 下部分用例 SKIP） |
| `core/netprobe` | `go vet ./...` | 无输出 |
| `apps/desktop` | `npm run typecheck` | 0 error |
| `apps/desktop` | `npm run judge:selftest` | `PASS 58`（判定阈值自测） |
| `apps/desktop` | `npm run build` | `✓ built` |
| `apps/desktop/src-tauri` | `cargo check --all-targets` | 无 error / 无 warning |
| `apps/desktop/src-tauri` | `cargo test` | 当前基线 **95 passed / 0 failed** |
| 仓库根 | `powershell -File scripts\check-cross.ps1` | 三平台五目标 `[cross] 通过 5/5` |

> 跑 `cargo test` 前先关掉正在运行的桌面端与 `netprobe` 进程，否则文件占用会让测试失败（`cargo test` 会自己去拉起临时探测进程）。

---

## 6. 脚本清单

| 脚本 | 作用 | 常用参数 |
| :--- | :--- | :--- |
| `scripts\build-sidecar.ps1` | 编内核到 `core\netprobe\bin\`，结束跑一次 `netprobe -h` 断言退出码 0 | — |
| `scripts\smoke-ping.ps1` | 真机冒烟：三域名 text 模式断言 + NDJSON 契约断言（键集合、`status ↔ rtt_ms`） | `-Targets` `-Count` `-Exe` |
| `scripts\check-cross.ps1` | 三平台五目标交叉 `go build` + `go vet` 门禁 | `-OutputDir` `-SkipVet` |

`build-sidecar.sh`（Linux / macOS 构建）尚未提供，非 Windows 侧目前是手工 `go build`，见 [内核 README §7](../core/netprobe/README.md#7-在-linux--macos-上如何运行)。

---

## 7. 常见故障

| 现象 | 原因 / 处理 |
| :--- | :--- |
| `npm run tauri dev` 报 `failed to create a window` 或端口错误 | 1420 被占用（上一次 dev 没退干净）。查 `Get-NetTCPConnection -LocalPort 1420`，结束占用进程再试 |
| dev 启动后 Vite 直接崩溃，日志里有 `EBUSY ... resource busy or locked` | vite 的 watcher 撞上 cargo 正在写的产物。仓库已用 `server.watch.ignored: ["**/src-tauri/**"]` 规避；若你改过 `vite.config.ts` 请保留这条 |
| `cargo` / `node` / `git` 找不到 | 从某些工具里起的 shell PATH 会被裁剪，先补回 `C:\Windows\System32` 与各自安装目录，或用完整路径调用 |
| 拉 `golang.org/x/sys` 卡住 | 没配 `GOPROXY`，见第 2 节 |
| 界面目标全超时 / 一片红 | 目标侧或中间防火墙拦 ICMP，换目标或换网络验证；不是工具故障 |
| 窗口起来是空白、没有内容 | 连接不到 dev server（Vite 没起来 / 1420 不对）。正常路径下窗口要等页面加载完成才显示，出现空白说明页面加载失败，看 `dev*.err.log` |
| 托盘图标在溢出区里看不到 | Windows 11 默认折叠新图标，展开「显示隐藏的图标」或在系统设置里固定它 |

---

## 8. 打包与发布现状

- **已经能打 Windows 产物**：NSIS 安装包 + 免安装 zip，完整步骤、坑位与产物校验见 [`release-notes/release-notes.md`](../release-notes/release-notes.md)。
- `release-notes/dist/` 里的二进制**不入库**（`.gitignore`），随 GitHub Release 附件分发。
- 仍未做：代码签名（SmartScreen 会拦）、CI 发布流水线（`.github/workflows/` 还没有），现阶段门禁靠本机按第 5 节手动跑。
- 版本号：`apps/desktop/package.json`、`apps/desktop/src-tauri/Cargo.toml`、`tauri.conf.json` 三处需保持一致（当前 `0.1.0`，对外发布版本为 `v1.0.0`）。

---

## 9. 文档地图

| 我想知道 | 看 |
| :--- | :--- |
| 系统怎么分层、模块之间怎么通信、冻结类型与错误码 | [`docs/tech-spec.md`](tech-spec.md) |
| 界面上显示什么、数字怎么算、什么时候说哪句话 | [`apps/desktop/docs/ui-spec.md`](../apps/desktop/docs/ui-spec.md) |
| MVP 做什么不做什么、怎么验收 | [`docs/mvp-scope.md`](mvp-scope.md) |
| 哪些功能被移出 MVP、目标版本 | [`docs/backlog.md`](backlog.md) |
| 内核命令行怎么用 | [`core/netprobe/README.md`](../core/netprobe/README.md) |
| 桌面端代码怎么接 | [`apps/desktop/README.md`](../apps/desktop/README.md) |
