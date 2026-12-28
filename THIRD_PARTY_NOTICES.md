# 第三方资料与许可

BatterySentry 的原创代码采用根目录 `LICENSE` 中的 MIT 许可。协议参考资料保存在 `protocols/`，设备包 `devices/` 包含按厂商整理的型号及协议参数；相关资料的来源和原有声明如下。

## 资料来源

- 部分设备型号、USB 标识和接收器协议参数来自 [BrimDeck 项目的设备资料](https://github.com/MoFeng2223/BrimDeck/tree/89b93972f4c0bf57e9b8a14ceff1515b30f9c1d6)。BatterySentry 仅参考了该项目的设备信息，程序代码由本项目独立编写，未复制或移植 BrimDeck 的代码。相关资料的[作者与来源声明](licenses/Receiver-protocol-notices.txt)及 [Apache-2.0 许可全文](licenses/Apache-2.0.txt)随附。
- [Logitech HID++ 官方协议资料](https://github.com/Logitech/cpg-docs/tree/master/hidpp20)。
- [atkctl](https://github.com/cobanov/atkctl) 的 ATK/VXE 型号资料，以及本项目既有 ATK/AULA 报文记录。
- Windows HID、SetupAPI、XInput 接口约定：Microsoft 文档与 Windows API 绑定。

本项目未获得上述项目或设备厂商的官方背书。

## 前台字型

- `BatterySentry-ui.exe` 随 `epaint_default_fonts` 0.34.3 使用默认字型：[Hack](licenses/egui-fonts/Hack-Regular.txt)（含 Bitstream Vera 声明）、[Noto Emoji](licenses/egui-fonts/OFL.txt)（Copyright 2013 Google Inc. All Rights Reserved.）、[Ubuntu Light](licenses/egui-fonts/UFL.txt) 和 [emoji-icon-font](licenses/egui-fonts/emoji-icon-font-mit-license.txt)。随应用分发时保留 `licenses/egui-fonts/`。
- 中文界面优先读取本机 Windows 的微软雅黑、黑体或宋体。程序不附带这些系统字体；找不到时使用英文界面和 egui 默认字型。

## 分发

分发时保留 `LICENSE`、本文件及 `licenses/` 中的来源和许可声明。源码同时包含 `protocols/` 资料。

程序通过 `include_str!` 嵌入项目及接收器许可与来源说明，可运行 `BatterySentry.exe --licenses` 查看。它不能替代应用分发时应随附的前台字体和 Rust 依赖许可全文。应用便携 ZIP 使用锁定的 Cargo 依赖清单，将 Windows x64 所用 Rust 依赖的许可和声明另附在 `licenses/rust/`。文档修改后的嵌入内容在下次编译时更新。
