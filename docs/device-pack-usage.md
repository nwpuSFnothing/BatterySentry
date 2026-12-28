# 设备包使用说明

设备包 ZIP 不包含程序。把解压得到的 `devices/` 放在 `BatterySentry.exe` 同目录。每个厂商目录下是一个或多个 TOML 文件，保留原有层级。若已自定义设备包，请先备份目录，不要覆盖自定义文件。

可先对解压后的目录进行离线校验（无需运行宿主或连接设备）：

```powershell
$p = Start-Process -FilePath .\BatterySentry.exe -ArgumentList '--check-devices "C:\path\to\devices"' -NoNewWindow -Wait -PassThru
$p.ExitCode
```

退出码 `0` 表示校验通过；非零表示未通过，请检查输出中的路径及诊断。校验通过不代表每种设备都能读取电量。安装后可从设置界面重载设备包，也可运行 `BatterySentry.exe --reload-devices`；重载失败时继续使用原设备库。

分发设备包时，请保留随包附带的来源说明和许可文件。
