# 门槛 2 PC 验收

使用已包含任务 238 的 Windows 构建，在同一个已解锁的 Windows 会话里验收。沿用私有验收安装、已登记的测试工作区和获准的感知设置。全程使用同一审批数据库和同一个追加写入的 `resident.log`。

先正常退出已有托盘及常驻。在安装目录的命令提示符中运行下列命令，将示例目录换成已存在的绝对目录。批准轮次要求在启动后 5 分钟内切换前台应用。

```bat
cyberspine-tray.exe --approve-deepseek-judgement unavailable --workspace "Gate 2 Workspace" "C:\Gate 2 Workspace"
```

这条托盘命令用于验证参数转发。托盘托管常驻默认关闭 Wi-Fi 和电源感知，因此申报 `unavailable`。现有判断门槛要求 Wi-Fi 和电源状态均已知，托盘命令无法完成下列判断和执行验收。

如果验收配置已获准启用这两项感知，可用同一构建的控制台版 `cyberspine.exe` 验收常驻流程。保持 Wi-Fi 已连接，使用相同的启动命令重启，并在每次启动后的 5 分钟内切换前台应用。

```bat
cyberspine.exe --launch --sense-wifi --sense-power --approve-deepseek-judgement observed --workspace "Gate 2 Workspace" "C:\Gate 2 Workspace" 2>>"%LOCALAPPDATA%\CyberSpine\logs\resident.log"
```

等手动启动的常驻连通后，再运行同目录的 `cyberspine-tray.exe`。可通过托盘打开状态窗口，也可直接运行同目录的 `cyberspine-ui-preview.exe`。合成点击托盘无效。请真人操作托盘，批准须由真人在状态窗口内点击，或在窗口内用键盘激活「批准」。

## 六步验收

1. **触发卡片。** 在两个前台应用间切换并等待常驻采样，打开状态窗口，在「待确认动作」中找到「打开已登记的工作区」。先在 Windows PowerShell 5.1 运行下面的命令，记下 `receipt_count` 的 `count`，首次验收时可以是 0。若没有卡片，查看 `resident.log` 的 `Cannot open workspace review ledger` 或 `Cannot open pending review ledger`。若窗口打不开，查看 `tray.log` 的 `Tray click:`、`Tray menu selected: open-window` 和 `Status window stopped:`。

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
6. **忽略后核对没有执行。** 等冷却结束并再次触发卡片，点「忽略」。应看到忽略反馈，卡片退出待确认列表，资源管理器没有新增打开请求，回执列表没有新增记录。继续沿用第 1 步基线重跑第 4 步命令，仍为 `delta=1`。若计数变化，检查 `resident.log` 新增的 `action=action_executed` 或 `action=action_failed` 行；忽略的确认与冷却反馈在状态窗口查看。

## 读脚本结果

- `-LogDir` 默认为 `%LOCALAPPDATA%\CyberSpine\logs`。使用其他验收日志目录时，每次都传入同一个 `-LogDir`。日志若轮转或被截断，需要重新取基线。
- `receipt_count` 统计整份日志的已入账执行事件。省略 `-BaselineCount` 可取当前计数，计数为 0 时会显示 `FAIL`。提供基线时，`baseline_delta` 检查恰好增加一条。
- `action_failed` 统计整份日志的失败事件。任务 238 的日志行没有可用于对账的提案标识，因此历史失败也会报 `FAIL`。脚本只显示最新失败的行号、已知原因和回执状态。
- `process_cyberspine-tray` 和 `process_cyberspine` 按进程名报告存活。窗口里的连接状态用于确认常驻可用。`log_last_modified` 显示文件的 UTC 修改时间。
- 每项输出 `PASS`、`FAIL` 或 `UNKNOWN`。用状态窗口回读第 5 步的回执来验收持久性。脚本只读取日志和进程状态。
