# BatterySentry 便携 ZIP（Windows x64）

## 开始使用

把整个 ZIP 解压到普通用户可写的目录，然后运行 `BatterySentry.exe`。请让 `BatterySentry.exe` 和 `BatterySentry-ui.exe` 保持同一目录、来自同一份 ZIP。不要直接在压缩文件浏览器里运行，也不要单独启动 UI EXE。ZIP 不安装服务、不创建快捷方式或登录启动任务；需要登录启动时可在程序设置中手动开启。

“便携”指程序无需安装器，不代表配置存放在 EXE 旁边。用户设置保存在 `%LOCALAPPDATA%\BatterySentry\settings.toml`。程序自带设备库；若要使用外部设备包，请参阅 `device-pack-usage.md`，把自己的 `devices/` 放在 EXE 同目录。

## 升级与退回

1. 先完整解压新版到一个新目录，保留当前目录和上一份 ZIP。不要在程序运行时逐个替换 EXE。如果当前目录启用了登录启动，先在当前程序的设置里关闭它。
2. 在当前运行的那一版目录内执行 `BatterySentry.exe --quit`。从 PowerShell 等待退出并核对结果，例如：

   ```powershell
   $p = Start-Process -FilePath .\BatterySentry.exe -ArgumentList '--quit' -NoNewWindow -PassThru -Wait
   $p.ExitCode
   ```

   对支持确认退出的版本，`0` 表示该宿主已退出；非零时先检查程序是否已停止，仍在运行就不要继续。对不支持确认退出的旧版，请另外用任务管理器按路径确认原宿主已停止。
3. 如果配置过外部 `devices/`，先备份，再按需要复制到新版目录并运行 `--check-devices`。从新版目录运行 `BatterySentry.exe`。如果还需要登录启动，从新版界面重新开启；ZIP 不会替你变更现有 Windows 启动项。
4. 如需退回，先关闭新版的登录启动（如果启用）并按同样方式退出，再从保留的旧目录启动。不要混用两版的 EXE。退回仅恢复程序，不恢复跨版本配置或自动回写旧配置文件。

移除程序时先退出宿主。如需移除登录启动项，请先在应用设置中关闭；再删除解压目录。程序不会自动删除 `%LOCALAPPDATA%` 下的数据或备份的设备包。

## 从源码制作发行 ZIP

在 Windows x64、PowerShell 7 和带 `x86_64-pc-windows-msvc` 目标的 Rust 工具链上运行：

```powershell
./scripts/package-portable.ps1 -Output ./target/BatterySentry-portable-win-x64.zip
```

脚本使用 `Cargo.lock` 在独立目标目录构建两个 Release EXE，收录许可和说明后生成新 ZIP 并输出 SHA-256。输出不可覆盖；依赖已缓存时可加 `-Offline`。默认包不附加外部 `devices/`，也不附带 Windows 系统字体。
