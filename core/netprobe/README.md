# netprobe — Go 探测内核（MVP-A：单目标 ICMP ping）

`core/netprobe` 是 Network Quality Check 的**探测内核**，一个独立编译、独立运行的小型命令行工具：

- **对用户**：它就是一个 `ping` 的替身——`netprobe weibo.cn`、`netprobe -t 8.8.8.8`、`netprobe -n 10 -w 1000 example.com`，输出风格与 Windows 自带 `ping.exe` 一致。
- **对桌面端**：它是 Tauri 侧要拉起的 Sidecar，用 `--format ndjson` 吐逐行事件流，供 Rust 落库与前端画图。

当前是 **MVP-A**：只做「ICMP 单目标 ping」，把测得准、跑得稳做扎实；GUI、多目标并发、TCP/UDP/Trace、IPv6、导出都在后续版本（见 [docs/backlog.md](../../docs/backlog.md)）。

| 项 | 现状 |
| :--- | :--- |
| 平台 | **三平台可编译、可探测**：Windows x64（Win10 1803+ / Win11，免管理员）、Linux（x86_64 / arm64）、macOS（Intel / Apple Silicon）。Linux 权限取决于 `net.ipv4.ping_group_range`，macOS **需 root**，见 [§7](#7-在-linux--macos-上如何运行) |
| 管理员权限 | Windows **不需要**；Linux 多数发行版免 root（否则需 root / `CAP_NET_RAW`）；macOS 需 `sudo` |
| 协议 | 仅 ICMP echo（`--mode icmp`，其他值报 `PARAM_INVALID`） |
| 目标 | **单目标**：IPv4 字面量、域名，或 URL（自动取主机名） |
| 输出 | `--format text`（人读，仿 `ping.exe`）/ `--format ndjson`（逐行事件，给桌面端） |
| 状态 | 单元测试 6 个包 60 个顶层用例全绿；三平台交叉编译门禁 5/5；真实域名冒烟通过（Windows 与 Linux 均实测）；Linux 非 root 下用例自动 SKIP 而非 FAIL |

---

## 1. 依赖与环境

| 依赖 | 版本要求 | 说明 |
| :--- | :--- | :--- |
| 操作系统 | **运行**支持 Windows 10 1803+ / 11 x64、Linux（x86_64 / arm64）、macOS（Intel / Apple Silicon）；**编译**还支持在任一平台交叉编译其余平台（见 [§7](#7-在-linux--macos-上如何运行)） | 本仓库实测：Windows 11 专业版 26300（**普通用户**）、WSL2 `docker-desktop`（Linux 内核 6.18，root 与非 root 都跑过） |
| Go | **≥ 1.27**（`go.mod` 声明 `go 1.27`） | 实测 `go1.27.5 windows/amd64` |
| Go 模块 | `golang.org/x/sys v0.51.0`（已在 `go.mod` / `go.sum` 锁定） | 唯一的第三方依赖；其余全部标准库。**不要** `go mod tidy` 改它 |
| PowerShell | 5.1+（仅在跑 `scripts\*.ps1` 时需要） | 实测 `5.1.26100.10248` 与 `7.6.4` 均可 |
| 网络 | 能发出 ICMP echo（出站） | 目标侧或中间防火墙拦 ICMP 时会全超时，属预期现象，不是工具故障 |

**国内网络必配（一次性，仅当前会话或按需写全局）**：本机访问 `proxy.golang.org` 会超时，首次拉 `golang.org/x/sys` 前设置模块镜像：

```powershell
$env:GOPROXY='https://goproxy.cn,direct'
```

> 只想用编译好的 exe（不编译）的话，**不需要装 Go**，也不需要联网。

---

## 2. 快速开始

```powershell
# 1) 编译（在仓库根，产物进 core\netprobe\bin\，该目录不入库）
powershell -File scripts\build-sidecar.ps1

# 2) 跑起来
cd core\netprobe
.\bin\netprobe.exe 127.0.0.1
.\bin\netprobe.exe -n 4 weibo.cn
.\bin\netprobe.exe -n 2 -w 300 192.0.2.1     # 黑洞地址，看 100% 丢包长什么样
.\bin\netprobe.exe --format ndjson -n 2 127.0.0.1
.\bin\netprobe.exe -h
```

真实输出（Windows 11，普通用户会话）：

```text
> .\bin\netprobe.exe -n 4 127.0.0.1
Pinging 127.0.0.1 [127.0.0.1] with 32 bytes of data:
Reply from 127.0.0.1: bytes=32 time=<1ms TTL=128
Reply from 127.0.0.1: bytes=32 time=<1ms TTL=128
Reply from 127.0.0.1: bytes=32 time=<1ms TTL=128
Reply from 127.0.0.1: bytes=32 time=<1ms TTL=128

Ping statistics for 127.0.0.1:
    Packets: Sent = 4, Received = 4, Lost = 0 (0% loss),
Approximate round trip times in milli-seconds:
    Minimum = 0ms, Maximum = 1ms, Average = 1ms
```

```text
> .\bin\netprobe.exe -n 2 -w 300 192.0.2.1
Pinging 192.0.2.1 [192.0.2.1] with 32 bytes of data:
Request timed out.
Request timed out.

Ping statistics for 192.0.2.1:
    Packets: Sent = 2, Received = 0, Lost = 2 (100% loss),
```

---

## 3. 命令行参数

`netprobe <目标> [选项]` 或 `netprobe --target <目标> [选项]`。

| 参数 | 取值 | 默认 | 说明 |
| :--- | :--- | :--- | :--- |
| `<目标>` / `--target <v>` | URL / 域名 / IPv4 | — | **只允许一个目标**；裸值与 `--target` 等价，同时给两个即 `PARAM_INVALID` |
| `-n, --count <N>` | 1–10000 | 4 | 发包次数；与 `-t` 互斥 |
| `-t, --continuous` | 布尔 | 关 | 连续探测直到 `Ctrl+C`；与 `-n` 互斥 |
| `-l, --size <N>` | 0–65500 | 32 | echo 载荷字节数 |
| `-w, --timeout <ms>` | 100–60000 | 4000 | 单包超时 |
| `--interval <ms>` | 200–60000 | 1000 | 相邻两次发包间隔 |
| `--format <fmt>` | `text` \| `ndjson` | `text` | 输出格式（大小写敏感，`--format json` 报错） |
| `--mode <mode>` | `icmp` | `icmp` | MVP 仅支持 `icmp`；`tcp`/`udp`/`trace` 报 `PARAM_INVALID` |
| `--run-id <uuid>` | 字符串 | 空 | 由上层（Rust）注入；省略则本地生成 UUID v4，并原样回带进每条事件 |
| `-h, --help` | — | — | 打印用法，**退出码 0**（帮助不是错误） |

**目标写法**：

- `127.0.0.1`、`192.0.2.1` — IPv4 字面量直接探测。
- `weibo.cn` — 域名，先解析再探测；输出里 `Pinging weibo.cn [111.13.134.131]` 会同时给出解析结果。
- `https://weibo.cn/path?q=1` — URL 自动提取主机名（去协议、去端口、去尾部点）。
- `::1` / `[::1]` — **不支持 IPv6**，报 `TARGET_INVALID`（退出码 2）。
- `a_b.example`、`中文.cn` — 含 `_` 或非 ASCII 字符时按 `TARGET_INVALID` 拒绝（当前按 `[A-Za-z0-9.-]` 校验，IDN 未做 punycode 转换）。

---

## 4. 输出

### 4.1 `--format text`（默认，仿 `ping.exe`）

逐字样例（`shared/protocol/samples/ping-text-output.txt` 为同款参考）：

```text
Pinging <目标> [<解析出的IP>] with <载荷字节> bytes of data:
Reply from <IP>: bytes=<字节> time=<耗时> TTL=<ttl>
Request timed out.
Reply from <IP>: Destination host unreachable.

Ping statistics for <目标>:
    Packets: Sent = <N>, Received = <M>, Lost = <N-M> (<loss>% loss),
Approximate round trip times in milli-seconds:
    Minimum = <min>ms, Maximum = <max>ms, Average = <avg>ms
```

口径要点（与 `docs/tech-spec.md` 3.1 / 3.4.1 一致）：

- 耗时 `<1ms`：`0 < rtt < 1ms` 一律显示 `time<1ms`（本机 loopback 常态）；其余四舍五入到整毫秒，`time=23ms`。
- **统计块只在有回包时打印**：100% 丢包时输出到 `Packets: Sent = …, Lost = …` 就结束，不出现 `Minimum/Maximum/Average` 段。
- 100% 丢包、`-t` 被 `Ctrl+C` 结束，都算正常结束（退出码 0）。

### 4.2 `--format ndjson`（给桌面端）

一行一个 JSON 对象，行尾 `\n`，无缩进、无空行、不转义 HTML；`schema_version` 固定在 `type` 之后。三种事件：

```jsonc
// 每个包一行
{"type":"tick","schema_version":1,"run_id":"…","timestamp":1797751919965,"target":"127.0.0.1","protocol":"icmp","status":"ok","rtt_ms":0.372,"ttl":128}
// 超时/不可达：rtt_ms 与 ttl 必须是 null，不得填 0
{"type":"tick","schema_version":1,"run_id":"…","timestamp":1797645601000,"target":"192.0.2.1","protocol":"icmp","status":"timeout","rtt_ms":null,"ttl":null}
// 结束汇总，每次运行最后一行
{"type":"summary","schema_version":1,"run_id":"…","target":"127.0.0.1","protocol":"icmp","status":"completed","created_at":1797751920966,"started_at":1797751919965,"finished_at":1797751920966,"min_ms":0.372,"avg_ms":0.418,"p95_ms":0.464,"loss_rate":0,"samples_sent":2,"samples_recv":2,"error":null}
```

| 事件 | 必填字段 | 口径 |
| :--- | :--- | :--- |
| `tick` | `run_id` `timestamp` `target` `protocol` `status` `rtt_ms` `ttl` | `status` ∈ `ok`/`timeout`/`unreachable`/`error`；`status != ok` ⇒ `rtt_ms` `ttl` 必须为 `null`；`rtt_ms` 保留 3 位小数，亚毫秒如 `0.372`；`ttl` 未知为 `null` |
| `summary` | `run_id` `target` `protocol` `status` `created_at` `started_at` `finished_at` `min_ms` `avg_ms` `p95_ms` `loss_rate` `samples_sent` `samples_recv` `error` | `status` 恒为 `completed`（`cancelled`/`failed` 是 Rust 侧权威终态）；`loss_rate = 1 - recv/sent` ∈ [0,1]；无回包时三个 `*_ms` 全 `null`；p95 用最近秩法 `rank=ceil(0.95n)` |
| `error` | `run_id` `timestamp` `target` `code` `message` `recoverable` | **CLI 当前不产出**这一事件（进程级致命错误只写 `stderr`），字段留给 Rust 侧构造 |

完整字段定义见 [shared/protocol/ndjson.schema.json](../../shared/protocol/ndjson.schema.json)，码表见 [shared/protocol/error-codes.md](../../shared/protocol/error-codes.md)。

### 4.3 `stderr`（进程级失败）

只在进程级失败时写**一行** JSON，同时用退出码表达类别：

```json
{"level":"fatal","code":"DNS_RESOLVE_FAILED","message":"probe: resolve \"no-such-host.example\": lookup no-such-host.example: no such host"}
```

`message` 里的换行会被转义成 `\n`，不会破坏单行结构。

---

## 5. 退出码

| 退出码 | 含义 | 典型 `code` |
| :--- | :--- | :--- |
| `0` | 正常结束：**含 100% 丢包**，含 `-t` 被 `Ctrl+C` 结束，含 `-h`/`--help` | 无 |
| `1` | 目标无法解析，或其他未预期错误 | `DNS_RESOLVE_FAILED` |
| `2` | 参数非法 | `PARAM_INVALID` / `TARGET_INVALID` |
| `3` | 运行环境不满足：ICMP 句柄建不起来 | `ICMP_INIT_FAILED` / `ICMP_PRIVILEGE_REQUIRED` |

`ICMP_INIT_FAILED` 与 `ICMP_PRIVILEGE_REQUIRED` 的区别：后者专指**权限不足**（Linux 既无 ping socket 权限又无 `CAP_NET_RAW`；macOS 未以 root 运行），`message` 里会写明该平台需要什么权限。判序固定——先判权限、再判初始化失败。

实测样例（用 `Start-Process -PassThru` 取真实退出码）：

| 命令 | 退出码 | `stderr` |
| :--- | :--- | :--- |
| `netprobe -h` | 0 | 无（用法走 stdout） |
| `netprobe`（无目标） | 2 | `PARAM_INVALID` |
| `netprobe -n 0 127.0.0.1` | 2 | `PARAM_INVALID`（`-n=0，允许范围 1..10000`） |
| `netprobe -n 3 -t 127.0.0.1` | 2 | `PARAM_INVALID`（互斥） |
| `netprobe --format json 127.0.0.1` | 2 | `PARAM_INVALID` |
| `netprobe --target ::1` | 2 | `TARGET_INVALID`（不支持 IPv6） |
| `netprobe a.example b.example` | 2 | `PARAM_INVALID`（只支持单目标） |
| `netprobe no-such-host.example` | 1 | `DNS_RESOLVE_FAILED` |
| `netprobe 999.999.999.999` | 1 | `DNS_RESOLVE_FAILED`（参数层放行，交给解析器拒绝） |

---

## 6. 编译

### 6.1 用脚本（推荐）

```powershell
powershell -File scripts\build-sidecar.ps1                        # 默认输出 core\netprobe\bin\netprobe.exe
powershell -File scripts\build-sidecar.ps1 -OutputDir D:\tmp\np    # 换输出目录
```

- 参数：`-Configuration`（默认 `release`，当前只用于打印，MVP 不打 debug 符号差异）、`-OutputDir`（空 = `<repo>\core\netprobe\bin`）。
- 脚本用 `Split-Path -Parent $PSScriptRoot` 推算仓库根，**不写死绝对路径**；不改 `GOPROXY`、不执行 `go env -w`、不碰系统代理。
- 实际执行：`go build -trimpath -ldflags=-s -w -o <out>\netprobe.exe .\cmd\netprobe`，随后自动跑一次 `<exe> -h` 断言退出码 0。实测产物 3,653,632 字节。
- 退出码：`0` 成功；`1` 任一步失败（go 不存在 / 目录缺失 / 构建失败 / 产物缺失 / `-h` 非 0）。

### 6.2 手写 go 命令

```powershell
cd core\netprobe
$env:GOPROXY='https://goproxy.cn,direct'
go build -trimpath -ldflags='-s -w' -o bin\netprobe.exe .\cmd\netprobe
.\bin\netprobe.exe -h
```

`core/netprobe/bin/` 已在 `.gitignore` 里（构建产物不入库）。

### 6.3 三平台交叉门禁（推荐用于 CI / 合并前自检）

```powershell
powershell -File scripts\check-cross.ps1                  # 五个目标逐个 go build + go vet
powershell -File scripts\check-cross.ps1 -SkipVet          # 只编不过 vet（更快）
powershell -File scripts\check-cross.ps1 -OutputDir D:\tmp\np
```

实测输出（2026-12-20，全部合入后）：

```text
[PASS] windows/amd64 build 3654144 B
[PASS] windows/amd64 vet
[PASS] linux/amd64 build 3506336 B
[PASS] linux/amd64 vet
[PASS] linux/arm64 build 3342496 B
[PASS] linux/arm64 vet
[PASS] darwin/amd64 build 3589376 B
[PASS] darwin/amd64 vet
[PASS] darwin/arm64 build 3382210 B
[PASS] darwin/arm64 vet
[cross] 通过 5/5
```

退出码：`0` 全过；`1` 任一目标 build/vet 失败（逐目标打印 `[PASS]/[FAIL]`，失败信息原样带出）。脚本进入前保存 `GOOS/GOARCH/CGO_ENABLED`、结束还原，只报错不抛异常，PowerShell 5.1 可用。

> 这一层只能证明"三个平台都编得过、vet 过得去"。真正能否探测要看权限，见 [§7](#7-在-linux--macos-上如何运行)。

---

## 7. 在 Linux / macOS 上如何运行

先把三平台的差异说清楚（这是三平台里唯一需要用户操心的地方——权限）：

| 能力 | Windows（x64） | Linux（x86_64 / arm64） | macOS（Intel / Apple Silicon） |
| :--- | :--- | :--- | :--- |
| 编译 | ✅ 本机实测 | ✅ 交叉编译 5/5；**产物在 WSL2 真机跑通** | ✅ 交叉编译通过（`darwin/amd64`、`darwin/arm64`） |
| 运行前提 | 无需任何特权 | 优先免 root（ping socket）；被 `ping_group_range` 禁掉时需 root / `CAP_NET_RAW` | **必须 root**（`sudo`） |
| 真实探测 | ✅ 实测（免管理员） | ✅ 实测：root、以及放开 `ping_group_range` 后的非 root 均通 | ⚠️ **未实机验证**（仓库没有 Mac 机器） |
| 权限不足时 | — | `exit 3` + `ICMP_PRIVILEGE_REQUIRED`，message 给出三种解法 | 同左，message 提示用 `sudo` |

一句话：**Windows 免特权；Linux 多数发行版免 root；macOS 要 `sudo`。** 权限不够时它会明确报错并给解法，不会假装测出一堆超时。

### 7.1 三平台的实现文件与权限模型

| 文件 | 构建约束 | 做法 | 特权要求 |
| :--- | :--- | :--- | :--- |
| `internal/probe/icmp_windows.go` | `windows` | `IcmpSendEcho`（`golang.org/x/sys/windows`），TTL / RTT 由系统回包给出 | 无 |
| `internal/probe/icmp_linux.go` | `linux` | 先 `SOCK_DGRAM + IPPROTO_ICMP`（ping socket）→ 失败则 `SOCK_RAW`；dgram 的 TTL 走 `IP_RECVTTL` 控制消息，raw 的 TTL 读 IP 头第 8 字节 | dgram：视 `net.ipv4.ping_group_range`；raw：root 或 `CAP_NET_RAW` |
| `internal/probe/icmp_darwin.go` | `darwin` | 同样 dgram → raw 兜底；raw 路径用 `IP_HDRINCL` 自己构造 IP 头 | **一律 root**（macOS 上普通用户拿不到 ICMP socket） |
| `internal/probe/icmp_packet.go` | 无（纯函数） | `icmpChecksum`、`parseIPv4HeaderTTL`：与平台无关，**三个平台都能跑单测** | — |
| `internal/probe/icmp_other.go` | `!windows && !linux && !darwin` | 其余平台（FreeBSD 等）仍是 stub：`NewPinger()` 恒返回 `ErrInitFailed` | — |

统一口径：套接字优先级是 dgram → raw，**两者都无权才报 `ErrPrivilegeRequired`**（只 wrap 它，不再叠加 `ErrInitFailed`），`cmd/netprobe/main.go` 先判权限、再判初始化失败，分别映射到 `ICMP_PRIVILEGE_REQUIRED` 与 `ICMP_INIT_FAILED`（退出码都是 3）。

### 7.2 在 Linux 上构建与运行

```bash
# Ubuntu/Debian 装 Go（>= 1.27）；已装可跳过
sudo apt-get install -y golang-go    # 或从 https://go.dev/dl/ 装官方包

cd core/netprobe
export GOPROXY=https://goproxy.cn,direct   # 国内网络必备，否则拉 x/sys 超时
CGO_ENABLED=0 go build -trimpath -ldflags='-s -w' -o bin/netprobe ./cmd/netprobe

./bin/netprobe -h                # 用法，退出码 0
./bin/netprobe -n 4 127.0.0.1    # 免 root 或需 sudo，取决于下面的 ping_group_range
```

**权限怎么判断**（一条命令）：

```bash
cat /proc/sys/net/ipv4/ping_group_range
```

| 取值 | 含义 | 怎么用 |
| :--- | :--- | :--- |
| `0 2147483647`（多数桌面发行版默认） | 所有组都能用 ping socket | **直接跑，免 root** |
| `1 0`（等于禁用，本机 WSL 就是这种） | 谁都拿不到 ping socket | `sudo ./bin/netprobe …`，或 `sudo setcap cap_net_raw+ep ./bin/netprobe` |

三种解法任选其一（都在实测里验过或等价的系统语义）：

```bash
sudo ./bin/netprobe -n 4 127.0.0.1                                   # 1) 直接用 root
sudo setcap cap_net_raw+ep ./bin/netprobe && ./bin/netprobe -n 4 ...  # 2) 给二进制 CAP_NET_RAW
sudo sysctl -w net.ipv4.ping_group_range="0 2147483647"               # 3) 放开 ping socket（重启失效）
```

权限都没有时的真实输出（`stdout` 0 字节，退出码 3）：

```bash
$ su nobody -s /bin/sh -c './bin/netprobe -n 1 127.0.0.1'
{"level":"fatal","code":"ICMP_PRIVILEGE_REQUIRED","message":"icmp privilege required: GOOS=linux; 需要 root 或 CAP_NET_RAW（或放开 net.ipv4.ping_group_range）; dgram socket: permission denied; raw socket: operation not permitted"}
$ echo $?
3
```

一个容易踩的坑：`sudo` 会重置 `PATH`/环境，若你用相对路径跑，写法是 `sudo ./bin/netprobe`；另外容器 / CI 里常见 `ping_group_range=1 0`，此时非 root 必然拿不到权限，这是内核配置而不是程序问题。

### 7.3 在 macOS 上构建与运行

```bash
# 1) 装 Go（brew 或官方 pkg 均可，需 >= 1.27）
brew install go

cd core/netprobe
export GOPROXY=https://goproxy.cn,direct
CGO_ENABLED=0 go build -trimpath -ldflags='-s -w' -o bin/netprobe ./cmd/netprobe

# 2) 必须用 sudo（macOS 上普通用户拿不到 ICMP socket）
sudo ./bin/netprobe -n 4 127.0.0.1
sudo ./bin/netprobe -n 3 weibo.cn
```

- **为什么必须 root**：macOS 上 `SOCK_DGRAM + IPPROTO_ICMP` 与 `SOCK_RAW` 都要求特权；系统自带的 `/sbin/ping` 本身就是 setuid root，所以平时"直接 ping 能通"不代表普通进程也能发 ICMP。
- 未以 root 运行时，行为与 Linux 的权限失败一致：`exit 3` + `ICMP_PRIVILEGE_REQUIRED`，message 提示用 `sudo`。
- 从 Windows 交叉编出的二进制拷到 Mac 上，首次运行可能被 Gatekeeper 拦（`killed: 9` / 无法验证开发者），解除隔离：`xattr -d com.apple.quarantine ./bin/netprobe` 后 `chmod +x`。
- **诚实声明**：本节命令与权限结论来自代码与 macOS 系统语义，**仓库没有 Mac 实机运行记录**；darwin 侧目前只验证到"交叉编译 5/5 通过 + 平台无关的 ICMP 报文纯函数单测在 Windows 上跑绿"。真机验收清单见 [§10](#10-已知限制与注意事项) 第 12 条。

### 7.4 实测输出（Linux，WSL2 真机跑 `linux/amd64` 产物）

```bash
$ ./bin/netprobe -n 4 127.0.0.1
Pinging 127.0.0.1 [127.0.0.1] with 32 bytes of data:
Reply from 127.0.0.1: bytes=32 time=<1ms TTL=64
Reply from 127.0.0.1: bytes=32 time=<1ms TTL=64
Reply from 127.0.0.1: bytes=32 time=<1ms TTL=64
Reply from 127.0.0.1: bytes=32 time=<1ms TTL=64

Ping statistics for 127.0.0.1:
    Packets: Sent = 4, Received = 4, Lost = 0 (0% loss),
...
$ echo $?
0
```

```bash
$ ./bin/netprobe -n 3 weibo.cn
Pinging weibo.cn [111.13.134.130] with 32 bytes of data:
Reply from 111.13.134.130: bytes=32 time=7ms TTL=54
Reply from 111.13.134.130: bytes=32 time=7ms TTL=54
Reply from 111.13.134.130: bytes=32 time=12ms TTL=54
...
$ echo $?
0
```

```bash
$ ./bin/netprobe -n 2 --format ndjson 127.0.0.1
{"type":"tick","schema_version":1,"run_id":"…","timestamp":1797756441724,"target":"127.0.0.1","protocol":"icmp","status":"ok","rtt_ms":0.107,"ttl":64}
{"type":"tick","schema_version":1,"run_id":"…","timestamp":1797756442727,"target":"127.0.0.1","protocol":"icmp","status":"ok","rtt_ms":0.113,"ttl":64}
{"type":"summary","schema_version":1,"run_id":"…","target":"127.0.0.1","protocol":"icmp","status":"completed",…,"loss_rate":0,"samples_sent":2,"samples_recv":2,"error":null}
```

- TTL 在 Linux 上来自 IP 头（raw 路径）或 `IP_RECVTTL` 控制消息（dgram 路径），与 Windows 的 `TTL=128` 起步不同（Linux loopback 常为 64/64 递减规则），这是对端协议栈给的，不是本工具计算的。
- 亚毫秒回包（`rtt_ms: 0.107`）说明 Linux 侧是纳秒时间戳直取，没有逐样本截毫秒（口径见 tech-spec §3.4.1）。
- 非 root 但 `ping_group_range` 已放开时走 dgram，实测同样 3/3、TTL=53（`weibo.cn`），说明免 root 路径真的可用。

### 7.5 从 Windows 交叉编译，再拷到对端

```powershell
cd core\netprobe
$env:GOPROXY='https://goproxy.cn,direct'
$env:CGO_ENABLED='0'

$env:GOOS='linux';  $env:GOARCH='amd64'; go build -trimpath -ldflags='-s -w' -o bin\netprobe-linux-amd64   .\cmd\netprobe
$env:GOOS='linux';  $env:GOARCH='arm64'; go build -trimpath -ldflags='-s -w' -o bin\netprobe-linux-arm64   .\cmd\netprobe
$env:GOOS='darwin'; $env:GOARCH='amd64'; go build -trimpath -ldflags='-s -w' -o bin\netprobe-darwin-amd64  .\cmd\netprobe
$env:GOOS='darwin'; $env:GOARCH='arm64'; go build -trimpath -ldflags='-s -w' -o bin\netprobe-darwin-arm64  .\cmd\netprobe
Remove-Item Env:GOOS,Env:GOARCH,Env:CGO_ENABLED
```

各目标产物体积（`scripts\check-cross.ps1` 默认参数、即不带 `-trimpath -ldflags` 的普通 `go build`）：

| 目标 | 字节数 | 说明 |
| :--- | ---: | :--- |
| `windows/amd64` | 3,654,144 | 与 `build-sidecar.ps1` 产物一致（都带 `-trimpath -s -w`） |
| `linux/amd64` | 3,506,336 | 拷过去 `chmod +x` 即可执行，行为见 7.4 |
| `linux/arm64` | 3,342,496 | 同上 |
| `darwin/amd64` | 3,589,376 | 未签名，需 `chmod +x`（可能还要 `xattr -d com.apple.quarantine`） |
| `darwin/arm64` | 3,382,210 | 同上 |

> 交叉编出来的 Linux 产物**是能真跑通的**（本 README 的 Linux 实测就是用它）；darwin 产物只验证过编译，未在 Mac 上运行。

### 7.6 在 Linux 上跑 `go test ./...`

`GOOS=linux go vet ./...` 退出 0；`go test` 分两种情况：

| 运行身份 | 结果 |
| :--- | :--- |
| root，或 `ping_group_range` 已放开 | ✅ `go test ./... -count=1` 全绿；`internal/probe` 的 15 个用例全 PASS（含 7 个 `TestLinux*` 平台用例） |
| 非 root 且 ping socket 被禁 | ✅ 依赖真实 ICMP 句柄的用例统一 **SKIP**（`newPingerOrSkip`），其余用例照常 PASS，`go test ./...` 整体退出 0。2026-12-20 R4 起不再出现 FAIL（此前 `TestNewPingerAndCloseIsIdempotent`、`TestPingAfterClose` 缺权限守卫，已修） |

所以无特权容器里也可以把 `go test ./...` 当门禁用：只会看到 SKIP，不会红。

### 7.7 非 Windows 侧尚无 `build-sidecar.sh`

仓库里只有 PowerShell 脚本（`build-sidecar.ps1` / `smoke-ping.ps1` / `check-cross.ps1`）。Linux / macOS 侧目前就是 [7.2](#72-在-linux-上构建与运行) / [7.3](#73-在-macos-上构建与运行) 那两段 `go build`；等价的 `.sh` 脚本在 backlog 里（未排期）。

---

## 8. 测试

### 8.1 单元测试（不联网，可离线跑）

```powershell
cd core\netprobe
$env:GOPROXY='https://goproxy.cn,direct'
go vet ./...
go test ./... -count=1
```

实测：`go build ./...`、`go vet ./...` 均退出 0；`go test ./...` 六个包全 `ok`，共 **60 个顶层用例**（含子用例上百条；R3 新增 Linux 平台用例 7 条 + ICMP 报文纯函数用例，R4 新增 `TestLinuxPacketChecksumBuild` 固定向量回归用例，Windows 侧可见数为 60）。

| 包 | 测什么 |
| :--- | :--- |
| `internal/cli` | 参数解析与校验：默认值、粘连/等号写法、范围上下界、`-n`/`-t` 互斥、多目标拒绝、URL 与 IPv6 处理、`-h` → `ErrHelp`、错误优先级（未知参数 > 目标格式 > 数值范围 > 互斥）；`Usage()` 含退出码三行与「平台说明」两行 |
| `internal/probe` | ICMP 单包探测：loopback 连续 3 包全 `ok` 且回填 `Seq`/`Size`/`Target`/`Addr`/`At`、`TTL>0`；`192.0.2.1`（TEST-NET-1）只能是 `timeout`/`unreachable` 且 `Err=nil`；`Close()` 后再 `Ping` 返回 `StatusError` 且不 panic；ctx 已取消时不发系统调用；0 载荷可探测；`ResolveIPv4` 覆盖 IPv4 直通、`localhost`、以及 `::1`/带端口/带路径/超长标签等必须报错的输入。Linux 专有 7 例（`TestLinux*`，仅 `linux` 编译）：loopback、seq 不串包、黑洞超时、Close 后报错、ctx 取消、0 载荷、非法参数。平台无关 5 例：`icmpChecksum`（空/已知向量/奇数长度/回填后重算为 0）、`parseIPv4HeaderTTL`（IHL=5/6、版本非 4、IHL<5、截断） |
| `internal/stats` | 统计口径：`loss_rate`、`LossPercent` 四舍五入、p95 最近秩（`100` 个样本 → `95ms`、`20` 个 → `19ms`）、`Avg` 纳秒精确（**不许逐样本截毫秒**：2 个 1.6ms 样本必须得 `1.6ms` 而不是 `1ms`）、全失败时四个时长全 0 且 `HasRTT=false`、入参切片不被原地排序或改写 |
| `internal/output/text` | 逐字符格式：header/packet/footer、`<1ms` 规则、恰好 1ms 不退化为 `<1ms`、0ms、超时行、不可达行、`StatusError` 不写字节 |
| `internal/output/ndjson` | 逐字符整行比对、键集合（tick 9 / summary 16 / error 8）、`schema_version` 紧跟 `type`、`null` 不填 0、3 位小数、不转义 HTML、写失败传播 |
| `cmd/netprobe` | 端到端 `run()`：`-h` → 0、无目标 → 2、`-n 0` → 2、非法格式 → 2、loopback 全通、不可达全超时、UUID v4 形状、`classifyPingerInitError` 三条分支（权限 → `ICMP_PRIVILEGE_REQUIRED`；初始化失败 → `ICMP_INIT_FAILED`；其他 → 兜底） |

> 改了断言想让测试"通过"之前，先做一次**反向验证**：故意把被测逻辑改错应能跑出 FAIL，再改回。这是本仓库的常规做法（PM 验收时会抽检）。

### 8.2 真机冒烟（需要网络，不进 `go test`）

```powershell
powershell -File scripts\smoke-ping.ps1                                     # 默认 weibo.cn / mi.cn / 360.cn，各 -n 4
powershell -File scripts\smoke-ping.ps1 -Targets weibo.cn -Count 3          # 只测一个目标
powershell -File scripts\smoke-ping.ps1 -Exe D:\tmp\np\netprobe.exe         # 换被测 exe
```

- 参数：`-Targets`（默认 `weibo.cn, mi.cn, 360.cn`）、`-Count`（默认 4）、`-Exe`（空 = 仓库内 `core\netprobe\bin\netprobe.exe`，不存在时先调 `build-sidecar.ps1`）。
- 断言：text 模式下退出码 0、含 `Pinging <target> [`、含 `Sent = <Count>`、至少一行 `bytes=… time…`；随后对第一个目标跑 `--format ndjson -n 2`，逐行 `ConvertFrom-Json` 校验键集合、`status` 与 `rtt_ms` 的一致性、末行 `summary` 且 `samples_sent=2`。
- 退出码：`0` 全过；`1` 任一失败。逐目标打印 `[PASS]` / `[FAIL]`。
- **为什么单独做脚本**：它依赖本机网络与被测目标的 ICMP 策略（公司网/校园网可能整体拦 ICMP），放进 `go test` 会变成偶发红灯，不能作为合并门禁。

实测（2026-12-20，Windows 11 / 普通用户）：

```text
[PASS] weibo.cn text ok（回包 4 行）
[PASS] mi.cn text ok（回包 4 行）
[PASS] 360.cn text ok（回包 4 行）
[PASS] weibo.cn ndjson ok（tick 键集合/status↔rtt_ms 一致、末行 summary samples_sent=2）

[smoke] 全部通过
```

---

## 9. 目录与包职责

```text
core/netprobe/
├── go.mod / go.sum              # 独立模块：netqualitycheck/netprobe，唯一依赖 golang.org/x/sys
├── README.md                    # 本文件
├── cmd/netprobe/main.go         # 装配层：cli → probe → stats → output，管退出码、Ctrl+C、stderr 单行 JSON
├── cmd/netprobe/main_test.go
└── internal/
    ├── cli/                     # 参数解析与校验（不碰 DNS、不碰网络、不渲染输出）
    ├── probe/                   # ICMP 单包探测（见下表：四平台实现 + 平台无关报文工具）
    ├── stats/                   # 纯函数统计：loss / min / avg / max / p95
    └── output/
        ├── text/                # 人读文本（仿 ping.exe）
        └── ndjson/              # NDJSON 事件（给桌面端）
```

`internal/probe` 的文件分工（构建约束决定谁进哪个平台的二进制）：

| 文件 | 构建约束 | 职责 |
| :--- | :--- | :--- |
| `icmp_windows.go` | `windows` | `IcmpSendEcho`，免管理员 |
| `icmp_linux.go` | `linux` | ping socket 优先 / raw 兜底，dgram 用 `IP_RECVTTL`、raw 读 IP 头 TTL |
| `icmp_darwin.go` | `darwin` | 同序 dgram → raw，raw 用 `IP_HDRINCL` 自建 IP 头 |
| `icmp_packet.go` | 无 | `icmpChecksum` / `parseIPv4HeaderTTL` 纯函数，三平台都能跑单测 |
| `icmp_other.go` | `!windows && !linux && !darwin` | 其余平台 stub，`NewPinger()` 恒返回 `ErrInitFailed` |
| `probe.go` / `probe_test.go` | 无 | `Pinger` 接口、`Request`/`Reply`/`Status*`、sentinel 错误（`ErrInitFailed` / `ErrPrivilegeRequired`）、DNS 解析与跨平台用例 |

分层原则：`cmd` 只做装配，四个 `internal` 包各自单一职责、互不反向依赖；`text` 与 `ndjson` 都不 import `stats`，统计值由调用方按扁平结构体传进来。

> **只能当二进制用**：`internal/` 在 Go 里禁止跨模块引用，所以本模块**不对外提供可 import 的 Go API**。要复用它，走 `cmd/netprobe` 的 CLI 契约（参数 + 输出 + 退出码），这也是桌面端 Sidecar 的用法。

---

## 10. 已知限制与注意事项

1. **目标拦 ICMP ≠ 工具坏了**：目标侧或中间设备丢弃 ICMP 时表现为持续 `Request timed out.` + 100% loss，退出码仍是 0。判断"是工具问题还是网络问题"，先 `netprobe 127.0.0.1`（loopback 必通）。
2. **loopback 的 RTT 精度**：Windows 对 loopback 回包的 `RoundTripTime` 可能恒为 0，本机 `time.Now()` 分辨率约 518µs。实现按「`RoundTripTime` → QPC 兜底 → `time.Since`」三级取值，所以 loopback 常见 `time=<1ms`、`rtt_ms` 是 `0.3~0.5` 这类小数，属正常。
3. **`ttl` 依赖系统回包**：拿不到就输出 `null`，不臆造 `0`。
4. **不做 IPv6**：`::1`、`[::1]`、带 zone 的地址一律 `TARGET_INVALID`。
5. **域名校验偏严**：`_` 与非 ASCII（含中文、未转 punycode 的 IDN）会被拒；如需支持属后续版本。
6. **非法 IPv4 字面量**（如 `999.999.999.999`）不在参数层拦，由解析失败兜底成 `DNS_RESOLVE_FAILED`（退出码 1）。
7. **`-t` 只能靠 `Ctrl+C` 停**：中断后会照常打印统计块，退出码 0。
8. **非 Windows 需要相应权限**：Linux 若 `net.ipv4.ping_group_range` 禁用了 ping socket（如 `1 0`）且未给 `CAP_NET_RAW`，非 root 会被拒；macOS **一律需要 root**。被拒时的表现是 `exit 3` + `ICMP_PRIVILEGE_REQUIRED`，message 里带该平台的解法，不会假装超时。详见 [§7](#7-在-linux--macos-上如何运行)。
9. **`core/netprobe/bin/` 不入库**：需要可执行文件就自己跑一次构建脚本（或 `go build`）。
10. **macOS 侧未真机验证**：`darwin` 只做到交叉编译（arm64 / amd64 均过）+ 平台无关纯函数单测在 Windows 上跑绿；`icmp_darwin_test.go` 需 `darwin` 才能编译执行，尚未在 Mac 上跑过。真机验收项：① 非 root 应报 `ICMP_PRIVILEGE_REQUIRED` 且 stdout 0 字节；② `sudo` loopback 3/3、`TTL>0`、`RTT` 亚毫秒不截断；③ `192.0.2.1` 全超时退出 0；④ `go test ./internal/probe` 全绿。
11. **Linux 非 root 跑 `go test ./...` 会 SKIP 若干用例**（2026-12-20 R4 起）：依赖真实 ICMP 句柄的用例统一走 `newPingerOrSkip`，权限不足时打印原因并 SKIP，整体退出码 0；root 或放开 `ping_group_range` 时全部真实执行并通过（已实测 15/15）。
12. **非 Windows 侧尚无 `build-sidecar.sh`**：Linux / macOS 构建目前只有手工 `go build`（见 [§7.2](#72-在-linux-上构建与运行) / [§7.3](#73-在-macos-上构建与运行)）。
13. **dgram 路径不识别 ICMP 不可达**：Linux / macOS 的 ping socket 分支未订阅 `IP_RECVERR`，真实 ICMP type 3 通常进错误队列而不进数据通道，因此表现为 `timeout` 而非 `unreachable`；raw 分支能识别 type 3，但未校验其内嵌原始请求的归属（多目标高噪声场景理论上可能误判）。两条都在 backlog。
14. **raw 路径未核对回包校验和**：Linux / macOS 的 raw 分支用 type + id + seq + 载荷 pattern 四重过滤，不校验收到的 ICMP 校验和。

---

## 11. 相关文档

| 文档 | 内容 |
| :--- | :--- |
| [README.md](../../README.md) | 仓库总览：这是什么、能做什么、快速开始与文档导航 |
| [docs/development.md](../../docs/development.md) | 开发指南：环境准备、构建、门禁、脚本、常见故障 |
| [docs/tech-spec.md](../../docs/tech-spec.md) §3.1 | CLI 参数表、text 输出规范、`stderr` 约定、退出码 |
| [docs/tech-spec.md](../../docs/tech-spec.md) §3.4 / §3.4.1 | NDJSON 事件结构与精度换算口径（3 位小数、亚毫秒、`null` 规则） |
| [docs/tech-spec.md](../../docs/tech-spec.md) §3.5 | 错误码表与退出码映射 |
| [shared/protocol/ndjson.schema.json](../../shared/protocol/ndjson.schema.json) | 逐行事件 JSON Schema（draft 2020-12） |
| [shared/protocol/error-codes.md](../../shared/protocol/error-codes.md) | 错误码全集（含 Rust 侧码）与映射表 |
| [shared/protocol/samples/](../../shared/protocol/samples/) | `tick` / `summary` / `error` NDJSON 样例 + text 参考输出 |
| [docs/mvp-scope.md](../../docs/mvp-scope.md) §6.1 | MVP-A 的命令行手测清单（含跨平台 3 条，验收口径） |
