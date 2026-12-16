# WinUI 3 客户端

WinUI 3 客户端从 Rust 后台读取活动、判断和工作区建议。双击窗口程序时，它会连接已经运行的配套后台，或者通过托盘启动后台。

- **今日概览**显示当前前台、当前情况、情况说明、近七日专注统计和最近判断。点「查看今天的活动明细」进入「今天」。
- **今天**按北京时间显示后台已保存的应用和锁屏记录。每段有起止时间和时长，可翻页。点前台应用、锁屏、未记录的间隔或单个应用的用时，可查看算进这个数字的时段。刷新可查看更新后的记录。
- **判断**显示应用切换判断与本机规则，标明当时的观察、判断过程和已有建议。
- **待确认**显示建议打开的工作区、原因和到期时间。批准打开只对当前这条建议生效，忽略和拒绝会关闭建议。最近打开记录显示后台保存的结果。

## 打包与双击启动

在干净的 Git 工作区里打开 Windows x64 上的 PowerShell 7，使用 Rust MSVC 工具链（`x86_64-pc-windows-msvc`）、MSVC C++ 构建工具、Windows SDK 10.0.26100 和 .NET 10 SDK x64。从仓库根目录执行以下命令。

```powershell
./tools/Package-CyberSpine.ps1
```

成品位于仓库同级的 `Builds/CyberSpinePackages`。文件名是北京时间的 `CyberSpine-yyyyMMdd-HHmm.zip`。同一分钟成功重建会替换该分钟的包，发布后按文件名保留最新三个成品包。

将整个 ZIP 解压到本机磁盘的新目录，双击根目录的 `CyberSpine.exe`。根目录还包含记录完整提交号、北京时间和产品版本的 `VERSION.txt`，以及完整的 `runtime` 目录。入口打开 `runtime/CyberSpine.exe`，WinUI 保持与 Rust 后台、托盘、桥接、DLL 和 XAML 资源同目录，并在冷启动前照常核对后台和托盘的构建指纹。

根工作区 `Cargo.toml` 的 `[workspace.package].version` 是产品版本来源。Rust 使用三段 SemVer，当前 `0.0.1` 对应 Windows 的 `0.0.1.0`。后续数字尾号写作 Cargo 的 `0.0.1+数字`，WinUI 会将尾号写入程序集、文件版本和应用清单第四段。打包脚本从包内 WinUI 程序集读取版本并写入 `VERSION.txt`。内部插件按各自清单独立发布。

交付包采用 .NET 和 Windows App SDK 自包含发布。微软仍列出 Visual C++ x64 Redistributable 作为未打包应用的要求。首次发给其他机器前，应在干净的 Windows x64 会话里验证双击，记录 Visual C++ 运行库状态。微软文档列出各类部署的依赖。 [Windows App SDK 部署说明](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/deployment-architecture)

从仓库根目录对已解压的目录独立核验。任一必需文件、根目录、PE 子系统、版本格式、PDB 或文件指纹检查失败，脚本以非零退出。

```powershell
./tools/Package-CyberSpine.ps1 -VerifyDirectory 'C:\Builds\CyberSpine 解压目录'
```

原 Gate 1 打包入口已由此脚本取代。[Gate 2](../tools/gate2-acceptance/README.md) 保留为 GPUI 历史试验和日志核对说明。

## 开发构建

开发构建使用共享的 .NET 10 x64 运行时和 Windows App Runtime 2.7.2 x64。重新构建前先退出正在使用输出目录的 CyberSpine 进程。

```powershell
./clients/CyberSpine.WinUI/build.ps1
```

在仓库同级的 `Builds/WinUI3` 双击 `CyberSpine.exe`，也可以在构建时传 `-Launch`。保留同目录的 `CyberSpineResident.exe`、`cyberspine-tray.exe`、DLL、PRI 和 XBF。自带 SDK 时可用 `-DotNet` 指定完整路径。构建中间文件放在 `Builds/Cache`。

前端程序集和 .NET 描述文件分别为 `CyberSpine.dll`、`CyberSpine.deps.json` 和 `CyberSpine.runtimeconfig.json`。重用输出目录时，脚本会清理旧前端的同名配套文件和旧入口。

双击冷启动的托盘会打开 WinUI。关闭 WinUI 窗口只退出窗口。需要停止托盘管理的后台时，右键任务栏通知区的 CyberSpine 图标，选「退出托盘」。图标可能在隐藏图标菜单里。后台退出后，当前窗口会显示断开连接。需要重新运行时，关闭窗口再双击。

需要从终端手动启动同版本后台时，用普通 CLI 构建保留控制台。先在仓库根目录打开 PowerShell 7 并执行以下命令。

```powershell
cargo build --locked --release -p cyberspine-app --target x86_64-pc-windows-msvc --target-dir ../Builds/Cache/Cargo
$resident = (Resolve-Path -LiteralPath '..\Builds\Cache\Cargo\x86_64-pc-windows-msvc\release\CyberSpineResident.exe').Path
& $resident --launch
```

在另一个 PowerShell 7 终端从仓库根目录执行以下命令，让 WinUI 连接这个后台。

```powershell
$resident = (Resolve-Path -LiteralPath '..\Builds\Cache\Cargo\x86_64-pc-windows-msvc\release\CyberSpineResident.exe').Path
./clients/CyberSpine.WinUI/build.ps1 -ResidentImage $resident -Launch
```

`-ResidentImage` 会把可信的绝对路径写入 `resident-image.txt`，供 WinUI 连接原位置的后台。默认构建保留已有的这份配置。若升级前配置了旧文件名，请重新指定同版本的 `CyberSpineResident.exe`，或把这份配置移出输出目录以使用同目录配套。原路径后台由其启动入口负责退出。通过终端启动时，到原终端按 Ctrl+C。

升级前已开启登录自启时，在新托盘菜单中点「开机自启：登记路径或命令不匹配（点击修复）」，登记新的后台路径。

## 手动试用工作区批准

从同一构建的输出目录双击 `CyberSpine.exe`，后台默认信任其自身同目录下的
`CyberSpine.exe` 映像路径，无需设置环境变量。试用需要恰好一个已登记且可用的
工作区。在「待确认」发起试用后，托盘菜单也会显示这条待确认。请从可信的安装目录
运行配套程序，并限制其他用户对该目录的写入。

如果开发时从其他目录手动启动后台，可在**启动后台**的 PowerShell 中用
`CYBERSPINE_WINUI_REVIEW_IMAGE` 指定本次构建的 `CyberSpine.exe` 完整路径，
再以 `-ResidentImage` 连接该后台。

在本机解锁的桌面打开 WinUI「待确认」，切到窗口前台后点「批准打开」。后台会在
接受批准前和发出打开请求前向 Windows 核对登录、输入桌面及请求窗口。被拦截时可点
「查看原因」。看到「资源管理器已接受打开请求」后，可在资源管理器确认实际目录。

## 数据与边界

Rust 桥接 DLL 复用现有的 UI 令牌发现、管道角色、认证和用户校验。连接时使用同目录后台映像以及明确配置的外部后台映像。冷启动只执行同目录配套，启动前校验托盘和后台文件的构建指纹。与 `CyberSpineResident.exe --launch` 一样，默认开启前台应用、空闲、Wi-Fi 连接状态和供电方式的感知。窗口摘要沿用插件宿主保存的开关，新安装时默认关闭。已有后台沿用它自己的采集与暂停状态。「设置」显示后台报告的采集设置，取不到状态时会明确标示。

桥接返回有限大小的版本化 UTF-8 展示数据，并通过现有界面角色提交单条建议的决定。普通建议的路径和批准凭证留在后台，后台核对建议、执行并保存结果。C# 在工作线程调用它，连接正常时每五秒刷新。断连退避到最长三十秒并清空旧的展示数据。当前应用及持续时间只使用后台已观测的读数，历史沿用 GPUI 的活动回退条件。关闭 WinUI 窗口会结束客户端进程，采集仍由 Rust 后台负责。

原生 XAML 控件使用微软 Windows App SDK。NuGet 依赖由微软维护，二进制许可见各包的 `license.txt`。WinUI NuGet 包会传递提供 WebView2 组件，客户端的页面全部使用 XAML，既有运行验证中没有加载 WebView2Loader。

## Windows 验收

用同一版本的后台依次运行 WinUI 和 GPUI。记录 Windows 版本、缩放、主题和电源模式。

1. 退出旧托盘和后台，从资源管理器双击新解压目录根部的 `CyberSpine.exe`。确认没有控制台黑框、窗口出现、托盘和 `CyberSpineResident.exe` 自动启动，窗口自动连上后台。切换应用并锁屏、解锁，核对当前前台、今日用时、近期时段，以及空白和未知状态。
2. 用「退出托盘」停止双击拉起的后台，确认 WinUI 清除旧数据。关窗再双击，确认重新开始连接。旧命令行路径另验一次。
3. 记录从启动到首屏的时间、滚动和切换页面时的响应、前端内存和后台空闲资源用量。
   检查混合 DPI、浅色和深色模式、键盘及屏幕阅读器。
4. 关闭 WinUI，确认前端进程退出，Rust 后台继续记录。重新打开后核对期间新增的活动。

5. 触发一条实际工作区建议，在「待确认」核对工作区、原因和到期时间。批准后检查资源管理器和打开记录。分别试一次忽略、拒绝和过期，核对工作区没有打开。

- [WinUI 3 官方文档](https://learn.microsoft.com/en-us/windows/apps/winui/winui3/)
- [Windows App SDK 项目属性和自动初始化](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/project-properties)
- [Windows App SDK 发行通道](https://learn.microsoft.com/en-us/windows/apps/windows-app-sdk/release-channels)
