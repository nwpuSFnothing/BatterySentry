# 第三方资料与许可

BatterySentry 的原创代码采用根目录 `LICENSE` 中的 MIT 许可。协议参考资料保存在 `protocols/`，设备包 `devices/` 包含按厂商整理的型号及协议参数；相关资料的来源和原有声明如下。

## 资料来源

- 型号及协议汇总资料：[BrimDeck 固定提交](https://github.com/MoFeng2223/BrimDeck/tree/89b93972f4c0bf57e9b8a14ceff1515b30f9c1d6)。保留其 [Apache-2.0 许可全文](licenses/BrimDeck-Apache-2.0.txt) 及 [相关作者、协议来源和许可声明](licenses/Receiver-protocol-notices.txt)。
- [Logitech HID++ 官方协议资料](https://github.com/Logitech/cpg-docs/tree/master/hidpp20)。
- [atkctl](https://github.com/cobanov/atkctl) 的 ATK/VXE 型号资料，以及本项目既有 ATK/AULA 报文记录。
- Windows HID、SetupAPI、XInput 接口约定：Microsoft 文档与 Windows API 绑定。

本项目未获得上述项目或设备厂商的官方背书。

## 分发

分发时保留 `LICENSE`、本文件及 `licenses/` 中的来源和许可声明。源码同时包含 `protocols/` 资料。

程序通过 `include_str!` 嵌入许可及来源说明，可运行 `BatterySentry.exe --licenses` 查看。文档修改后的嵌入内容在下次编译时更新。
