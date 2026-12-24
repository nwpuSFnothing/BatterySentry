# BatterySentry

[当前设计](docs/ARCHITECTURE.md) · [开发计划与验收状态](docs/plans/architecture-v1.2.md) · [设备支持](SUPPORTED_DEVICES.md) · [设备包维护](docs/DEVICE_PACKS.md)

## 功能

BatterySentry 是基于 Rust、Win32 和 Direct2D/DirectWrite 的 Windows 10/11 无线外设电量工具，可在任务栏和设备面板显示电量及充电状态，支持手动与定时刷新、历史读数缓存、开机自启、托盘图标开关、窗口缩放和设备列表滚动。

任务栏电量组件的整个矩形区域都可以操作，包括设备名称、电量数字和行间空白。双击显示或隐藏主窗口，最小化时双击恢复。单击在系统双击判定时间结束后刷新一次，右击打开主窗口。隐藏窗口不退出程序；要退出请点击主窗口底部的 Exit。

## 登录时启动

在 **Settings → Launch at sign-in** 开启或关闭。开启后，Windows 任务计划程序在当前用户登录约 5 秒后以普通权限运行 `BatterySentry.exe --background`，不弹出主窗口。关闭会删除本程序的登录任务，不中断当前进程。实际显示时间还取决于系统和任务栏是否就绪。

旧版已启用的启动快捷方式在首次运行同路径新版时自动迁移。需要移动 EXE 时，请先在原位置关闭自启，再从新位置开启。可在 `taskschd.msc` 的任务计划程序库中查找 `BatterySentry_AutoStart_` 开头的任务。原理见[四种 Windows 自启动方式](docs/blog/windows-autostart.md)。

## 支持的设备

| 设备 | 接收器 VID:PID | HID 接口 |
| --- | --- | --- |
| ATK 鼠标（接收器名称为 NK Mouse） | `373B:1216` | Usage Page `FF05`，64 字节报告 |
| AULA F87 Pro 键盘 | `3554:FA09` | Usage Page `FF02`，Usage `0002`，20 字节报告 |

还支持罗技、雷蛇、ROG、赛睿、HyperX、海盗船及多种国产外设的接收器查询；设备结果逐台更新，新增型号尚未逐台实物验证。完整范围与限制见 [设备支持说明](SUPPORTED_DEVICES.md)，协议资料见 [协议目录](protocols/README.md)。

## 设备包

单个 EXE 自带默认设备库。已有协议的型号和匹配规则可通过 EXE 旁的 `devices/<厂商>/*.toml` 更新，无需重新编译。用 `BatterySentry.exe --check-devices` 离线校验，再从主窗口底部的 ⚙ Settings → Reload device packs 或 `BatterySentry.exe --reload-devices` 请求重载。重载失败保留正在使用的设备库。

安装、添加型号、回滚和独立打包见 [设备包指南](docs/DEVICE_PACKS.md)。

## 开发方向

接下来优先完善设备库维护和独立打包，再进行发布前检查。通信、功耗和系统兼容性问题按实际反馈处理。详见[开发计划](docs/plans/architecture-v1.2.md)。

## 项目目录

| 路径 | 用途 |
| --- | --- |
| `Cargo.toml`、`Cargo.lock`、`build.rs` | 项目依赖、锁定版本、Windows 资源与内置设备库构建 |
| `src/main.rs`、`src/cli.rs`、`src/app/` | 程序入口、命令行、窗口生命周期与后台刷新 |
| `src/catalog/`、`devices/` | 设备库加载校验与按厂商维护的 TOML 数据 |
| `src/scan/`、`src/drivers.rs`、`src/receivers/` | 扫描计划、状态缓存、直接驱动和接收器协议 |
| `src/hid/`、`src/taskbar/`、`src/ui/` | Windows HID 通信、任务栏集成和界面绘制 |
| `assets/`、`images/` | 构建资源和说明截图 |
| `docs/`、`protocols/`、`licenses/` | 维护指南、架构记录、历史协议资料和许可 |
| `scripts/package-devices.ps1` | 独立校验和打包设备库 |
| `target/` | Cargo 本地构建输出，不随源码分发 |

## 从源码构建

在 Windows 上安装支持 Rust 2024 的 MSVC 工具链、Visual Studio C++ 构建工具和 Windows SDK。在包含 `Cargo.toml` 的目录执行：

```powershell
cargo test --locked
cargo build --release --locked
.\target\release\BatterySentry.exe --check-devices .\devices
```

构建产物位于 `target/release/BatterySentry.exe`。启动时只从 **EXE 所在目录** 读取外部 `devices/`，不从当前工作目录读取。将 EXE 复制到项目根目录后，仓库中的 `devices/` 就会作为外部包加载；只复制 EXE 到空目录则使用内置库。

## 界面

以下为历史截图。当前设置入口在主窗口底部的 **⚙ Settings**，任务栏电量区支持双击显示或隐藏主窗口。

- 主界面

![image-20261204185844563](./images/image-20261204185844563.png)

- 状态栏

![image-20261204185906699](./images/image-20261204185906699.png)

## 许可

原创部分采用 [MIT 许可](LICENSE)；保留的第三方资料继续附带各自的来源与许可。来源、修改及完整第三方声明见 [第三方说明](THIRD_PARTY_NOTICES.md)。单文件程序已嵌入许可与来源说明，可运行 `BatterySentry.exe --licenses` 查看。
