# BatterySentry 设备包（schema 1）

从支持 `--check-devices` 的版本开始，EXE 自带一份可独立运行的数据库。外部包只需写新增或覆盖的条目。支持范围取决于 EXE 已实现的协议，不能用 TOML 引入新报文算法。

## 当前版本边界

当前按文件读取 `schema_version` 与 `pack_version`，没有统一数据库版本，也不读取根目录 `manifest.toml`。设置页可查看加载状态、外部文件数并手动重载。统一清单、最低程序版本、规则统计和打开目录按钮属于开发计划 J02–J03 的评估项，不是现有功能。设备包不能改变任务栏交互、执行脚本或自行联网更新。

设备资料的来源及许可见源码或独立压缩包根目录的 `THIRD_PARTY_NOTICES.md`。源码中的 `docs/ARCHITECTURE.md` 和 `docs/plans/architecture-v1.2.md` 分别说明当前设计和后续计划。

## 安装、验证和撤销

1. 只使用可信来源。先解压到临时目录，保留包内的许可文件。验证时传入 **devices 目录**，不是 ZIP 或某个厂商目录：

   ```powershell
   .\BatterySentry.exe --check-devices .\staging\devices
   ```

   检查输出的 `external_files` 是否符合预期。此命令不访问 HID；非零退出码表示失败。指定目录使用“内置库 + 该目录”，不叠加 EXE 旁的其他文件。空目录合法。

2. 备份原目录，把验证过的完整目录放在 **正在使用的 EXE 旁边**，例如 `BatterySentry.exe` 与 `devices/atk/models.toml`。只扫描 `devices/<厂商>/*.toml`，根目录和更深层文件不加载。替换整包时不要遗留旧文件；个人补丁若与整包重复，需要先合并并重新验证。
3. 在 Settings 点击 **Reload device packs**，或使用同一路径的 EXE：

   ```powershell
   .\BatterySentry.exe --check-devices
   .\BatterySentry.exe --reload-devices
   ```

   后者先检查相邻目录，再请求当前桌面运行中的同一份程序重载。退出码 0 仅表示请求已入队。后台线程会等当前扫描结束，重新读盘、校验并替换数据库，清除身份、枚举和主动读数缓存，安排重扫。被动监听保留。设置页显示内置库或外部文件数，失败时提示并保留原库。常规刷新不读包。
4. 恢复备份后重载即可撤销。**移走整个 devices 目录或清空它再重载，会恢复内置库**，不是加载失败。启动时没有上一份内存快照，非法包会回退到内置库。

## 例子：只修正一个型号

新建 UTF-8 文件 `devices/local/atk.toml`，无需重新编译。下面只改 CID 2、MID 4；MID 13 不变。可用此例测试重载，完成后删除该文件并重载。

```toml
schema_version = 1
pack_version = "1.0.1"

[[models]]
receiver = "atk-nk-receiver"
cid = 2
mid = [4]
name = "ATK A9 Plus NK (local)"
```

AULA 以完整六字节 PSD 匹配，不只看末字节：

```toml
schema_version = 1
pack_version = "1.0.1"

[[models]]
receiver = "aula-fa09"
psd = [3, 0, 0, 0, 1, 0x0b]
name = "AULA F87 Pro"
```

`schema_version` 必须是整数 1；`pack_version` 是非空标识，不参与排序或自动升级。每个文件至少含一条记录。外部包上限 256 文件，单文件 256 KiB，总计 4 MiB。未知字段、非法范围、同层重复键或协议冲突会拒绝整个候选库。文件名和目录名不决定优先级。

## 添加已有协议的接收器

先用 `--list` 核实 VID、PID、Usage Page、Usage 和报告长度，并根据厂商资料确认协议。仅外观、品牌或 VID 相同不足以证明协议兼容。按以下规则复制最接近的已验证记录，先离线检查，再用自己的设备执行 `--once` 验证型号、电量、充电和断开行为。

| 记录 | 合并键 | 示例和边界 |
| --- | --- | --- |
| `[[devices]]` | `id` | `devices/atk/receivers.toml`、`devices/aula/receivers.toml`。新增接收器使用新 ID；覆盖需提供完整记录，不能改变协议。ATK `atk_nk_v1` 为 FF05、64/64；AULA `aula_psd_v1` 为 FF02、Usage 2、20/20。尝试 1–3 次，超时 10–1000 ms，间隔 0–200 ms。 |
| `[[models]]` | 接收器 ID + `(cid, mid)` 或 PSD | `mid` 数组展开成独立键。只更新指定身份，保留其余内置映射。 |
| `[[adapters]]` | `(vid, pid)` | 必填 `protocol`、`vid`、`pid`、`name` 和模板要求的全部参数；整条替换，不能任意切换既有协议。与直接接收器的 USB 键不能重叠。 |
| `[[adapters]]` 的 `omni` | 通道 PID | ASUS Omni 子设备与 `omni_receiver` 接收器分开处理。 |

模板以源码 `devices/` 和 `src/catalog/profiles.rs` 为准。例：`compx` 要求 FF02、Usage 2、17/17；`headset` 的 `family` 只允许指定 VID 的原生族；`corsair` 使用 `padded`、`session`、`eight_first` 或 `nine_first` 路由。Razer 的 `wait_us` 单位为微秒：旧 CSV 解析器不识别数字下划线，且最少等待 1000 µs，故迁移记录保留实际 1000 µs。TOML 支持下划线，不要直接抄旧值改变等待预算。

设备包不能包含脚本、DLL 或任意 HID 写入内容。校验只能检查配置结构、协议白名单和参数约束，不能证明设备兼容。HID++、被动监听、厂商兜底匹配和复杂通信流程等仍有原生逻辑。协议来源见 `THIRD_PARTY_NOTICES.md`。ATK 映射参考 atkctl 的 `Catalog.mouseIDs`，AULA F87 Pro 使用本地无线 PSD 和有线型号表对应关系。

## 独立打包（维护者）

在仓库根目录，使用支持目标模板的现有 EXE 和 PowerShell 7。示例采用默认 Release 构建路径，也可把 `-Exe` 换成已验证的 EXE 路径。仅打包数据时无需重新编译：

```powershell
pwsh -File scripts/package-devices.ps1 -Exe .\target\release\BatterySentry.exe -Output .\dist\devices-schema1.zip
```

脚本复制厂商 TOML 和文档、许可到临时目录，验证后创建新 ZIP 并输出 SHA-256，不覆盖已有 ZIP，也不发布。发布前应使用目标最低支持版本再次检查；同一 schema 的较旧 EXE 可能尚未实现新增模板。新构建通过 `build.rs` 把同一份 `devices/` 嵌入 EXE，`protocols/*.csv` 仅用作历史参考或回归测试。
