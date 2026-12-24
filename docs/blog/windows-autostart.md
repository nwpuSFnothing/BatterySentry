# 同样勾选了「开机自启」，为什么一个程序晚了 48 秒？

*从 BatterySentry 与 LiteMonitor 的一次启动记录，理解 Windows 的启动文件夹、注册表 Run、任务计划程序和系统服务。*

那次重启后，LiteMonitor 已经出现在任务栏里，旁边显示鼠标和键盘电量的位置却一直空着。第一反应是：难道读取设备库、枚举 USB 接口，再等键盘回复，要花这么久？

有一个比检查代码更快的办法：**先看看等待期间，程序的进程到底存不存在。**

## 一、先把时钟对齐

下面是当时从同一台电脑读到的时间，精确到秒。为了方便比较，最后一列以桌面外壳 `explorer.exe` 的进程创建时间为零点。

| 事件 | 系统记录时间 | 相对 Explorer |
| --- | --- | ---: |
| Windows 记录的系统启动时间 | 19:11:11 | −19 秒 |
| Explorer 进程创建 | 19:11:30 | 0 秒 |
| LiteMonitor 进程创建 | 19:11:35 | +5 秒 |
| BatterySentry 进程创建 | 19:12:23 | +53 秒 |

两个进程相差 **48 秒**。再看它们的启动入口：

- **LiteMonitor** 注册了 `LiteMonitor_AutoStart` 计划任务。触发条件是用户登录，延迟为 `PT5S`（5 秒），使用交互式登录令牌，运行级别为 `Highest`。任务的上次运行时间是 19:11:35。
- **BatterySentry（当时的版本）** 在当前用户的启动文件夹中放置 `BatterySentry.lnk`。快捷方式指向 `BatterySentry.exe --background`，本次进程的父进程是 Explorer，命令行也和快捷方式一致。

这组记录能确定：**两个程序的进程创建时间已经相差 48 秒。** BatterySentry 进程创建后才运行的设备查询代码，解释不了这段差距。哪怕把那部分代码优化到零耗时，程序也不会因此提前 48 秒被创建。

但它不能证明「启动文件夹固定延迟 53 秒」，也不能证明换成计划任务就一定能抢回 48 秒。我们没有记录准确登录时刻、启动队列、磁盘竞争或安全检查的完整时间线。Explorer 启动也不等于用户登录，更不等于任务栏已经可用。这里是一次现场观察，不是四种机制的速度排行榜。

## 二、所谓的“启动速度”，其实有三段

想象你在等一家店开门。店员什么时候到、开门要花多久、第一杯咖啡什么时候做好，是三件不同的事。桌面程序也一样。

```text
用户登录          进程创建          界面可见          第一条有效电量
   T0 ──────────── T1 ──────────── T2 ──────────── T3
       等待启动          初始化与显示        等待业务数据
```

这是用于排查的简化模型。初始化和设备通信可以并行，界面也可能第一次显示就已有电量。关键是把观测点分开：

| 现象 | 先检查什么 |
| --- | --- |
| 任务管理器里还没有进程 | 是否已触发、启动项是否启用、任务条件、目标路径、系统调度 |
| 进程存在，任务栏没有组件 | 是否在当前用户的交互桌面、Explorer 是否就绪、组件是否有可用空间 |
| 已出现设备名称或占位符，但没有电量 | 设备是否在线、接收器是否就绪、查询和重试耗时 |

BatterySentry 的 `--background` 表示启动时不主动弹出主窗口，**不是等若干秒再启动**。它仍会请求任务栏布局和设备刷新。因此，判断它是否启动，不宜只看主窗口有没有出现。

## 三、四种机制，分别把启动交给了谁？

### 1. 启动文件夹：给用户留一张看得见的快捷方式

按 `Win + R`，输入 `shell:startup`，就能打开当前用户的启动文件夹。`shell:common startup` 打开所有用户共用的启动文件夹。仅打开目录不会改动设置。

这是当时 BatterySentry 采用的方案。程序创建一个普通的 `.lnk` 文件，里面分别保存目标路径和 `--background` 参数。用户登录后，Windows 的桌面启动流程处理这个入口。

**它最突出的优点是容易理解和撤销。** 用户可以像检查普通桌面快捷方式一样，查看它指向哪个 EXE、传了什么参数。写入自己的启动文件夹通常不需要管理员权限，也不需要额外常驻一个启动器。

代价是时机控制有限。快捷方式本身没有「登录后第 5 秒运行」这样的触发选项。启动项可能被禁用，也可能由系统延后处理。文件还在，不代表当前一定启用。便携程序被移动后，还要检查快捷方式是否仍指向正确位置。

**适合：** 用户登录后需要运行、对具体出现时刻不敏感、希望启动项易于检查的小工具。

> 源码对照：现在的 [src/startup.rs](../../src/startup.rs) 负责识别和迁移旧快捷方式，[src/startup/task.rs](../../src/startup/task.rs) 管理计划任务，[src/app/lifecycle.rs](../../src/app/lifecycle.rs) 处理实例启动。

### 2. 注册表 Run：把快捷方式换成一条命令

很多人觉得注册表更接近系统底层，所以启动一定更早。实际上，**登记位置和调度优先级不是一回事**。

常见的两个位置是：

```text
HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Run
HKEY_LOCAL_MACHINE\Software\Microsoft\Windows\CurrentVersion\Run
```

`HKCU` 面向当前用户，`HKLM` 面向计算机上的用户。两者都是登录启动入口。把命令放到 `HKLM`，并不会让 GUI 程序在登录前运行，也不会自动授予它管理员权限。

Run 的好处是程序可以用一个命名值管理启动命令，无需生成 `.lnk`。对安装器来说，安装、更新和卸载时维护固定值名很方便。当前用户的 Run 项通常也不需要提权。

它的缺点是命令行需要正确处理带空格的路径和引号，用户也不如查看快捷方式那样容易找到原始配置。更重要的是，微软明确说明：Windows 不保证 Run 项的执行时机，可能延迟处理 Run 项和启动组中的程序；同一键下多个程序的运行顺序也没有保证。

所以，如果只想解决这次「进程出现得晚」，**把 `.lnk` 换成 Run 不能保证有效**。如果问题是安装器更容易维护一个注册表值，那才是另一回事。

**适合：** 已有安装、升级和卸载流程，想统一维护用户登录启动命令，又不需要复杂触发条件的应用。

### 3. 任务计划程序：把“什么时候”和“以谁的身份”写清楚

按 `Win + R`，输入 `taskschd.msc`，可以打开任务计划程序。查看一个任务时，比起任务名称，更值得看的是这四组设置：

| 页签 | 要回答的问题 | 对任务栏工具的影响 |
| --- | --- | --- |
| 常规 | 用哪个账户？是否只在用户登录时运行？是否使用最高权限？ | 进程能否出现在目标用户的桌面上 |
| 触发器 | 系统启动还是用户登录？哪个用户？是否延迟？ | 决定从哪个事件开始计时 |
| 操作 | 启动哪一个 EXE？参数和工作目录是什么？ | 决定实际运行哪个副本、是否后台启动 |
| 条件与设置 | 是否要求交流供电、空闲或网络？是否限时停止？重复触发怎么办？ | 决定拔掉电源后能否启动、能否长期运行、会不会重复启动 |

以这次的 LiteMonitor 为例，`PT5S` 的意思是**从登录触发事件起延迟 5 秒**，不是从按下电源键起算，也不是等到 Explorer 准备好才开始计时。系统繁忙、条件未满足时，实际进程创建仍可能更晚。

计划任务最大的优势是能明确表达触发条件，还能查看上次运行时间、任务状态和结果。它的成本也来自这些选项。比如「不管用户是否登录都要运行」听起来更可靠，但可能把 GUI 放进非交互环境。此时任务显示为正在运行，用户却看不见窗口。

另一个容易误判的地方是权限。LiteMonitor 这台机器上的任务使用了 `Highest`，**这不是它启动早的证据**。最高可用权限不是启动优先级。任务能否以普通用户身份注册取决于账户、任务权限和系统策略，桌面工具不应仅为了提速就申请提权。

**适合：** 希望显式指定登录触发、延迟、执行条件或失败处理，且愿意维护任务生命周期的桌面程序。需要界面时应关注交互式用户会话。

### 4. Windows 服务：先问“没有人登录时，工作还有没有意义？”

Windows 服务由服务控制管理器（SCM）管理。配置为自动启动的服务可以在用户登录前就运行，还可配置延迟自动启动、依赖和故障恢复。它真正擅长的是让一项工作不依赖某个用户是否登录。

例如，一台电脑需要在无人登录时持续接收打印任务。即使没人看界面，接收和排队仍然有价值。服务适合这样的工作。

而任务栏电量组件不同。现代 Windows 将服务放在隔离的 **Session 0**，用户的桌面和 Explorer 位于交互会话。服务先运行，并不等于用户能更早看到任务栏组件。也不能把普通 GUI 的 EXE 路径登记成服务，就让它自动具备服务的启动与停止协议。

如果既要登录前采集，又要登录后显示，通常会演变成两个部分：

```text
系统服务（后台采集） ←→ 有权限控制的进程间通信 ←→ 用户会话中的 GUI
```

这样就需要处理安装权限、账户、多用户数据归属、进程通信和两个部分的退出与升级。即使两个角色共用同一个 EXE，运行时仍有两套生命周期。对只在用户看任务栏时才有意义的功能，这些成本需要单独论证。

**适合：** 明确要求无人登录也持续工作的系统级任务，而不是单纯希望托盘或任务栏图标更早出现的应用。

## 四、一张表看完取舍

| 比较项 | 启动文件夹 | 注册表 Run | 任务计划程序 | Windows 服务 |
| --- | --- | --- | --- | --- |
| 通常由谁启动 | 用户登录启动流程 | 用户登录启动流程 | 任务计划程序 | 服务控制管理器 |
| 无人登录时能否工作 | 否 | 否 | 可以，取决于触发器和账户 | 可以，取决于启动类型 |
| 能否直接指定延迟 | 快捷方式本身不支持 | Run 值本身不支持 | 可按触发器设置 | 支持延迟自动启动，不等于指定登录后秒数 |
| 能否直接显示桌面界面 | 可以 | 可以 | 需正确的交互会话 | 不能直接作为用户会话 GUI |
| 典型配置权限 | 当前用户通常无需提权 | HKCU 通常无需提权 | 取决于任务和策略 | 安装通常需要管理员权限 |
| 最大优点 | 直观、可手工检查 | 便于安装器管理 | 触发条件明确、容易查运行记录 | 独立于用户登录、可由系统管理 |
| 主要代价 | 时机不确定、路径维护 | 时机不确定、命令行易配错 | 账户、条件和权限容易配错 | 需要服务生命周期，桌面交互还需额外设计 |

四种方式都没有承诺桌面图标一定在某一秒出现。**如果你关心的是“我登录后多久能看到电量”，最终要比较的是从登录到电量可见，而不只是进程创建时间。**

## 五、下次遇到类似问题，怎么自己检查？

下面的 PowerShell 命令只查询信息，不注册、删除或启动任何任务。可以先在应用刚出现时运行，避免之后手动重启程序或 Explorer 混淆时间线。

### 第一步：查进程实际创建时间

```powershell
Get-Process -Name explorer, LiteMonitor, BatterySentry -ErrorAction SilentlyContinue |
    Sort-Object StartTime |
    Select-Object ProcessName, Id, SessionId, StartTime
```

看同一用户会话中的进程。重启过 Explorer 时，它当前的启动时间不再代表最初的桌面启动时间。若查不到某个名称，只能说明本次查询没有得到该进程，不能据此认定它从未运行。

### 第二步：查传统登录启动项

```powershell
Get-CimInstance Win32_StartupCommand |
    Where-Object { $_.Name -match 'BatterySentry|LiteMonitor' -or
                   $_.Command -match 'BatterySentry|LiteMonitor' } |
    Select-Object Name, Command, Location, User
```

这里适合查启动文件夹和常见 Run 项，不是所有自启动机制的总清单。还要结合「设置 → 应用 → 启动」或任务管理器的「启动应用」查看启用状态。

### 第三步：查计划任务的触发器和实际执行记录

```powershell
$tasks = Get-ScheduledTask | Where-Object {
    $_.TaskName -match 'LiteMonitor|BatterySentry' -or
    ($_.Actions.Execute -join ' ') -match 'LiteMonitor|BatterySentry'
}
foreach ($task in $tasks) {
    $task | Select-Object TaskPath, TaskName, State
    $task.Triggers | Select-Object @{Name='Type';Expression={$_.CimClass.CimClassName}}, Enabled, Delay
    $task.Principal | Select-Object LogonType, RunLevel
    $task.Actions | Select-Object Execute, Arguments, WorkingDirectory
    $task | Get-ScheduledTaskInfo | Select-Object LastRunTime, LastTaskResult
}
```

如果看到 `LastTaskResult` 为 `267009`，换成十六进制是 `0x41301`，即 `SCHED_S_TASK_RUNNING`：任务正在运行。对常驻程序，这是一个可能的正常状态，不是“启动失败了 267009 次”。

### 第四步：需要时确认是否另有服务

```powershell
Get-CimInstance Win32_Service |
    Where-Object { $_.Name -match 'LiteMonitor|BatterySentry' -or
                   $_.PathName -match 'LiteMonitor|BatterySentry' } |
    Select-Object Name, State, StartMode, StartName, PathName
```

这些查询只反映当前账户有权访问、且符合筛选条件的记录。分享输出前，请遮盖个人账户、路径和命令行中可能包含的敏感参数。

## 六、回到 BatterySentry：先选需求，再选机制

如果你也在写一个桌面工具，可以按下面的顺序问自己：

1. **用户还没登录时，程序是否有必须完成的工作？** 有，再比较系统服务和非交互任务；没有，就先考虑登录启动。
2. **用户要的是简单可见，还是可控的触发时间？** 前者可以看启动文件夹；已经有安装器统一管理命令时，可以看 Run；要指定延迟、供电条件或查运行记录时，可以看交互式计划任务。
3. **如果比 Explorer 更早启动，程序能自己恢复吗？** 硬编码等待 5 秒不能代替就绪检测。任务栏找不到、暂时没有空间、外设未响应是三种不同情况。
4. **安装和移除能否对称？** 用户关闭自启后不应残留另一个有效入口。若以后迁移，先验证新入口，再清理旧入口；失败时应保留原来的可用配置。

这次最值得记住的，不是某个软件恰好快了 48 秒，而是一个排查顺序：**先查程序何时被启动，再查启动后在等什么。** 这样就不会为了缩短登录等待，先去改一段当时根本还没运行的代码。

### 后记：BatterySentry 最终选了什么？

后来我们选择了交互式登录任务。与 LiteMonitor 一样，触发器设为登录后延迟 5 秒；不同的是，BatterySentry 不需要提升权限。Settings 中的 Launch at sign-in 现在直接管理计划任务。旧快捷方式在新任务注册且回读成功后才移除。

迁移和开关操作已经验证。开头的 48 秒来自迁移前的那次登录，并非改版后的实测提速。下次登录可用上面的命令比较实际进程创建时间。

---

## 延伸阅读：微软官方资料

- [Configure Startup Applications in Windows](https://support.microsoft.com/en-us/windows/configure-startup-applications-in-windows-115a420a-0bff-4a6f-90e0-1934c844e473)：启动应用设置、启动文件夹及注册表位置。
- [Run and RunOnce Registry Keys](https://learn.microsoft.com/en-us/windows/win32/setupapi/run-and-runonce-registry-keys)：Run 项的顺序和时机限制。
- [LogonTrigger.Delay](https://learn.microsoft.com/en-us/windows/win32/taskschd/logontrigger-delay)、[Security Contexts for Tasks](https://learn.microsoft.com/en-us/windows/win32/taskschd/security-contexts-for-running-tasks)：登录延迟、账户和权限。
- [Task Scheduler Error and Success Constants](https://learn.microsoft.com/en-us/windows/win32/taskschd/task-scheduler-error-and-success-constants)：任务状态码和错误码。
- [Automatically Starting Services](https://learn.microsoft.com/en-us/windows/win32/services/automatically-starting-services)、[Interactive Services](https://learn.microsoft.com/en-us/windows/win32/services/interactive-services)：服务启动方式和桌面交互边界。
