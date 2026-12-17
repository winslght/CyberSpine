# WinUI 3 客户端

WinUI 3 客户端从 Rust 后台读取活动、判断和工作区建议。双击窗口程序时，它会连接已经运行的配套后台，或者通过托盘启动后台。本页描述 418 候选的源码实现，Windows 真机验收仍待进行。

- **今日概览**显示当前前台、当前情况、情况说明、近七日专注统计和最近判断。点击最近判断或本机规则变化可进入「判断」并定位记录。点「查看今天的全部时段」进入「活动记录」。
- **活动记录**可选今天、昨天或今天内近 3 小时。按北京时间显示活动时序、应用用时占比和缺口。点色块、应用或「其他应用」查看对应时段，也可输入北京时间定位并翻页。缺口会根据已有证据显示原因，证据不足时显示未知。
- **本日小结**汇总当天已记录的前台和锁屏用时等信息，可展开证据并翻页。
- **判断**显示应用切换判断与本机规则。卡片标明来源，展开可查看当时的观察、判断过程和已有建议。
- **待确认**显示建议打开的工作区、原因和到期时间。批准打开只对当前这条建议生效，忽略和拒绝会关闭建议。「最近打开回执」显示后台保存的处理结果。
- **日志**在页内显示近期后台原日志行，可按「全部」「错误」「判断」「执行」「看到」筛选。选择「启动耗时」可查本机最近 100 次启动，按北京时间倒序排列。输入日期或时分前缀，按 Enter 或点「刷新日志」。

## 对话与插件商店

输入框下方平铺「已安装 Codex」「集成 Codex」和「DeepSeek」。首次打开时，若存在非空的 `DEEPSEEK_API_KEY`，默认选择 DeepSeek。否则依次检查已安装 Codex、集成 Codex 和已配置密钥的 DeepSeek，选择首个就绪的服务。已保存的选择会恢复，点选暂不可用的服务可查看原因。换服务会开启新对话。已安装 Codex 需要通过兼容性检查并已登录。集成 Codex 随 ZIP 提供，先在「集成 Codex 怎么登录」复制命令，按提示登录，再点「重新检查 Codex」。登录状态保存在当前解压目录，换目录后需要重新登录。DeepSeek 可在「设置」填写 API 密钥。

两种 Codex 都可通过受控工具查询获准读取的本机活动和判断记录。手动选择 DeepSeek 时，可展开「发送前看看会带哪些记录」查看预览。实际发送前会重新检查可附带的内容，回复详情可核对实际发送范围。普通对话可能附带获准发送的应用名单，不含用时和时段。

例如问「今天 Chrome 用了多久」，后台直接从本机前台时段统计。较复杂的用时问法可由 Codex 提供查询参数，模型只收到处理回执。点答案下的「查看本机查询详情」，可核对工具调用状态、应用、北京时间起止、毫秒数、记录覆盖和完整性。没有活动记录、覆盖有缺口和已记录时段内未见该应用各有相应提示。详情提供覆盖首末时刻与累计量，内部缺口可到活动记录逐段核对。

当你明确要求打开已登记的工作区时，两种 Codex 可请求生成待确认卡。此入口需要恰好一个可用登记，由后台沿用单次批准流程并等待回执。实际打开情况仍要在资源管理器核对。

首次打开对话时可选择是否开启使用记录。选择「暂时不用」后，仍可从对话状态行、概览的今天用时空状态或活动记录的今天空状态开启。普通记录只保存前台应用及其使用起止时间。窗口标题在「管理记录」中单独开启，关闭使用记录时也会关闭标题选项。

手动选择 DeepSeek 后，可点本机统计对应提问下的「发送这条统计」。确认面板会显示收件服务、密钥标识、原问题及五项统计。勾选「记住」后，同一服务、同一密钥、同一应用的单个北京时间自然日统计仍需手动点发送。换服务、换密钥或扩大范围会要求重新确认。可在「统计发送授权」查看或撤销授权。分享后，对话显示发送状态，用时继续以本机答案为准。

「插件商店」可按名称或说明搜索，并用「全部」「已安装」「可安装」「已启用」「已停用」筛选卡片。「应用及窗口感知」卡片可管理兼容的本地包及应用使用记录。它显示安装与升级状态，关闭卡片会停止应用记录和标题采集。安装或升级后需手动开启。卸载删除安装副本，保留已有活动记录。参见[本地插件规范](plugin-spec.md)。

## 打包与双击启动

Windows 成品在 PC 本地编译和打包。GitHub 的 `.github/workflows/ci.yml` 和 `.github/workflows/windows-package.yml` 两条流水线已停。CodeQL 仍开启，推送 `dev` 仍会触发 GitHub 上的 CodeQL 构建。详见 [Git 开发规范](git-workflow.md#七测试与发布)。

1. **准备 Windows x64 PC。** 打开 PowerShell 7，准备 Git、Rust MSVC 工具链（`x86_64-pc-windows-msvc`，最低 Rust 版本见 [Cargo.toml](../Cargo.toml)）、MSVC C++ 构建工具、Windows SDK 10.0.26100 和 x64 .NET SDK（精确版本见 [global.json](../global.json)）。确保 `python` 指向 Python 3，`tar` 命令可用，网络可获取构建依赖和脚本固定的集成 Codex 发行文件。
2. **从 bundle 检出候选。** 将 bundle 复制到 PC，在新建的空目录打开 PowerShell 7。以下命令适用于包含完整历史的 bundle。将路径和分支引用换成交接记录里的值，`git bundle list-heads` 可列出引用。每条命令成功后再执行下一条。

   ```powershell
   $bundle = 'C:\交接\候选.bundle'
   $candidateRef = 'refs/heads/候选分支'
   git init
   git bundle verify $bundle
   git bundle list-heads $bundle
   git fetch $bundle $candidateRef
   git switch --detach FETCH_HEAD
   git rev-parse HEAD
   git ls-tree -r --name-only HEAD -- .github/workflows/ci.yml .github/workflows/windows-package.yml
   git status --porcelain
   ```

   确认 `HEAD` 与交接记录的完整 SHA 一致，且最后两条命令均无输出。候选可直接用于本机打包。
3. **在仓库根目录本地编译和打包。** 运行 [Package-CyberSpine.ps1](../tools/Package-CyberSpine.ps1)，它会构建 WinUI、Rust 后台、桥接、托盘和根目录启动器。首次打包直接执行以下命令。

   ```powershell
   ./tools/Package-CyberSpine.ps1
   ```

   有上一包时，可将其中 `VERSION.txt` 的 `commit=` 后 40 位完整 SHA 传给本次打包。

   ```powershell
   $previous = (Select-String -LiteralPath 'C:\Builds\上一包解压目录\VERSION.txt' -Pattern '^commit=([0-9a-f]{40})$').Matches[0].Groups[1].Value
   ./tools/Package-CyberSpine.ps1 -PreviousPackageCommit $previous
   ```

4. **核对成品和保留数量。** 脚本在发布成品前检查 ZIP 结构、四行说明和包内 SHA-256 清单，并在临时目录核验集成 Codex 握手。成品在仓库同级的 `Builds/CyberSpinePackages`，构建缓存放在 `Builds/Cache`。ZIP 名称为 `CyberSpine-yyyyMMdd-HHmm.zip`，用北京时间精确到分钟。同一分钟成功重建会替换同名包。写入成品后，脚本保留本次 ZIP，再从符合命名格式的旧包中按文件名倒序保留前两个，清理顺利时总共最多三个。旧包删不掉时，脚本会报错，列出文件和原因，并给出已保存的新包路径。可用该路径再次核验 ZIP。

   ```powershell
   ./tools/Package-CyberSpine.ps1 -VerifyZip 'C:\Builds\CyberSpinePackages\CyberSpine-yyyyMMdd-HHmm.zip'
   ```

5. **解压并读四行说明。** 将整个 ZIP 解压到本机磁盘的新目录。单个 ZIP 无额外包裹目录或内嵌 ZIP，解压根目录只有 `CyberSpine.exe`、`VERSION.txt`、`这个包的说明.txt` 和 `runtime/`。确认 `VERSION.txt` 的 `commit=` 与交接 SHA 一致、`built_bjt=` 为北京时间（`+08:00`）、`version=0.0.1.0` 对应当前产品版本。`这个包的说明.txt` 按顺序包含四个非空行。

   - `改动：` 先写说明源中的候选功能摘要，再写上一包比较。上一包的提交是当前提交的祖先时，列出区间内的短 SHA 和提交标题。同一提交、未提供上一包提交或历史无法比较时，写明相应原因。
   - `建议验证：` 建议本次在 PC 上检查的内容。
   - `尚未验证：` 交付时仍待验证的内容。
   - `已知问题：` 随包记录的问题。

   改动摘要和后三行来自[说明源文件](../tools/windows-package-notes.json)。源文件或条目不可用时，脚本会警告，并在相应行写明原因。可从仓库根目录复核刚解压的目录，检查失败时脚本以非零状态退出。

   ```powershell
   ./tools/Package-CyberSpine.ps1 -VerifyDirectory 'C:\Builds\CyberSpine 解压目录'
   ```

6. **在资源管理器双击。** 如已有旧包在运行，先从通知区退出旧托盘。保留完整的 `runtime/`，双击解压根目录的 `CyberSpine.exe`。启动器打开 `runtime/CyberSpine.exe`，WinUI 冷启动时检查配套后台和托盘的构建指纹。按[实机验收清单](#windows-验收)核对窗口、托盘和后台是否正常启动并连接。

根工作区 `Cargo.toml` 的 `[workspace.package].version` 是产品版本来源。Rust 使用三段 SemVer，当前 Cargo 和独立托盘均为 `0.0.1`，Windows 产品版本为 `0.0.1.0`。后续数字尾号写作 Cargo 的 `0.0.1+数字`，WinUI 会将尾号写入程序集、文件版本和应用清单第四段。打包脚本从包内 WinUI 程序集读取版本并写入 `VERSION.txt`。内部插件按各自清单独立发布。

交付包采用 .NET 和 Windows App SDK 自包含发布。微软仍列出 Visual C++ x64 Redistributable 作为未打包应用的要求。首次发给其他机器前，应在干净的 Windows x64 会话里验证双击，记录 Visual C++ 运行库状态。微软文档列出各类部署的依赖。 [Windows App SDK 部署说明](https://learn.microsoft.com/en-us/windows/apps/windows-app-sdk/deployment-architecture)

原 Gate 1 打包入口已由此脚本取代。[Gate 2](../tools/gate2-acceptance/README.md) 提供回执日志核对和可选的云端判断验收。

## 开发构建

开发构建使用共享的 .NET 10 x64 运行时和 Windows App Runtime 2.7.2 x64。重新构建前先退出正在使用输出目录的 CyberSpine 进程。

```powershell
./clients/CyberSpine.WinUI/build.ps1
```

在仓库同级的 `Builds/WinUI3` 双击 `CyberSpine.exe`，也可以在构建时传 `-Launch`。保留同目录的 `CyberSpineResident.exe`、`cyberspine-tray.exe`、DLL、PRI 和 XBF。自带 SDK 时可用 `-DotNet` 指定完整路径。构建中间文件放在 `Builds/Cache`。

前端程序集和 .NET 描述文件分别为 `CyberSpine.dll`、`CyberSpine.deps.json` 和 `CyberSpine.runtimeconfig.json`。重用输出目录时，脚本会清理旧前端的同名配套文件和旧入口。

双击冷启动的托盘会打开 WinUI。关闭 WinUI 窗口时，前端先释放单实例键，再写完启动记录并退出。后台和托盘继续运行。再次从包根或启用的托盘入口开窗时，可接管空闲的键，或者请求已有窗口激活并等待窗口线程回执。约 350 毫秒仍在交接时可显示可取消的等待窗口，约 12 秒仍无法交接时会提示重试。实际前台焦点和旧包兼容性见[快速关窗重开](windows-pc-acceptance.md#快速关窗重开仍未真机验收)。需要停止托盘管理的后台时，右键任务栏通知区的 CyberSpine 图标，选「退出托盘」。图标可能在隐藏图标菜单里。后台退出后，当前窗口会显示断开连接。需要重新运行时，关闭窗口再双击。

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

在本机解锁的桌面打开 WinUI「待确认」，切到窗口前台后点「批准这一次」。后台会在
接受批准前和发出打开请求前向 Windows 核对登录、输入桌面及请求窗口。被拦截时可点
「查看原因」。回执可报告「资源管理器已接受打开请求」。实际打开的目录、次数和
重启后回执留存均需[在 Windows 上确认](windows-pc-acceptance.md#批准后执行一次并留下回执仍未真机验收)。

「设置」里的「工作区建议」可启用解锁或切回建议。「安静」和「主动」档需点「准备打开」，
「代办」会提前备好卡片。三档均需单次批准。同一登记目录的主动建议在忽略或自然到期后
冷却 5 分钟，拒绝后冷却 30 分钟。冷却覆盖不同触发来源、档位和同目录应用绑定，
落盘后可跨后台重启读取。跨重启大幅校时可能改变余量。详见[冷却验收](windows-pc-acceptance.md#主动建议冷却仍未真机验收)。

## 数据与边界

Rust 桥接 DLL 复用现有的 UI 令牌发现、管道角色、认证和用户校验。连接时使用同目录后台映像以及明确配置的外部后台映像。冷启动只执行同目录配套，启动前校验托盘和后台文件的构建指纹。与 `CyberSpineResident.exe --launch` 一样，默认开启空闲、Wi-Fi 连接状态和供电方式的感知。前台使用记录和窗口标题根据插件宿主保存的设置启动，新安装时均关闭。已有后台沿用它自己的采集与暂停状态。「设置」显示后台报告的采集设置，取不到状态时会明确标示。

桥接返回有限大小的版本化 UTF-8 展示数据，并通过现有界面角色提交单条建议的决定。普通建议的路径和批准凭证留在后台，后台核对建议、执行并保存结果。C# 在工作线程调用它，连接正常时每五秒刷新。断连退避到最长三十秒并清空旧的展示数据。当前应用及持续时间只使用后台已观测的读数，活动分布不可用时，历史保留未知状态。关闭 WinUI 窗口会结束客户端进程，采集仍由 Rust 后台负责。

原生 XAML 控件使用微软 Windows App SDK。NuGet 依赖由微软维护，二进制许可见各包的 `license.txt`。WinUI NuGet 包会传递提供 WebView2 组件，客户端的页面全部使用 XAML，418 候选的原生构建和运行仍待实机核对。

## Windows 验收

当前整合候选仍待完成下列真机验收。记录 `VERSION.txt` 的完整提交号、Windows 版本、缩放、主题和电源模式。

1. 退出旧托盘和后台，从资源管理器双击新解压目录根部的 `CyberSpine.exe`。确认没有控制台黑框、窗口出现、托盘和 `CyberSpineResident.exe` 自动启动，窗口自动连上后台。切换应用并锁屏、解锁，核对当前前台、今日用时、近期时段，以及空白和未知状态。
2. 在托盘打开的 WinUI 中观察「退出托盘」后的断连提示，确认旧的前台数据和待确认操作不可用。点击「重试连接」，核对后台重新启动和数据恢复。另验托盘仍在但后台已停、后台占用、配套文件缺失、桥接不匹配和旧命令行启动路径。
3. 录屏核对冷启动、暖启动和托盘重开。延迟后台连接，确认窗口出现后可先编辑消息，超过 15 秒仍显示等待，未就绪时尝试发送有提示，草稿保留。在「日志」选择「启动耗时」，按北京时间查找并核对首帧、输入可编辑、后台认证连接和服务检测四个阶段。分别验证明确错误及重试。记录滚动和切换页面响应、前端内存和后台空闲资源，检查混合 DPI、浅深主题、键盘及屏幕阅读器。
4. 记录前端、托盘与后台进程 ID。关闭 WinUI 后确认前端退出，托盘和后台保持原进程并继续记录。从托盘菜单和双击分别重开，核对自动连接、期间新增的活动、已确认的服务与主动程度、仍有效的待确认项及原到期时间。另验快速关窗重开。在测试 Windows 用户下沿用旧托盘配置，分别以原开关开启、关闭两种状态启动新包，确认残留的前端偏好不影响读取。切换开关并重启托盘，核对菜单、双击、保存状态及其他设置。
5. 触发一条实际工作区建议，在「待确认」核对工作区、原因和到期时间。核对卡片上的单次批准说明。批准后检查资源管理器仅打开该目录一次，重启客户端和后台后核对同一条回执。再验失焦、锁屏、忽略、拒绝、过期和重复提交，确认没有额外打开。
6. 分别选择已安装 Codex、集成 Codex 和 DeepSeek，核对服务标头、登录或密钥提示及实际回复。让两种 Codex 分别处于暂不可用状态，核对来源栏和提示区的检测原因、已读到的版本和处理建议。确认选择仍保留，尝试发送时能看到原因并保留草稿。恢复后点击「重新检查 Codex」，确认可点「重试发送」沿用原服务，也可手动切换到已配置的 DeepSeek 后点普通「发送」。等待本轮结果时草稿可见且只读，成功后才清空。连续查询两个应用，逐条展开「查看本机查询详情」并与活动记录对照。分别覆盖空库、部分覆盖和全覆盖未出现目标应用，并核对 DeepSeek 的发送范围和统计发送授权。
7. 在「插件商店」核对「应用及窗口感知」的版本和启停状态。用兼容的本地试验包走一遍安装、升级、卸载和重新开启，核对两项采集联动、子进程停止及历史记录保留。
8. 从概览点开最近判断和本机规则变化，核对跳转到对应记录及卡片来源。在「活动记录」选今天或昨天，定位一个有记录和一个无记录的北京时间，核对区段时序、应用占比及「其他应用」的明细。用锁屏、空闲、暂停、关闭记录和短应用停留产生可对照的时段，核对概览与活动页中的原因、起止、汇总和定位。核对普通模式重启后缺少证据的区段，以及诊断模式已有停机证据的区段。在「日志」切换五种筛选，核对显示的原日志行。在「插件商店」组合使用搜索与状态筛选，再清除筛选核对卡片恢复。

拿到 PC 本地打好的 ZIP 后，按 [Windows 单层包真机验收](windows-pc-acceptance.md)逐项判断通过或失败。

- [WinUI 3 官方文档](https://learn.microsoft.com/en-us/windows/apps/winui/winui3/)
- [Windows App SDK 项目属性和自动初始化](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/project-properties)
- [Windows App SDK 发行通道](https://learn.microsoft.com/en-us/windows/apps/windows-app-sdk/release-channels)
