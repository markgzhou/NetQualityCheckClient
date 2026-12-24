# 网络质量检测（Network Quality Check）

Windows 桌面端**网络体检工具**：常驻后台，每 0.5 秒对 10～14 个国内外目标各发一包 ICMP，实时告诉你网络通不通、丢不丢包、延迟高不高、抖不抖；断网能认出来，网络恢复能自己接上。**数据只留在本机，不上传。**

**开源地址**：<https://github.com/markgzhou/NetQualityCheckClient>

| 亮色 | 暗色 |
| :---: | :---: |
| ![亮色模式：中国大陆方向 99.9% 正常 31ms，国际方向轻度丢包](docs/images/app-light.png) | ![暗色模式的同一个监测页面](docs/images/app-dark.png) |

## 下载与安装

不想从源码编译，直接取 [Releases](https://github.com/markgzhou/NetQualityCheckClient/releases) 里的 Windows 产物。两个文件功能完全一致，只是用法不同：

| 文件 | 形态 | 怎么用 |
| :--- | :--- | :--- |
| `NetQuality.zip` | **绿色版（免安装）** | 解压到任意目录，双击里面的 `NetQuality.exe` 即可运行；不写注册表、不进开始菜单，不用了删掉整个文件夹 |
| `NetQuality.exe` | **安装版** | 双击走完安装向导，之后从开始菜单或桌面图标启动；卸载走系统「应用和功能」 |

- 要求 **Windows 10 1803+ / Windows 11，x64**；WebView2 运行时（Win11 自带，Win10 多数已随 Edge 装好）。
- 绿色版解压后**别把 `NetQuality.exe` 单独拖出来**：同目录的 `netprobe-x86_64-pc-windows-msvc.exe` 是探测内核，缺了它起不来。
- **未做代码签名**：首次运行 SmartScreen 会拦一下，点「更多信息 → 仍要运行」。
- 启动后先花 **3 秒**做一轮连通性试探（界面显示「正在检测网络环境」），这段的包不计入统计，之后才进入正式采集。
- 下载后可对照 [打包与发布流程 · 第 1 节](release-notes/release-notes.md) 里的体积与 SHA256 自行校验。

## 能做什么

- **一眼看结论**：环形总览给出「中国境内 / 国际出口」两个方向的连通状态、成功率与平均延迟。
- **抓间歇性故障**：1 分钟 / 10 分钟 / 30 分钟 / 24 小时四个时间窗，逐目标丢包率、延迟分位、抖动，配分钟级健康条。
- **断网不再误报**：连续失败即判「网络中断」，百分比位置改报故障名，不会停在 100%。
- **断流自愈**：网络恢复后自动重新拉起采集，不用手动重启程序。
- **单次诊断**：对一个目标打一轮（默认 50 包 / 200 ms 间隔），出 RTT 曲线、丢包与分位统计。
- **托盘常驻**：关窗只是收进托盘，采集不停；点「退出」窗口与图标立刻消失，后台收尾不留残余进程。

## 快速开始（从源码跑起来）

前置：Windows 10 / 11、WebView2、Node.js 22+、Rust stable、Visual Studio Build Tools（MSVC）、Go 1.27+。

```powershell
git clone https://github.com/markgzhou/NetQualityCheckClient.git
cd NetQualityCheckClient

# 1) 编译探测内核，并把产物交给桌面端
powershell -File scripts\build-sidecar.ps1
Copy-Item core\netprobe\bin\netprobe.exe `
          apps\desktop\src-tauri\binaries\netprobe-x86_64-pc-windows-msvc.exe

# 2) 装前端依赖
cd apps\desktop
npm install

# 3) 启动（同时起 Vite 与桌面窗口）
npm run tauri dev
```

窗口会在页面加载完成后出现，第一帧是「程序正在启动…」，随后 3 秒显示「正在检测网络环境」，热身结束自动进入主界面。

环境细节、门禁命令、脚本说明、常见故障，见 **[开发指南](docs/development.md)**。

## 快速开发

程序分两块，各看各的：

| 我要改… | 看这里 | 技术栈 |
| :--- | :--- | :--- |
| 探测内核：怎么发 ICMP、命令行参数、输出格式、退出码 | [core/netprobe/README.md](core/netprobe/README.md) | Go（独立 `go.mod`，单目标） |
| 桌面端：窗口 / 界面 / 托盘 / 落库 / 判定逻辑 | [apps/desktop/README.md](apps/desktop/README.md) | Tauri v2 + Rust，React 19 + Vite + Tailwind |

改完自检（在各自目录下执行，详细口径见 [开发指南 §5](docs/development.md#5-门禁改完必须全绿)）：

```powershell
# 前端：apps\desktop
npm run typecheck; npm run judge:selftest; npm run build

# Rust 层：apps\desktop\src-tauri
cargo check --all-targets; cargo test

# 探测内核：core\netprobe
go test ./...; go vet ./...
```

## 仓库结构

```text
.
├── core/netprobe/        探测内核（Go）：单目标 ICMP，text / ndjson 两种输出
├── apps/desktop/         桌面端（Tauri v2 + Rust）
│   ├── src/              React 19 + Vite 前端（三页：监测 / 单次诊断 / 设置）
│   ├── src-tauri/        Rust 层：进程管理、SQLite 落库、托盘、统计与判定
│   └── docs/             界面与交互口径（ui-spec）
├── shared/protocol/      跨语言契约：NDJSON Schema、错误码、联调样例
├── scripts/              构建内核 / 真机冒烟 / 三平台交叉门禁
├── release-notes/        发布说明、打包流程与产物校验（dist/ 二进制不入库）
└── docs/                 技术契约、开发指南、MVP 范围与功能池
```

## 文档

| 文档 | 讲什么 |
| :--- | :--- |
| [发布说明 v1.0.0](release-notes/v1.0.0.md) | 这一版有什么、判定口径、已知限制、门禁结果 |
| [打包与发布流程](release-notes/release-notes.md) | 怎么打出安装包与免安装包、踩过的坑、产物体积与 SHA256 |
| [开发指南](docs/development.md) | 环境要求、构建、启动、门禁、脚本、常见故障 |
| [技术契约 tech-spec](docs/tech-spec.md) | **唯一技术事实源**：架构、目录、通信协议、冻结类型、错误码、里程碑 |
| [界面口径 ui-spec](apps/desktop/docs/ui-spec.md) | 界面显示什么、数字怎么算、文案怎么说 |
| [内核 README](core/netprobe/README.md) | 参数、输出、退出码、三平台编译与权限 |
| [桌面端 README](apps/desktop/README.md) | 技术栈、目录职责、运行时链路、易错口径 |
| [MVP 范围](docs/mvp-scope.md) | 做什么、不做什么、怎么验收 |
| [功能池 backlog](docs/backlog.md) | 移出 MVP 的功能与目标版本 |

## 常见问题

**目标全超时 / 一片红？** 多半是目标侧或中间防火墙拦 ICMP，换个目标或换个网络再验证，不是工具坏了。

**要管理员权限吗？** Windows 不需要（走系统 `IcmpSendEcho`）。Linux 多数发行版免 root，macOS 需 `sudo`；桌面端目前只交付 Windows。

**数据会上传或联网上报吗？** 不会。只写本地 SQLite，默认保留 90 天或 1000 条，可在设置页调整或清空。

**能只装内核当命令行 ping 用吗？** 可以，`netprobe` 独立可编译可运行，用法见 [内核 README](core/netprobe/README.md)。

**双击安装包被 SmartScreen 拦了？** 安装包没有代码签名（个人项目，签名证书与流程在 backlog 里）。点「更多信息 → 仍要运行」即可；不放心就按上面的「快速开始」自己从源码编一份。

**绿色版双击没反应、或窗口一闪就没了？** 检查 `netprobe-x86_64-pc-windows-msvc.exe` 是否和 `NetQuality.exe` 在同一目录、是否被安全软件隔离——内核缺失时主程序起不了采集。

## 反馈与贡献

- 问题与建议走 [Issues](https://github.com/markgzhou/NetQualityCheckClient/issues)；提交时请附 Windows 版本、网络环境（家宽 / 公司网 / 移动网络）与截图。
- 判定阈值是实测校准出来的初值，欢迎带着真实网络场景反馈；具体口径见 [发布说明](release-notes/v1.0.0.md#判定口径本版实际生效的规则)。
- 想改代码先看 [开发指南](docs/development.md)，改完的自检命令在 [门禁一节](docs/development.md#5-门禁改完必须全绿)。

## 许可

采用 **GNU General Public License v3.0（GPL-3.0）**，全文见 [LICENSE](LICENSE)。

简单说：你可以自由使用、修改、商用、再分发；但**一旦分发（包括修改后的版本，或基于它做的衍生程序），必须一并提供完整源码，并继续沿用 GPL-3.0**，且不提供任何担保。若你需要闭源分发或其他豁免，需要单独联系作者取得授权。
