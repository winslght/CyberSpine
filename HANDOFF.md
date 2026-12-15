晋宇可用这条考前待验线在 Windows 一轮核对双击启动、关窗后继续记录、暂停及托盘退出，并查看对话排版、日志摘要和版本。

## 交付与重放

基线 `701be5b`，唯一待验分支 `feat/296-pre-exam-winui`，包 `/tmp/cyberspine-task296.bundle`。按 289 → 286 → 291 squash，作者与提交者均为 `winslght <winslght@users.noreply.github.com>`。分支和 bundle 供本地验收，未推送，未合入 `develop`。287 跳过，288、292、293、294、295 留考后。

在已有 `701be5b` 的干净 clone 中，先把 bundle 复制到本机，再执行以下命令。Windows 用 bundle 的本机路径替换示例中的 `/tmp/...`。

```bash
git bundle verify /tmp/cyberspine-task296.bundle
git fetch /tmp/cyberspine-task296.bundle refs/heads/feat/296-pre-exam-winui:refs/remotes/bundle/296
git switch -c feat/296-pre-exam-winui 701be5b
git cherry-pick --ff 701be5b..bundle/296
git log --reverse --oneline 701be5b..HEAD
git status --short
```

| 刀 | 输入核对与接合 |
| --- | --- |
| 289 | 指定的 `/tmp/cyberspine-task289.bundle` 只指向基线。使用原交付目录 `/tmp/cyberspine-task289-delivery/cyberspine-task289.bundle` 中父提交为 `701be5b` 的 `2b4987b`。纳入原始对话正文、模板、Markdig 引用与锁文件。无冲突。squash 后文件树与原提交完全一致，落点为 `6637bf3`。 |
| 286 | `git show 024385c` 对照 `/tmp/cyberspine-task286/HANDOFF.md` 的独立交接说明。bundle 内的 HANDOFF 是旧 273 文档。改动限于 WinUI 日志和关于页面、只读桥导出、托盘日志路径与文件检查复用、共享日志筛选与脱敏摘要及相关测试。共享筛选同步影响 GPUI 现有日志页。无冲突。`MainWindow.xaml` 自动合并，保留 289 的对话正文绑定并接入新导航和页面。暂存 diff 的稳定 patch ID 与原补丁一致，落点为 `7993bae`。 |
| 291 | `d335bc8` 无文本冲突。项目文件自动保留 Markdig 引用并新增 `ResidentSha256`、`TraySha256`；`MainWindow.xaml.cs` 保留日志／关于导航并接入 291 启动和刷新；桥 `lib.rs` 保留 286 的 `diagnostics` 并接入 291 启动探测。零上下文 diff 的增删行与原补丁一致，原 291 交接文档替换为本页。设置页开机启动优先查找旧 `resident-image.txt` 的行为保留。落点是 `bundle/296`。 |

289 沿用锁定的 Markdig 1.6.0 做本地 Markdown 解析。原交接记录了 BSD-2-Clause 许可、持续维护状态，以及手写解析器与 WebView 排版两个备选。分发二进制时随包保留上游版权和许可通知。 [NuGet 包](https://www.nuget.org/packages/Markdig/1.6.0) · [上游发行记录](https://github.com/xoofx/markdig/releases/tag/1.6.0)

## Linux 验证

Rust 1.100.1，.NET SDK 10.0.405。逐刀完成下列验证后才试合下一刀。日志与复跑脚本在 Linux 构建机的 `/tmp/Builds/Task296`，从待验 checkout 运行 `bash /tmp/Builds/Task296/check-stage.sh <阶段名>`。构建缓存和验证输出在仓库同级的 `Builds`；全新机器须先备齐锁定依赖。

- **逐刀 Rust 检查**。工作区与独立 tray manifest 均运行 `cargo fmt … -- --check`、锁定离线 Clippy 和 `cargo test … --locked --offline`。289 另验证 Markdown 的渲染与回退。286 工作区测试实际运行日志筛选、旧日志脱敏、关于 JSON 和输出缓冲边界。291 另用 Linux 上的进程／IPC 替身检查已有后台的复用分支、配套文件缺失与指纹不匹配、托盘启动参数，再实际执行 PowerShell 构建脚本并用构建工具替身核对配套文件、指纹参数与旧路径兼容。
- **Clippy 基线差异**。严格 `cargo clippy --workspace --all-targets --locked --offline -- -D warnings` 在原样 `701be5b` 与 289 都因 `cyberspine-ui/src/shell.rs:437` 的 `focused` 未使用而失败。逐刀保留 `-D warnings`，将 `dead_code` 输出为可逐条对照的诊断（`--force-warn dead_code`）。基线也以相同参数跑完，诊断门禁按目标、文件、位置、诊断名和文本核对，另一个已知项是 `confirmed_flow` 中引用的 `confirmation/card/feed.rs:63` 的 `remove_acknowledged`。逐刀对照未出现新增诊断。独立 tray 的 Clippy 对直接目标使用 `-D warnings`，依赖仍可报告基线警告。
- **Windows GNU**。对 app、IPC、桥及独立 tray 的 Windows 代码和测试目标运行 `cargo clippy --no-deps --target x86_64-pc-windows-gnu … --all-targets --locked --offline -- -D warnings`。用 `LIBSQLITE3_SYS_USE_PKG_CONFIG=1 SQLITE3_LIB_DIR=/usr/lib SQLITE3_INCLUDE_DIR=/usr/include` 跑交叉类型检查。检查覆盖 Windows 条件编译，未链接或运行 GNU 程序。
- **WinUI C#**。逐刀用锁定的 WinUI 2.7.2 投影、实际 Markdig 和从对应 XAML 提取的字段替身编译全部 C#，同时检查 Markdown 正文绑定、`Decide` 包装和 `DecideNative` 签名与调用、锁定包还原。289 的完整 WinUI 项目构建到原生 `XamlCompiler.exe` 时在 Linux 返回 `Exec format error`。最终组合重试得到相同结果，原生 XAML 和完整 Windows 构建留给真机。
- **干净 clone**。先单独 clone `develop` 到 `/tmp/cyberspine-296-replay.MEy1Su`，从该 clone 验证并取 bundle，再从 `701be5b` 重放。Git 重放和同套 Linux 检查记录保存在 `/tmp/Builds/Task296/replay.log`、`replay-linux.log`、`replay-windows.log`、`replay-managed.log`。

Windows 真机待验。Linux 未验证原生 XAML、安装目录里的 MSVC DLL 实际加载、Windows 命名管道、桌面采集、窗口与托盘生命周期、焦点、DPI、主题和运行性能。此轮不执行工作区批准，门槛 2 批准执行半圈没有实机结论。

## Windows 一轮验收（北京时间）

先从各自入口退出旧 WinUI、托盘和常驻后台。手动删除旧构建目录 `..\Builds\WinUI3\resident-image.txt`，只删这一份旧路径配置，保留活动记录。设置页的「开机启动」会先读该文件，默认构建会保留已有文件。从仓库根目录用 PowerShell 7 执行 `./clients/CyberSpine.WinUI/build.ps1`，省略 `-ResidentImage` 和 `-Launch`。Rust 后台、托盘、桥和 WinUI 必须来自同一修订。脚本结束后确认 `..\Builds\WinUI3\resident-image.txt` 仍未出现。完整构建失败也按下列归因规则退回。

| 步 | 怎么验与通过信号 | 不过退回 |
| --- | --- | --- |
| 1. 冷启动 | 确认旧进程已退出后，双击 `..\Builds\WinUI3\CyberSpine.WinUI.exe`。应出现托盘并显示后台已连接，无需手动启动 Rust。设置中前台、空闲开，屏幕、Wi-Fi、电源关。切换真实应用各停十几秒，从活动时间线核对应用和北京时间。 | 退 `701be5b`。若能确认只有 291 的启动路径有问题且 Markdown 正常，考前最多保 289。 |
| 2. 关窗仍记 | 记下后台 PID，关 WinUI，确认前端进程退出。切换应用，再从托盘「打开状态窗口」重开，两次核对同一后台 PID，时间线应补出关窗时段。再把**托盘拉起的 WinUI** 单独关掉，确认托盘和后台仍在、继续记。 | 退 `701be5b`。若定位到 291 且 Markdown 正常，最多保 289。 |
| 3. 暂停保持 | 设置里点「暂停记录」，等显示已暂停。关窗，切换应用，再双击打开，核对后台 PID 未变、仍暂停、暂停期无新增活动。点「恢复记录」后应重新出现真实活动。 | 退 `701be5b`。仅在证实问题来自 291 且 Markdown 正常时保 289。 |
| 4. 托盘退出 | 保持双击打开的窗口，从托盘选「退出托盘」。确认图标和 Rust 后台干净退出，窗口显示断连。关窗再双击应能重启。再关掉双击打开的窗口，从托盘拉起一次 WinUI，选择「退出托盘」，分别记下 WinUI 和后台是否退出。托盘拉起的 WinUI 可能因进程 Job 一起关闭，这条路径必须实测并与双击路径分别记结果。后台遗留、关 WinUI 误停后台、重复再启失败或退出行为不符合验收预期，均记不过。 | 退 `701be5b`。若只坏在 291 且 Markdown 正常，最多保 289。 |
| 5. Markdown、日志、关于 | 用现有已配置的对话后端问当天真实活动，要求用标题、列表和代码格式回复。核对回复排版和实际活动，发送前预览与已有详情能展开。去「日志」用真实启动和活动查看摘要，切换「全部／错误／判断／看到」，空分类有说明。去「关于」看客户端与实际加载的日志组件版本，后台版本无法确认时明确标示。页面和刷新过程无崩溃。顺手在当前缩放和深浅主题下检查焦点、可读性和翻页响应。 | Markdown 坏、归因不清或多处坏，退 `701be5b`。仅日志／关于归因到 286 且 289/291 通过，可剥掉 286 保 289 → 291。 |

退版前先退出整套进程，切换到对应修订，整套重编。用 `git switch --detach 701be5b` 退基线，或用 `git switch --detach 6637bf3` 保 289。保 289 或退基线时恢复 [原版手动启动后台与显式 `-ResidentImage` 的构建方式](docs/winui3-client.md)，该文档要在相应修订下阅读。只有 286 单独失败时才从 `6637bf3` 套回这条待验线的最后一刀。已用临时 Git 索引验证 291 补丁能套回 289，且代码增删与原 291 一致。无需为备选提前建分支。执行后整套重编并复核受影响的真机路径。

```bash
set -o pipefail
git switch --detach 6637bf3
git diff --binary bundle/296^ bundle/296 -- . ':(exclude)HANDOFF.md' | git apply --index --3way
```

## 独立判断/异议

- Linux 对照编译可发现合并时遗留的 C# 签名，Windows GNU 交叉检查可编译 Windows 条件下的 Rust 和测试代码。托盘 Job 的收尾、窗口再开和暂停保持，仍应以同一套 Windows 进程的真实行为判定。
- 286 更新共享筛选，同时给 WinUI 只读日志摘要入口。考前只有一轮真机，先判断第 1–4 步是否可用。只有第 5 步能把问题明确缩到 286，才有依据保 289 → 291。
