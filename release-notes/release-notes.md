# 打包与发布流程（Windows）

本文记录把本项目做成**可分发给别人**的 Windows 产物的完整步骤，以及每个坑的实际解法。命令都在仓库根目录执行（PowerShell）。

产物不区分「开发机」和「发布机」——任何一台装好工具链的 Windows 都能照着重跑一遍。

---

## 1. 本版产物

| 文件 | 大小 | 用途 |
| --- | --- | --- |
| `release-notes/dist/NetQuality.exe` | 4.31 MB | **安装包**（NSIS）：双击安装，带开始菜单与卸载入口 |
| `release-notes/dist/NetQuality.zip` | 5.78 MB | **免安装版**：解压即用，目录内是 `NetQuality/` |

免安装包内：

| 文件 | 大小 | 说明 |
| --- | --- | --- |
| `NetQuality/NetQuality.exe` | 11.91 MB | 主程序，前端资源已内嵌 |
| `NetQuality/netprobe-x86_64-pc-windows-msvc.exe` | 3.48 MB | 探测内核（sidecar），**必须与主程序同目录** |
| `NetQuality/LICENSE.txt` | — | GPL-3.0 全文 |
| `NetQuality/使用说明.txt` | — | 面向使用者的三步说明 |

SHA256（发布时贴到 Release 页面，方便下载者校验）：

```
B1DCC9DF50D0BF02D8D78BCC0034F2133DE1EAEBEEB1106AACDF4B2F77D2DBDC  NetQuality.exe
C75A4CD88DC82EDCB36EA454114D48D1CBAD008E13450C35C3A16A49074CEB51  NetQuality.zip
```

> 重新打包后这两个值一定会变，以 `Get-FileHash` 的实际输出为准。

---

## 2. 一次性环境

| 工具 | 版本要求 | 本次实测 |
| --- | --- | --- |
| Node.js | 22+ | v22.23.2 |
| Rust | stable（MSVC 工具链） | cargo 1.100.1 |
| Go | 1.27+ | go1.27.5 windows/amd64 |
| Visual Studio Build Tools | 含 C++ 生成工具 | 已装 |
| WebView2 运行时 | Win10 1803+ 需装，Win11 自带 | 已装 |

打包不需要手动装 NSIS：`tauri build` 会自己下载 NSIS 3.13 与 `nsis_tauri_utils` 插件到 `%LOCALAPPDATA%\tauri`。**这一步需要能访问 GitHub**（见 §6 的坑）。

---

## 3. 打包步骤

### 3.1 编内核，并放到桌面端期望的位置

```powershell
powershell -File scripts\build-sidecar.ps1
Copy-Item core\netprobe\bin\netprobe.exe `
          apps\desktop\src-tauri\binaries\netprobe-x86_64-pc-windows-msvc.exe -Force
```

`binaries/` 这个目录被 `.gitignore` 忽略，所以**每次换机器/清仓库后都要重做这一步**。文件名必须是 `netprobe-<target-triple>.exe`，写错名字的后果是：程序能启动，但一个包也发不出去。

缺这个文件时 `build.rs` 只打一条 `cargo:warning`，不会让编译失败——很容易带着空内核打出一个"能开窗但不采集"的包。

### 3.2 装依赖并打包

```powershell
cd apps\desktop
npm install
npm run tauri build
```

耗时参考：冷编译约 3 分钟（`Finished release profile in 2m 56s`），有缓存时约 40 秒。

`npm run tauri build` 内部依次做四件事：`npm run build`（tsc 类型检查 + vite 打包）→ `cargo build --release` → 给 exe 打 bundle 标记 → 跑 `makensis` 生成安装包。

### 3.3 取产物

| 产物 | 路径 |
| --- | --- |
| 主程序 exe | `apps/desktop/src-tauri/target/release/netqualitycheck-desktop.exe` |
| 安装包 | `apps/desktop/src-tauri/target/release/bundle/nsis/Network Quality Check_0.1.0_x64-setup.exe` |

安装包文件名由 `tauri.conf.json` 的 `productName` + `version` 拼出来（`Network Quality Check` + `0.1.0`），**不是**仓库里写死的。

### 3.4 组织发布目录

```powershell
# 安装包改名
Copy-Item 'apps\desktop\src-tauri\target\release\bundle\nsis\Network Quality Check_0.1.0_x64-setup.exe' `
          'release-notes\dist\NetQuality.exe' -Force

# 免安装版：主程序 + sidecar + 许可证 + 说明
New-Item -ItemType Directory -Force -Path 'release-notes\dist\NetQuality' | Out-Null
Copy-Item 'apps\desktop\src-tauri\target\release\netqualitycheck-desktop.exe' `
          'release-notes\dist\NetQuality\NetQuality.exe' -Force
Copy-Item 'apps\desktop\src-tauri\binaries\netprobe-x86_64-pc-windows-msvc.exe' `
          'release-notes\dist\NetQuality\' -Force
Copy-Item 'LICENSE' 'release-notes\dist\NetQuality\LICENSE.txt' -Force

# 压缩
Compress-Archive -Path 'release-notes\dist\NetQuality' `
                 -DestinationPath 'release-notes\dist\NetQuality.zip' -CompressionLevel Optimal -Force
```

`Compress-Archive` 会把整个 `NetQuality` 目录包进去，解压后是 `NetQuality\NetQuality.exe`，不会把文件撒一桌面。

### 3.5 校验

```powershell
Get-FileHash 'release-notes\dist\NetQuality.exe','release-notes\dist\NetQuality.zip' -Algorithm SHA256
```

---

## 4. 发布前自检

安装包与免安装包**都要**过一遍：

1. **免安装版能独立跑**：把 `release-notes\dist\NetQuality` 整个目录复制到别处（比如桌面临时目录），双击 `NetQuality.exe`。
   - 窗口出现 → 主程序 OK；
   - 任务管理器里出现 **10 个** `netprobe-x86_64-pc-windows-msvc.exe` → sidecar 找到并启动了；
   - 界面上出现真实数字、不是全 0 → 采集真的在跑。
2. **退出无残留**：托盘右键「退出」后，主程序与 10 个 netprobe 进程都应消失。
3. **安装包**：双击安装（默认装到 `%LOCALAPPDATA%\Programs\Network Quality Check`），装完从开始菜单启动，重复第 1 步的三条检查，最后用控制面板卸载确认能卸干净。
4. **SmartScreen**：未签名的 exe 在新机器上会弹「Windows 已保护你的电脑」，这是预期行为，见 §7。

本次实测：免安装版在独立目录启动成功，窗口正常、10 个内核进程全部拉起、界面有实时数字；退出后无残留。

---

## 5. 发布到 GitHub

`release-notes/dist/` 里的二进制**不进仓库**（已在 `.gitignore` 里整目录忽略），走 Release 附件：

1. 打标签（若还没打）：`git tag -a v1.0.0 -m "v1.0.0"` 并 `git push origin v1.0.0`。
2. GitHub → Releases → Draft a new release → 选该 tag。
3. 标题填 `v1.0.0`，正文粘 `release-notes/v1.0.0.md` 的内容。
4. 附件上传 `NetQuality.exe`、`NetQuality.zip`，正文末尾贴 SHA256。

不建议把 4 MB 的安装包直接提交进 git：仓库会永久膨胀，且每次重打包都多一份历史。

---

## 6. 打包时会遇到的坑

### 6.1 NSIS 下载失败（最常见）

`tauri build` 第一次跑会打印：

```
Downloading https://github.com/tauri-apps/binary-releases/releases/download/nsis-3.13/nsis-3.13.zip
```

然后可能失败为：

| 报错 | 含义 | 解法 |
| --- | --- | --- |
| `failed to bundle project: timeout: global` | 下载超时（GitHub 直连不稳） | 重试；或手动下载后放进缓存（见下） |
| `failed to bundle project: 拒绝访问。(os error 5)` | 解压到 `%LOCALAPPDATA%\tauri` 时被杀软/重定向拦住，目录处于半成品状态 | 删掉 `%LOCALAPPDATA%\tauri` 整个目录，重来 |

手动放进缓存的做法（可靠）：

```powershell
$zip = Join-Path $env:TEMP 'nsis-3.13.zip'
Invoke-WebRequest 'https://github.com/tauri-apps/binary-releases/releases/download/nsis-3.13/nsis-3.13.zip' -OutFile $zip
Remove-Item "$env:LOCALAPPDATA\tauri" -Recurse -Force -ErrorAction SilentlyContinue
Expand-Archive -LiteralPath $zip -DestinationPath "$env:LOCALAPPDATA\tauri"
& "$env:LOCALAPPDATA\tauri\nsis-3.13\Bin\makensis.exe" /VERSION   # 应打印 v3.13
```

放好后重跑 `npm run tauri build -- --bundles nsis`，它会跳过下载。注意 `nsis_tauri_utils.zip` 仍要联网取一次（缓存在同一目录），这一步下不动就得换网络环境。

### 6.2 `cargo` / `go` 不在 PATH

在只装了 IDE、没把工具链写进系统 PATH 的机器上，`npm run tauri build` 会报 `failed to run 'cargo metadata' ... program not found`。临时补 PATH：

```powershell
$env:PATH = "$env:USERPROFILE\.cargo\bin;C:\Program Files\Go\bin;" + $env:PATH
```

### 6.3 输出文件名冲突警告

```
warning: output filename collision at ...\netquality_desktop.pdb
```

这是 bin 与 lib 同名（Tauri v2 模板的默认结构）导致的 pdb 覆盖警告，**不影响产物**，可以忽略。

### 6.4 `EBUSY ... src-tauri` / 打包中途失败

打包前先关掉正在跑的桌面端与 10 个 netprobe 进程，否则 release 目录里的 exe 被占用会写不进去：

```powershell
Get-Process -Name 'NetQuality','netqualitycheck-desktop','netprobe*' -ErrorAction SilentlyContinue | Stop-Process -Force
```

### 6.5 打包慢的错觉

`vite` 会在 6 秒内跑完，剩下全是 Rust 链接时间。第一次约 3 分钟是正常的，别以为卡死了。

### 6.6 子进程控制台窗口（黑窗闪现）

主程序是 GUI 子系统，**没有控制台可以继承**，因此它每 spawn 一个控制台程序（`netprobe.exe`、`taskkill`、`tasklist`），Windows 就会新建一个控制台窗口。不显式隐藏的话，启动时 14 个身份探测 + 运行期 10 个内核进程会连续闪出十几个黑框，观感极差。

约定：**所有 `Command` 在 spawn 前必须过一遍 `sidecar::hide_console`**（内部设 `CREATE_NO_WINDOW = 0x0800_0000`）。新增 spawn 点时不要自己写 `creation_flags`，调用这个函数，非 Windows 平台的分支它已经处理好了。

验证方式：枚举可见的控制台窗口，启动全过程应为 0。

```powershell
# 判断"有没有弹窗"要看可见窗口数，不要数 conhost 进程
# CREATE_NO_WINDOW 仍会创建 conhost，只是不显示窗口，conhost 计数会恒定偏差，不能当指标
EnumWindows → 统计 class == 'ConsoleWindowClass' 且 IsWindowVisible == true 的窗口
```

---

## 7. 已知限制（写给下载者）

- 未做代码签名：SmartScreen 会拦，需「更多信息 → 仍要运行」。
- 仅 Windows x64。
- 安装包体积 4 MB 左右是 LZMA 压缩后的结果；解压后主程序 11.91 MB（含内嵌前端）＋内核 3.48 MB。
- 免安装版的 `netprobe-x86_64-pc-windows-msvc.exe` **不能少、不能改名**：主程序按"自身目录 + 这个文件名"去找内核。

## 8. 后续可做

- 代码签名（EV 证书或 Azure Trusted Signing），消除 SmartScreen 警告。
- `bundle.targets` 增加 `msi`，覆盖企业批量部署场景。
- Tauri 自动更新（`tauri-plugin-updater`）与 `latest.json`。
- 把 §3 的步骤收进 `scripts\package.ps1`，一条命令产出 dist。
