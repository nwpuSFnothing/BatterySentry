# A 批验证记录

## A01 · 基线

源码 `94336e0`，Windows NT 10.0.26300.0，x86_64-pc-windows-msvc，rustc / Cargo 1.96.1。`cargo build --release --locked` 生成 `target/release/BatterySentry.exe`，536064 字节。fmt、严格 Clippy 通过，15/15 测试通过。

PowerShell Stopwatch 顺序执行三次 `--once`，计入启动和输出收集，分别为 3776、2558、590 ms。每次均为新进程，不代表同一 Scanner 的缓存耗时。ATK A9 Plus NK 每次 33%；AULA 首次无回复、第二次通用名 80%、第三次 F87 Pro 80%，不能忽略唤醒差异。无其他设备实测。后台启动 6 秒后单次采样 13 线程、322 句柄，`--quit` 后 5 秒内退出。此处不是长期稳定性测试。
