# 门槛 2 GPUI 历史验收

当前成品使用 [CyberSpine WinUI 打包流程](../../docs/winui3-client.md#打包与双击启动)。
以下步骤用于复核旧版 GPUI 试验，其中 `cyberspine-ui-preview.exe` 负责批准、忽略和回读回执。
复核时使用保留的历史试用包，记录 `VERSION.txt` 中的提交号。日志核对脚本保留在源码仓库。

## 试用确认卡

不需要配置云端模型。在打包目录打开 PowerShell，运行以下命令，把最后一个参数换成你授权打开的现有文件夹。若托盘已运行，先从托盘菜单退出。

```powershell
.\cyberspine-tray.exe --workspace "试用工作区" "C:\Gate 2 Workspace"
```

打开 CyberSpine 窗口 →「关于」→「【试用】试用确认卡」。确认路径后点「批准打开」，应打开文件夹，并在「待确认」看到操作结果。也可以点「忽略」或等 60 秒，两种情况都不会打开文件夹。退出后用同一命令重启，已写入的结果仍可查看。

试用确认卡也可以用下文的日志命令核对。批准前记下 `receipt_count`，实际打开文件夹后用这个数运行 `-BaselineCount` 检查。看到 `delta=1` 后，重启常驻并在窗口中核对同一条回执。

## 云端判断验收

用当前试用包，在同一个已解锁的 Windows 会话里验收。沿用私有验收安装和获准的感知设置。全程使用同一审批数据库和同一个追加写入的 `resident.log`。

先正常退出已有托盘及常驻。使用已配置 `DEEPSEEK_API_KEY` 的命令提示符，进入安装目录后运行下列命令，将示例目录换成已存在的本地绝对目录。`--workspace` 为本次常驻登记一个测试工作区。保持 Wi-Fi 已连接，在每次启动常驻后的 5 分钟内切换前台应用。

```bat
cyberspine-tray.exe --sense-wifi --sense-power --approve-deepseek-judgement observed --workspace "Gate 2 Workspace" "C:\Gate 2 Workspace"
```

显式授权的这一轮在本地默认静默时段（22:00–07:00）内也可运行。未经显式授权的判断轮次和简报路径仍遵守静默时段。

这项试验使用启动时明确授权的 DeepSeek 云端判断，最多发送两次请求。解锁后恢复工作区属于独立的本机规则试验。两个感知开关均需显式传入。若 Wi-Fi 或电源状态无法观测而使上下文未知，触发的轮次会在 `resident.log` 中记录 `ContextBlocked`，且不调用 DeepSeek。若已明确判定离线，则记录 `Offline`。

等托盘托管的常驻连通后，通过托盘打开状态窗口，也可直接运行同目录的 `cyberspine-ui-preview.exe`。请真人操作托盘，批准须由真人在状态窗口内点击，或在窗口内用键盘激活「批准」。

## 六步验收

1. **触发卡片。** 在两个前台应用间切换并等待常驻采样，打开状态窗口，在「待确认动作」中找到「打开已登记的工作区」。先在源码仓库根目录用 Windows PowerShell 5.1 运行下面的命令，记下 `receipt_count` 的 `count`，首次验收时可以是 0。若没有卡片，查看 `resident.log` 的 `Desktop judgement round=` 行，确认初步判断有没有触发进一步判断、后者有没有建议打开工作区。也可查找 `Cannot open workspace review ledger` 或 `Cannot open pending review ledger`。若窗口打不开，查看 `tray.log` 的 `Tray click:`、`Tray menu selected: open-window` 和 `Status window stopped:`。

   ```powershell
   .\tools\gate2-acceptance\Check-Gate2.ps1
   ```

2. **批准一次。** 让状态窗口保持前台至少一秒，等「批准」启用后操作一次。卡片应在刷新后退出待确认列表。若按钮未启用或提交被拒，先看窗口反馈，再查 `tray.log` 的 `Resident control state:` 和 `resident.log` 的 `Cannot open workspace review ledger`。批准若在执行前被阻止，可能没有执行事件。
3. **确认实际打开和窗口回执。** 资源管理器应打开已登记目录。「最近执行回执」应增加一条带 UTC 时间的「打开工作区」记录，结果为「资源管理器已接受打开请求」。记下时间。若打开或回执失败，查 `resident.log` 最新的 `action=action_failed kind=open_workspace reason=… receipt=…`，以及成功打开但写回未确认的 `action=action_executed kind=open_workspace receipt=unavailable`。
4. **核对计数加一。** 将下面的 `0` 换成第 1 步记下的计数。预期 `receipt_count` 为原计数加一，`baseline_delta` 为 `PASS` 且 `delta=1`，`execution_writeback` 与 `action_failed` 均为 `PASS`。若失败，查看 `resident.log` 中的 `action=action_executed kind=open_workspace receipt=recorded` 和脚本标出的最新失败行号。

   ```powershell
   .\tools\gate2-acceptance\Check-Gate2.ps1 -BaselineCount 0
   ```

5. **重启常驻后回读。** 正常停止并重启常驻，沿用原审批数据库和启动参数。重开状态窗口，「最近执行回执」应显示第 3 步相同的 UTC 时间和结果，资源管理器没有新增打开请求。沿用第 1 步基线重跑第 4 步命令，仍为 `delta=1`。若回执未回读，先看窗口反馈，并检查 `resident.log` 的 `Cannot open workspace review ledger`；若重启未连通，查看 `tray.log` 的 `Resident stopped:` 或 `Startup timed out waiting for authenticated resident IPC`。
6. **忽略后核对没有执行。** 等任何冷却结束。在第 5 步新常驻的 5 分钟窗口内触发第二张卡片，点「忽略」。每次启动只授权一轮，若该轮已用完或超时，先用同一条托盘命令重新启动。应看到忽略反馈，卡片退出待确认列表，资源管理器没有新增打开请求，回执列表没有新增记录。继续沿用第 1 步基线重跑第 4 步命令，仍为 `delta=1`。若计数变化，检查 `resident.log` 新增的 `action=action_executed` 或 `action=action_failed` 行。忽略的确认与冷却反馈在状态窗口查看。

## 读脚本结果

- `-LogDir` 默认为 `%LOCALAPPDATA%\CyberSpine\logs`。使用其他验收日志目录时，每次都传入同一个 `-LogDir`。日志若轮转或被截断，需要重新取基线。
- `receipt_count` 统计整份日志的已入账执行事件。省略 `-BaselineCount` 可取当前计数，计数为 0 时会显示 `FAIL`。提供基线时，`baseline_delta` 检查恰好增加一条。
- 脚本能识别末尾带建议编号的当前日志和没有编号的旧日志。资源管理器接受了打开请求、但回执未写入时，`execution_writeback` 会报 `FAIL`，这次请求不会计入 `receipt_count`。
- `action_failed` 统计整份日志的失败事件，历史失败也会报 `FAIL`。脚本只显示最新失败的行号、已知原因和回执状态。
- `process_cyberspine-tray` 和 `process_cyberspine` 按进程名报告存活。窗口里的连接状态用于确认常驻可用。`log_last_modified` 显示文件的 UTC 修改时间。
- 每项输出 `PASS`、`FAIL` 或 `UNKNOWN`。用状态窗口回读第 5 步的回执来验收持久性。脚本只读取日志和进程状态。
