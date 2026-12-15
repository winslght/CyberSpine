# WinUI 3 客户端

WinUI 3 客户端从同一个 Rust 常驻进程读取活动、判断和工作区建议。现有托盘入口仍启动 GPUI。

- **今日概览**显示当前前台、最近判断和今天用时最长的六个应用。条形分母是后台统计的全部前台应用用时。点击应用可以查看它的近期时段。
- **活动时间线**显示北京时间下的最近时段，支持按应用筛选。后台最多返回 12 个最近已归类片段，以及最多 12 个最近未归类片段。全天累计来自后台，未独立统计的闲置不计为零。
- **判断**显示应用切换判断与本机规则，标明当时的观察、判断过程和已有建议。
- **待确认**显示建议打开的工作区、原因和到期时间。批准打开只对当前这条建议生效，忽略和拒绝会关闭建议。最近打开记录显示后台保存的结果。

## 构建与启动

需要 Windows x64、PowerShell 7、现有项目的 Rust MSVC 工具链，以及 .NET 10 SDK x64。用 .NET SDK 10.0.405 和 Windows SDK 10.0.26100 验证。运行需要 .NET 10 x64 运行时和 Windows App Runtime 2.7.2 x64。项目锁定微软的 WinUI 和 Runtime 组件，不依赖 Visual Studio IDE。

先启动同一提交构建的可信 Rust 后台，再从仓库根目录执行下面的命令。
示例沿用[试用步骤](../HANDOFF.md)构建的命令行版后台。若使用试用包，
请把路径换成该包中正在运行的 `cyberspine.exe` 的完整映像路径。

```powershell
$resident = (Resolve-Path -LiteralPath '..\Builds\Cache\Cargo\release\cyberspine.exe').Path
./clients/CyberSpine.WinUI/build.ps1 -ResidentImage $resident -Launch
```

SDK 若在工作树中便携安装，将其完整路径传给 `-DotNet`。构建输出在仓库同级的 `Builds/WinUI3`，其中的 `CyberSpine.WinUI.exe` 可以直接启动。保留同目录的 DLL、PRI、XBF 和 `resident-image.txt`。构建中间文件放在 `Builds/Cache`。构建脚本使用 `dotnet build` 的完整输出，普通 `dotnet publish` 在本机验证中漏掉了本项目的 PRI/XBF。

## 手动试用工作区批准

WinUI 批准默认关闭。构建 WinUI 后，在启动 Rust 后台的 PowerShell 中，把
`CYBERSPINE_WINUI_REVIEW_IMAGE` 设为本次构建的 `CyberSpine.WinUI.exe` 完整路径。
退出旧后台再用同一版本启动。默认托盘入口仍为 GPUI，按现有试用步骤把 GPUI
可执行文件和后台放在同一目录。

在本机解锁的桌面打开 WinUI「待确认」，切到窗口前台后点「批准打开」。后台会在
接受批准前和发出打开请求前向 Windows 核对登录、输入桌面及请求窗口。被拦截时可点
「查看原因」。看到「资源管理器已接受打开请求」后，可在资源管理器确认实际目录。

## 数据与边界

Rust 桥接 DLL 复用现有 `cyberspine-ipc` 的 UI 令牌发现、管道角色、认证、映像和用户校验。服务端仍按原规则校验会话。由于前端单独部署，构建时把已选定的后台映像路径写进伴随配置。每次读取都校验该映像，后台更新到另一目录后须更新这一配置。

桥接返回有限大小的版本化 UTF-8 展示数据，并通过现有界面角色提交单条建议的决定。普通建议的路径和批准凭证留在后台，后台核对建议、执行并保存结果。C# 在工作线程调用它，连接正常时每五秒刷新。断连退避到最长三十秒并清空旧的展示数据。当前应用及持续时间只使用后台已观测的读数，历史沿用 GPUI 的活动回退条件。关闭 WinUI 窗口会结束客户端进程，采集仍由 Rust 后台负责。

原生 XAML 控件使用微软 Windows App SDK。NuGet 依赖由微软维护，二进制许可见各包的 `license.txt`。用共享的 Windows App Runtime 代替随客户端复制整个运行时，以减小工作目录。WinUI NuGet 包会传递提供 WebView2 组件，客户端的页面全部使用 XAML，运行验证中没有加载 WebView2Loader。

## Windows 验收

用同一版本的后台依次运行 WinUI 和 GPUI。记录 Windows 版本、缩放、主题和电源模式。

1. 切换应用并锁屏、解锁。核对当前前台、今日用时、近期时段，以及空白和未知状态。
2. 停止后台，确认 WinUI 清除旧数据。用原路径重启后，核对新一轮刷新是否恢复。
3. 记录从启动到首屏的时间、滚动和切换页面时的响应、前端内存和后台空闲资源用量。
   检查混合 DPI、浅色和深色模式、键盘及屏幕阅读器。
4. 关闭 WinUI，确认前端进程退出，Rust 后台继续记录。重新打开后核对期间新增的活动。

5. 触发一条实际工作区建议，在「待确认」核对工作区、原因和到期时间。批准后检查资源管理器和打开记录。分别试一次忽略、拒绝和过期，核对工作区没有打开。

- [WinUI 3 官方文档](https://learn.microsoft.com/en-us/windows/apps/winui/winui3/)
- [Windows App SDK 项目属性和自动初始化](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/project-properties)
- [Windows App SDK 发行通道](https://learn.microsoft.com/en-us/windows/apps/windows-app-sdk/release-channels)
