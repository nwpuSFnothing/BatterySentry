# A 批验证记录（历史基线）

以下数据和 CLI 参数顺序只描述 A 阶段构建，不代表设备包接入后的版本。当前实现见[设计说明](../ARCHITECTURE.md)，最新任务见[开发计划](architecture-v1.2.md)。

## A01 · 基线

源码 `94336e0`，Windows NT 10.0.26300.0，x86_64-pc-windows-msvc，rustc / Cargo 1.96.1。`cargo build --release --locked` 生成 `target/release/BatterySentry.exe`，536064 字节。fmt、严格 Clippy 通过，15/15 测试通过。

PowerShell Stopwatch 顺序执行三次 `--once`，计入启动和输出收集，分别为 3776、2558、590 ms。每次均为新进程，不代表同一 Scanner 的缓存耗时。ATK A9 Plus NK 每次 33%；AULA 首次无回复、第二次通用名 80%、第三次 F87 Pro 80%，不能忽略唤醒差异。无其他设备实测。后台启动 6 秒后单次采样 13 线程、322 句柄，`--quit` 后 5 秒内退出。此处不是长期稳定性测试。

## A02–A08 · 首批复核

各步 fmt、严格 Clippy、锁定依赖测试均通过。A02–A08 的测试总数依次为 17、17、18、19、22、22、22。新增覆盖显示/排序、双实例和缓存边界、多槽位键、滚动与点击命中、刷新防抖、合并及发送失败重试。

- A03–A05：公共模型不引用驱动或 Windows，UI 不再从驱动或协议层导入读数，panel 不再导入 layout。原生渲染测试通过；未进行人工逐像素对照或真实鼠标操作。
- A06–A07：核对刷新状态转换、通道唤醒及停止顺序。Release 后台启动后分别在 120 ms 和 6500 ms 请求退出，退出码均为 0；第二次运行中重复打开，第二进程正常退出、原进程仍存活。未插桩确认请求瞬间是否正在执行 HID I/O。
- A08：Release 537088 字节（比基线增加 1024 字节）。分离 CLI 前后 --help、--licenses、--list 输出一致；混合参数验证 licenses > help > list > once。--once 退出正常，ATK 33%，AULA 曾无响应，重试后识别为 F87 Pro 80%，与基线观察相符。未模拟 CLI 的系统枚举失败。未改动 HID 传输、协议字节、超时、配置或任务栏定位算法。

A 批已完成评审，后续结果见 [B–E 验证记录](architecture-be-results.md) 和 [F 阶段验收](device-packs-acceptance.md)。
