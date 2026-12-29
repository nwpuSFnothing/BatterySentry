# BatterySentry

[重构进度](docs/refactoring-progress.md) · [迁移计划与验收标准](docs/egui-migration-plan.md) · [设备支持](SUPPORTED_DEVICES.md) · [设备包维护](#设备包)

## 便携 ZIP

解压整个 Windows x64 ZIP 到同一目录，再运行 `BatterySentry.exe`，不需要安装器。两个 EXE 必须来自同一份 ZIP；设置仍存于 `%LOCALAPPDATA%\BatterySentry\settings.toml`。见[使用、升级和退回说明](docs/portable-release.md)。

## 功能

BatterySentry 是基于 Rust、Win32 和 Direct2D/DirectWrite 的 Windows 10/11 无线外设电量工具，可在任务栏和设备面板显示电量及充电状态，支持手动与定时刷新、历史读数缓存、开机自启、托盘图标开关、窗口缩放和设备列表滚动。

任务栏电量组件的整个矩形区域都可以操作，包括设备名称、电量数字和行间空白。双击打开或关闭主窗口，最小化时双击恢复。单击在系统双击判定时间结束后刷新一次，右击打开主窗口。关闭窗口只退出前台进程；要停止监控，请在设置页选择“退出 BatterySentry”。

## 读数与重连

电量超过 30 分钟没有新测量时，宿主会清除旧值，不会为此唤醒外设。收到 Windows 设备拓扑变化通知后，宿主先撤下旧读数，合并 1 秒内的通知再重新扫描。由于系统广播不一定能指出具体设备，插拔其他设备也可能使电量短暂消失。休眠恢复和设备包重载成功后也会重新确认设备。没有系统通知、接收器路径不变的无线换绑仍可能无法识别。

## 登录时启动

在 **设置 → Windows 集成 → 登录时启动** 开启或关闭。开启后，Windows 任务计划程序在当前用户登录约 5 秒后以普通权限运行 `BatterySentry.exe --background`，不弹出主窗口。关闭会删除本程序的登录任务，不中断当前进程。实际显示时间还取决于系统和任务栏是否就绪。

旧版已启用的启动快捷方式在首次运行同路径新版时自动迁移。若把程序移到新目录，或换用另一个版本，请从新位置启动并手动打开「登录时启动」：已有的 BatterySentry 自启任务会更新到当前路径，即使旧程序已删除也可以接管。读取设置或关闭开关不会改动指向其他安装的任务；无关的同名任务也不会被覆盖。可在 `taskschd.msc` 的任务计划程序库中查找 `BatterySentry_AutoStart_` 开头的任务。原理见[四种 Windows 自启动方式](docs/blog/windows-autostart.md)。

## 支持的设备

| 设备 | 接收器 VID:PID | HID 接口 |
| --- | --- | --- |
| ATK 鼠标（接收器名称为 NK Mouse） | `373B:1216` | Usage Page `FF05`，64 字节报告 |
| AULA F87 Pro 键盘 | `3554:FA09` | Usage Page `FF02`，Usage `0002`，20 字节报告 |

还支持罗技、雷蛇、ROG、赛睿、HyperX、海盗船及多种国产外设的接收器查询；设备结果逐台更新，新增型号尚未逐台实物验证。完整范围与限制见 [设备支持说明](SUPPORTED_DEVICES.md)，资料来源见 [第三方说明](THIRD_PARTY_NOTICES.md)。

## 设备包

宿主 `BatterySentry.exe` 自带默认设备库。已有协议的型号和匹配规则可通过 EXE 旁的 `devices/<厂商>/*.toml` 更新，无需重新编译。用 `BatterySentry.exe --check-devices` 离线校验，再从主窗口右上角的设置 → 重载设备包 或用 `BatterySentry.exe --reload-devices` 请求重载。命令等待运行中的宿主实际提交后才返回成功；忙、校验失败、超时等情况返回非零。校验或读取失败保留原设备库；超时表示结果未知，不会自动重试。

独立打包使用 `scripts/package-devices.ps1`；ZIP 随附[设备包使用说明](docs/device-pack-usage.md)。

## 开发方向

原生任务栏电量区常驻，唯一主窗口由独立 egui 进程按需启动。两者均使用 CPU 软件绘制。宿主采用混合架构：Win32 负责窗口与任务栏，Tokio 单线程运行时协调后台命令和定时任务，Windows 原生重叠 I/O 负责被动监听。同步扫描与设备包重载移出运行时线程。详见[迁移计划](docs/egui-migration-plan.md)。

## 项目目录

| 路径 | 用途 |
| --- | --- |
| `Cargo.toml`、`Cargo.lock`、`build.rs` | Workspace、锁定版本与主程序 Windows 资源构建 |
| `src/main.rs`、`src/cli.rs`、`src/app/` | 程序入口、命令行、窗口生命周期与后台刷新 |
| `crates/battery-core/` | 平台无关的电量模型、协议解析和刷新合并逻辑 |
| `crates/battery-hid/`、`devices/` | Windows HID、XInput、扫描缓存、接收器协议、设备包校验与内置设备库构建 |
| `crates/battery-ipc/` | 父子进程本地管道协议、版本和帧大小校验 |
| `crates/battery-ui/` | 独立 egui CPU 窗口，提供宿主连接模式和离线预览模式 |
| `src/taskbar.rs`、`src/taskbar/` | 原生任务栏布局与 Direct2D/DirectWrite 软件绘制 |
| `assets/`、`images/` | 构建资源和说明截图；两个 EXE 共用 `assets/BatterySentry.ico`，可用 `scripts/render-app-icon.ps1` 重新生成 |
| `docs/`、`licenses/` | 维护指南、架构记录和许可 |
| `scripts/package-portable.ps1` | 构建双 EXE 和归档应用许可，生成便携 ZIP |
| `scripts/package-devices.ps1` | 独立校验和打包设备库 |
| `target/` | Cargo 本地构建输出，不随源码分发 |

## 从源码构建

在 Windows 上安装支持 Rust 2024 的 MSVC 工具链、Visual Studio C++ 构建工具和 Windows SDK。在包含 `Cargo.toml` 的目录执行：

```powershell
cargo test --workspace --locked
cargo build --release --locked
.\target\release\BatterySentry.exe --check-devices .\devices
```

默认构建生成 `target/release/BatterySentry.exe` 和 `target/release/BatterySentry-ui.exe`，请一起部署。宿主只从 **EXE 所在目录** 读取外部 `devices/`，不从当前工作目录读取；没有外部包时使用内置库。

### 启动与退出

先退出正在运行的 BatterySentry，再从项目根目录执行：

```powershell
.\target\release\BatterySentry.exe
```

两个 EXE 必须来自同一次构建并放在同一目录。`--background` 只启动任务栏和采集，之后可从任务栏打开窗口。主程序与前台仅通过继承的本机管道收发数据，前台不会再次打开设备。

- 关闭主窗口、Alt+F4 或设备页 Esc 只退出前台。任务栏仍由宿主绘制，单击刷新、双击开关或还原、右击打开或还原。
- 右上角“设置”可以修改刷新周期、查看当前设备库并重载 EXE 旁的 `devices/`。设置页显示当前宿主内的生效版本（从 `#1` 开始）。重载成功递增版本；校验失败保留原设备库和版本，修复后可再次重载。设置页的“退出 BatterySentry”或主程序 `--quit` 停止整个应用。`--quit` 等待同一安装、同一桌面的宿主退出并确认退出码；没有宿主时直接成功，无法确认退出时返回非零，不强制结束宿主。PowerShell 脚本可用 `Start-Process .\BatterySentry.exe -ArgumentList '--quit' -Wait -PassThru` 检查 `ExitCode`。
- 宿主将刷新周期、托盘开关和普通窗口的客户区逻辑尺寸保存到 `%LOCALAPPDATA%\BatterySentry\settings.toml`。没有 TOML 时使用默认值，不读取或迁移旧 `settings.ini`。现有 TOML 损坏时本次启动使用默认值，但不会自动覆盖原文件；可修复或移走该文件后重启。最小化和最大化不覆盖正常尺寸，关窗前会尽力提交最后一次调整。
- 缺少前台 EXE 或启动握手失败时，宿主提示错误并继续监控。恢复同版本前台文件后，从任务栏重新打开即可。

### CPU 主窗口预览（开发用）

```powershell
cargo run --release --locked -p battery-ui -- --preview
cargo run --release --locked -p battery-ui -- --benchmark
cargo run --release --locked -p battery-ui -- --smoke-test
```

预览使用示例读数，不连接宿主、不访问 HID、不写配置。按 Esc 从设置返回列表，再按 Esc 关闭。`--benchmark` 在内存中绘制三种缩放比例，报告包含字体初始化的首帧和 40 次更换读数的重绘耗时，不含窗口创建和系统呈现。`--smoke-test` 打开真实窗口，首次提交后约 2 秒自动退出，报告首帧时间和呈现帧数。请勿将预览程序作为正式版本分发。

## 界面

主窗口采用 Fluent 风格，跟随 Windows 浅色／深色模式。设备页右上方可刷新电量，紧凑列表用文字区分充电、低电量、缓存和过期状态；只有实时的百分比读数才显示电量条。设置入口在窗口右上角，刷新间隔、Windows 集成、设备包和后台监控分别分组。关闭窗口不影响原生任务栏电量显示。

以下为旧版本历史截图。

- 主界面

![image-20261204185844563](./images/image-20261204185844563.png)

- 状态栏

![image-20261204185906699](./images/image-20261204185906699.png)

## 许可

原创部分采用 [MIT 许可](LICENSE)；保留的第三方资料继续附带各自的来源与许可。来源、修改及完整第三方声明见 [第三方说明](THIRD_PARTY_NOTICES.md)。宿主已嵌入许可与来源说明，可运行 `BatterySentry.exe --licenses` 查看。
