<p align="center">
  <img src="docs/assets/cyberspine.svg" width="100%" alt="CyberSpine · 为 Windows 上的 AI 助手提供本地上下文">
</p>

<h3 align="center">让 AI 助手知道你刚才在忙什么，也知道什么时候该等你点头。</h3>

<p align="center">
  <a href="#试一张确认卡">上手试用</a>　·　
  <a href="docs/mcp-stdio.md">接入 MCP</a>　·　
  <a href="docs/architecture.md">架构</a>　·　
  <a href="docs/roadmap.md">路线图</a>　·　
  <a href="LICENSE">MIT</a>
</p>

## 离开一会儿，回来接着做

锁屏前，你在用 Windows 终端调试一个项目。吃完饭回来，桌面上还开着十几个窗口。刚才那个项目放在哪儿了？

如果你事先把终端和项目目录关联起来，解锁后就可以请 CyberSpine 查一查。它会核对锁屏前的前台应用，匹配到你登记的目录时，给出类似下面的建议。

> **要打开「个人项目」吗？**
>
> 锁屏前你在使用 Windows 终端。你为它登记的目录是 `D:\Projects\Personal`。
>
> **批准打开**　 ·　 忽略

点「批准打开」，资源管理器就会打开这个目录。下次打开 CyberSpine，还能查到这次的执行结果。

[试试解锁后恢复工作区 →](HANDOFF.md#resume-after-unlock)

## 它能记住什么？

CyberSpine 常驻 Windows 托盘，在本机整理你允许记录的活动。你可以自己查看，也可以通过 MCP 让 AI 助手读取经过筛选的上下文。

| 你想知道 | CyberSpine 能提供 |
| :--- | :--- |
| 今天的时间花在哪儿了？ | 查看前台应用和使用时长，按时间段核对指定应用的累计前台时间。 |
| 助手现在能看到什么？ | 读取当前上下文快照，查看哪些感知来源已开启、哪些暂时取不到数据。 |
| 刚才那次操作成功了吗？ | 查看确认记录和执行回执，核对系统是否接受了打开工作区的请求。 |

**默认不采集**窗口标题、键入内容、剪贴板内容、鼠标坐标和屏幕画面。常驻进程在本机筛选数据并记录读取和执行结果。云端判断需要单独启用，下面的确认卡试用无需配置模型。

## 试一张确认卡

当前是 **Windows x64 开发预览版**。试用时只需选一个已有文件夹，看看点「批准」和「忽略」分别会发生什么。

<details>
<summary><strong>第一次使用？从源码构建 Windows 预览包</strong></summary>

准备好 Git、Rust 的 x64 MSVC 工具链和 Visual Studio C++ 生成工具。在 PowerShell 中运行：

```powershell
git clone --branch develop https://github.com/winslght/CyberSpine.git
Set-Location CyberSpine
.\tools\Package-Gate1.ps1
```

打包脚本要求已跟踪文件没有本地改动。完成后，终端最后一行会显示 `dist` 下新生成的包目录。进入该目录，再运行下面的试用命令。

</details>

在**预览包目录**打开 PowerShell。如果托盘里已有 CyberSpine，先从菜单退出。下面用你的用户文件夹做示例。

```powershell
.\cyberspine-tray.exe --workspace "我的文件夹" "$env:USERPROFILE"
```

1. 打开 CyberSpine，进入 **关于 →【试用】试用确认卡**。
2. 核对路径，点 **批准打开**。在资源管理器里查看打开的目录，再回到 **待确认** 查看结果。
3. 也可以选择 **忽略**，或等 60 秒让卡片过期。两种情况下都不会打开目录。

[查看完整试用步骤与回执核对方法 →](tools/gate2-acceptance/README.md)

## 参与开发

开发主线是 `develop`。Rust 常驻进程负责感知、判断、执行和审计。当前预览包使用 GPUI，下一代桌面客户端采用 C# 和 WinUI 3。

<details>
<summary><strong>在仓库根目录运行诊断、上下文示例和测试</strong></summary>

```powershell
cargo run -p cyberspine-app -- --diagnose
cargo run -p cyberspine-app -- --context-demo
cargo test --workspace
```

`--diagnose` 输出脱敏诊断信息，`--context-demo` 用模拟数据展示 AI 助手能读到的上下文结构。

</details>

[产品设计](docs/product.md) · [技术选型](docs/research-2026-12-12.md) · [Windows 验证](tools/windows-validation/README.md) · [开发约定](AGENTS.md)
