# 接收器电量支持

BatterySentry 使用 Rust 实现设备扫描、报告监听、协议编解码及 Windows HID 通信。资料见 [协议目录](protocols/README.md)，来源与许可见 [第三方说明](THIRD_PARTY_NOTICES.md)。

“已实现”表示接口匹配、请求与解析已接入，不代表已用所有实物验证。

| 范围 | 当前实现与验证状态 |
| --- | --- |
| ATK `373B:1216` | 保留本项目既有电量和 CID/MID 识别路径；本机曾读到 A9 Plus NK |
| AULA `3554:FA09` | 保留本项目既有电量及 PSD 识别路径；本机曾读到 F87 Pro |
| BitMouse、Compx、VGN 键盘 | 已接入查询；扩展型号未逐台实机验证 |
| Endgame Gear、VAXEE、Inphic | 已支持功能报告查询；未实机验证 |
| 功能报告 0x83 | 70 条型号资料保留，新旧格式解析已接入；未实机验证 |
| MCHOSE、AJAZZ、Nordic、LINGBAO、NZXT、CHERRY、HECATE | 已支持对应协议；未实机验证 |
| ASUS / Omni | 保留 55 条直接通道和 18 条 Omni 资料，已接入查询；未实机验证 |
| SteelSeries 鼠标 / Razer | 分别保留 22 / 84 条型号资料并接入查询；未实机验证 |
| Logitech HID++ 1.0/2.0 | 根特性发现、最多六槽位、电量/电压/耳机 ADC、名称查询已实现；未实机验证 |
| Corsair | 属性查询、路由、会话初始化和重复确认已实现；慢响应硬件需要实测 |
| SteelSeries / HyperX / MCHOSE 耳机 | 已支持对应请求和解析；部分设备的多接口或事件时序需要实测 |
| 被动上报设备 | Attack Shark、DELUX、Inphic、Rapoo、AULA G9、Steam、JBL、PULSE 3D、Flight 2；按需共用一个读取线程，未实机验证 |
| Rapoo 一代 | Input Report 忙/完成状态转换查询已实现；未实机验证 |
| PlayStation | 已实现既有 USB/适配器输入报告解析；未实机验证 |
| Xbox | 改用 Windows XInput，检测到已知 Xbox USB 接收器后才启用；只显示空/低/中/满，不伪造百分比或充电状态；未实机验证 |
| 标准 HID 电量 | 按描述符读取 Battery Strength / State of Charge；未知厂商放到后台补充发现，避免拖住已知设备 |

## 设备规则维护

- ATK、AULA 的直接接收器与身份映射，以及表格化的鼠标、键盘、耳机、Sony 手柄、Corsair 和 ASUS Omni 路由，在 [`devices/`](devices/) 中维护。更新已有模板的规则见[设备包指南](docs/DEVICE_PACKS.md)。
- HID++ 多槽位发现、被动上报、XInput、通用 HID 回退和底层通信仍由原生代码处理。新增协议不能只靠添加 TOML 文件完成。
- `--check-devices` 输出的是合并后的规则和映射数量，不是已验证的实物型号数量。`protocols/` 中的 CSV 不参与运行时加载。

## 行为与限制

- 先显示取得的电量，再补充可选型号信息；不能确认型号时显示品牌加 Device。型号表不能代替设备自身身份查询。
- 充电报告没有百分比时不画确定进度条；近似值不是电池健康度，也不表示剩余续航。
- 缓存显示与当前读数分开；普通查询历史最长保留 30 分钟。拔出设备后在热插拔重扫时清除。
- 被动设备可能只有移动、唤醒或电量变化时才上报；首次没有报告不等于协议失败。
- 不再全局枚举 Windows Gaming Input 控制器，因此仅由该接口暴露电量、又没有已实现接收器协议的第三方控制器不在当前支持保证内。
- XInput 不能直接给出传输身份。当前要求已知 USB 接收器存在，且发现 Microsoft 蓝牙 HID 端点时保守跳过；多个不同传输控制器并存仍需实机验证，不能宣称覆盖所有 2.4G 控制器。
- 不根据接收器/线缆 PID 表直接合并不同实物；多台相同型号优先保留独立实例。
- 未接入蓝牙 GATT、AirPods 广播或无来源的型号猜测。
