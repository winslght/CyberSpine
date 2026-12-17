# CyberSpine 本地插件规范 v2

resident 是插件的唯一宿主。v2 包通过子进程供数。v1 声明式包仍沿用已登记的宿主适配器、历史和审批。商店用一张「应用及窗口感知」卡片管理前台应用使用记录。窗口标题在对话页「管理记录」中独立开启，关闭使用记录时也关闭标题。安装目录及插件协议继续使用各自的 ID。

## v1 声明式目录包

Windows 根目录是 `%LOCALAPPDATA%\CyberSpine`。把下面的 UTF-8 JSON 保存为 `plugin-catalog\foreground-perception\plugin.json`。Linux 的开发 resident 使用其私有 IPC 目录作为根目录。

```json
{
  "protocol": 1,
  "id": "foreground-perception",
  "name": "前台应用",
  "description": "记录当前使用的应用",
  "icon": "apps",
  "version": "0.0.1.2",
  "category": "perception",
  "report_unavailable": true
}
```

- `id` 与目录名、resident 注册的适配器 ID 一致。最多 64 字节，以小写英文字母开头，后续各段只用小写英文字母和数字，段间单个连字符。路径分隔符、点、下划线、空段和大写字母均拒绝。Windows 注册 `foreground-perception`、`window-perception`。
- `name` 最多 120 字节，`description` 最多 240 字节，均为非空单行文本。图标是稳定标识，沿用 ID 字符规则，现有标识为 `apps`、`window`。类别首版为 `perception`。清单上限 2048 字节。拒绝未知字段、重复字段和非普通文件，目录链中的插件目录及清单拒绝符号链接和 Windows 重解析点。
- `protocol` 精确等于 1。插件版本是 `0.0.1.x`，末段为无前导零的十进制 `u32`，按数字比较。安装使用本地目录或该适配器的随包清单。升级要求同一 ID、同一协议且末段严格增大。宿主把已安装清单持久化，移动或改写来源目录不会改变已安装实例。
- 安装、升级完成后处于关闭状态，由晋宇确认开启。升级废弃该插件上一代信号、开关和会话缓存，新版使用新的代次。卸载清除已安装副本和在途信号，保留历史账本、拒绝记录、目录来源和可重装条目。其他插件不受影响。
- 把本地包放到 `plugin-catalog/<id>` 后，在商店刷新并选择安装或升级。商店目前不能下载插件。安装会把整个目录复制到 `plugin-installed/<id>-<version>`，沿用下文的目录、文件数和体积限制。随程序提供的声明式版本会在安装目录写入自己的清单。
- `plugins.db` 记录所选版本、清单和开关。宿主只把实际安装目录存在、清单与记录一致的包视为已安装。目录或清单缺失、被替换时，商店会提示重装，后台停止该包的采集。直接在安装目录放一个新版本不会自动登记。首次建库迁移 315 的 `perception-plugins/<id>` 及旧启动默认，旧版只存于数据库的 v1 清单会一次性落盘。数据库损坏或无法打开时采集停用，管理报告读不到状态。

## 神经信号 v1

信号在 resident 已登记适配器与宿主之间传递，插件管理 IPC 无法提交信号。两个方向使用同一信封，`body.kind` 标识方向和内容。时间为 Unix 毫秒，日志和产品需要显示日期时使用北京时间（UTC+08:00）。宿主用进程内代次和单调递增序号处理顺序，禁止用墙钟恢复旧状态。

```json
{
  "protocol": 1,
  "plugin_id": "foreground-perception",
  "generation": 2,
  "sequence": 1,
  "priority": "urgent",
  "unix_ms": 1797405300000,
  "body": { "kind": "reflex_unavailable" }
}
```

| 方向 | 优先级 | body 形状 | 处理 |
| --- | --- | --- | --- |
| 下行 | `control` | `{"kind":"set_enabled","enabled":false}` | resident 生命周期控制优先于采样。由用户点击或宿主安全策略决定。适配器验证 ID 和代次，再应用到现有采集入口。暂停、会话锁及原采集权限始终有效 |
| 上行 | `urgent` | `{"kind":"reflex_unavailable"}` | 开启该包的 `report_unavailable` 后，适配器发现读数不可用可立即发布只读健康事件，宿主即时接收并去重，不等待模型 |
| 上行 | `normal` | `{"kind":"perception","available":true}` | 转交适配器已有读数的可用性。采集到的实际 Fact 继续走原字段、权限及历史。统一信封首版只带可用性，无桌面内容 |

宿主拒绝来源适配器和 ID 不符、关闭或未安装、代次不符、重放序号、优先级与内容不符。启停、装卸和升级的状态提交先于新一轮采样。卸载和升级撤销旧代次，在途读数丢弃，窗口适配器沿用 315 的扫描退出和缓存清理机制。锁屏和全局暂停清空实时信号。既有历史继续按原保留周期管理。当前上行同步交付，不需要持久队列。未来引入队列时控制优先，其次处理紧急只读事件，普通读数可合并，消费前再次检查代次和权限。

## 反射授权与后续动作边界

- 已授权采集内的只读异常判断、去重、立即报告和清理本插件的无效实时读数可先行。只读反射不能提升权限、恢复已关闭的采集、读取任意目标或把内容交给外部服务。
- 打开文件、目录、应用、链接及任何改写、发送或外部调用，必须进入 resident 的提案和确认链。插件不得调用打开器或执行器。当前信号协议拒绝这类动作载荷。将来若有动作意图，必须由宿主针对已注册目标构造精确提案，审批来源用 `plugin_reflex`，经既有策略、用户确认、时限、目标身份复核及一次性执行授权。模型判断也由相同批准链约束。
- 插件发起动作仍是后续目标。届时须使用既有审批账本保存作用域和冷却，变更来源版本、重装或切换来源时仍沿用有效冷却。须把来源代次绑定到待审提案，在关闭、卸载或升级时撤回待审项，并在执行前再次校验。现有[工作区建议冷却](winui3-client.md#手动试用工作区批准)由后台负责。

## 插件管理桥接口

`cyberspine_plugin_list_v1(output, capacity)` 浏览。

`cyberspine_plugin_change_v1(input, length, output, capacity)` 接收 UTF-8 JSON，例 `{"id":"app-window-perception","operation":"disable"}`。操作枚举为 `install`、`uninstall`、`enable`、`disable`、`upgrade`。请求最多 512 字节，输出缓冲区至少 16 KiB。正数为 UTF-8 字节数，无终止 NUL，负数为桥入参或内部错误。输出容量在发送操作前验证。

JSON 回复包含 `version: 1`、`connected`、`plugins`、`enabled`、`error` 和 `notice`。每张卡片含 `id,name,description,icon,version,category,state`，四种状态为 `installed_enabled`、`installed_disabled`、`not_installed`、`upgrade_available`。商店清单用 `app-window-perception` 这张卡表示 `foreground-perception` 和 `window-perception`。顶层可选 `details` 按卡片 ID 提供 `process`、`upgrade_process`、`notice`、`package_error`、可升级版本 `available_version` 及缺少成员的标记 `missing_member`。操作回复中的 `operation_applied: true` 表示后台已提交操作，即使采集开关仍在确认。两个进程说明各含 `entry` 和 `permissions`。`package_error` 表示本地包已知有问题，商店显示原因并隐藏受影响的安装或升级入口。`version` 优先取已安装的前台应用包，只有窗口插件已安装时取窗口插件版本。未安装时给出候选版本。`enabled` 顶层数组给出后台确认的采集开关，包括有新版的情况。读操作不修改状态，安装和升级只能由已认证的 UI 通道发起。桥不写文件或猜测开关。卡片开启前台应用记录，关闭时一并关闭标题。旧配置原本两项都启用时迁移为仅启用应用记录，其他旧配置保持关闭。如果尚未确认实际开关状态，回复可以带卡片和 `busy`，显示「采集状态未确认」并保留「全部关闭」。旧 resident 无管理接口时，桥返回 `connected:false`，客户端可回读旧概览并显示只读卡。

## v2 进程目录包

- 参考包见 [examples/plugins/foreground-perception](../examples/plugins/foreground-perception)。把整个目录复制到 `%LOCALAPPDATA%\CyberSpine\plugin-catalog\foreground-perception`。商店里选择安装或升级，再开启。参考包使用 Python 3.8 及以上的标准库，后台启动时需要能从 PATH 找到已安装的 Python。Linux 开发宿主从私有 IPC 目录下查找包，参考包会报告当前平台无法读取前台应用。
- 沿用 v1 的清单字符、版本和 2048 字节限制。进程包设置 `protocol: 2`，新增 `entry: {"command":"foreground.py","interpreter":"python3","args":[]}` 与 `permissions: {"foreground_app":true,"window_title":false,"network":false}`。清单协议标识包格式，进程协议在握手中独立协商。
- 入口是相对包根的普通文件，最多 160 字节。路径各段只用英文字母、数字、点、下划线和连字符，以正斜杠分段，拒绝以点开头或以点结尾的段、空段、链接和重解析点。参数按数组原样传递，最多 8 个，每项最多 128 UTF-8 字节且无控制字符。省略 `interpreter` 时直接运行入口，例如 Windows 上的 `.exe` 或 Linux 上可执行的程序。程序可以用任何语言实现，运行时可随包提供。指定 `python3` 时，宿主用自己 PATH 里的绝对目录查找 `python.exe` 或 `python3`，以绝对路径启动，附加 `-I -u`、脚本绝对路径及声明的参数。宿主按参数数组启动，整个过程不调用 shell。
- 这个槽位支持的权限组合是读取前台应用、无窗口标题、无网络。能力由 `category` 及 `foreground_app` 声明。商店在装前、升级前和开启前展示入口和权限。插件是你自己装的本地程序，会以你的账户权限运行。声明告诉你程序按约定会做什么，系统没有用它限制程序能做什么。只安装你信任的包。插件不许绕过批准打开应用、文件、目录或链接，反射授权继续走上面的 v1 规则。
- 安装和升级将目录复制到 `plugin-installed/<id>-<version>`，拒绝普通文件和普通目录以外的内容。最多 512 个条目、8 层目录和 64 MiB 普通文件内容。已装副本独立于目录来源，升级同一 ID 要求发布版本升高，v1 可以升到 v2。安装和升级完成时关闭，由你再开启。卸载删除已安装的副本，保留目录来源和活动记录。包的工作目录是已安装的包根。子进程环境清空，仅在 Windows 保留 `SystemRoot` 和 `WINDIR`。包内参数也不得包含凭据。
- v2 握手或重试等待期间暂停窗口标题和前台应用采样。如果 v2 自动停用，窗口标题也停止采集。开启时缺少的成员使用随程序提供的版本。安装、升级和卸载通过同一张卡片操作，升级完成后两项都关闭。应用及窗口感知 v2 通过前台窗口定位进程，事件只带现有活动记录的应用可执行文件名 `app`。进程 ID、窗口句柄和绝对路径仅供窗口识别，且不发给宿主。参考包不读窗口标题，避免采集活动记录原来没有的字段。

## 子进程信号 v2

宿主写 stdin，插件写 stdout。两端用 UTF-8 JSON，每行一帧，LF 结束，含 LF 最多 4096 字节。stdout 只作协议通道。stderr 留作诊断通道，宿主每代最多读取 8192 字节后关闭管道，原文丢弃，只记读取字节数，界面显示受控原因。帧无持久队列，收发各最多排 8 帧。

信封沿用 v1 字段 `protocol`、`plugin_id`、`generation`、`sequence`、`priority`、`unix_ms` 和 `body`。下面的握手使用固定引导信封版本 2，双方通过 `supported_versions` 报告支持的消息版本。宿主目前只支持 2，共同版本为 2 才能进入采样。无共同版本时停用并显示原因。

```json
{"protocol":2,"plugin_id":"foreground-perception","generation":2,"sequence":1,"priority":"control","unix_ms":1797405300000,"body":{"kind":"hello","supported_versions":[2]}}
```

| 方向 | 优先级 | body | 语义 |
| --- | --- | --- | --- |
| 双向 | `control` | `{"kind":"hello","supported_versions":[2]}` | 宿主先发，插件回报版本。插件从宿主握手取得 ID 和非零代次 |
| 下行 | `control` | `{"kind":"set_enabled","enabled":true}` | 握手后显式启用。插件初始关闭且暂停，收到 `resume` 才能响应采样 |
| 下行 | `control` | `{"kind":"pause"}` / `{"kind":"resume"}` | 运行中暂停、恢复。锁屏、会话未知及全局暂停期间不发 `sample`，到途读数丢弃 |
| 下行 | `control` | `{"kind":"ping"}` | 握手后持续做心跳，暂停期间也回应 |
| 上行 | `control` | `{"kind":"pong"}` | 响应该代唯一未答复的心跳 |
| 下行 | `control` | `{"kind":"sample"}` | 最多每秒一次，即现有前台采样频率。同一时刻最多一项未答复请求 |
| 上行 | `normal` | `{"kind":"perception","app":"notepad.exe"}` | 响应一项采样请求。仅用现有 `app`，去掉目录，最多 128 UTF-8 字节，使用有效的 Windows 可执行文件名 |
| 上行 | `normal` | `{"kind":"unavailable"}` | 响应一项采样请求，表示当前取不到读数 |
| 上行 | `urgent` | `{"kind":"reflex_unavailable"}` | 响应一项采样请求，清单须开启 `report_unavailable`。只读健康事件，无动作载荷 |
| 上行 | `normal` | `{"kind":"error","code":"unsupported_platform"}` | 握手后报告当前平台不支持，宿主停止该代并停用 |
| 上行 | `normal` | `{"kind":"error","code":"collector_error"}` | 握手后报告读取故障，进入有上限的退避重启 |
| 下行 | `control` | `{"kind":"shutdown"}` | 立即退出，关闭前会尽力先发 `set_enabled:false` |

每方向序号独立，从 1 开始，后续严格递增。允许跳号。每次重启产生新代次，旧进程和队列随之废弃。Unix 毫秒仅供诊断，显示时间使用北京时间。活动记录采用宿主的时间和政策，不采用插件的墙钟。缺失、过期或撤销的样本不会被当成用户没有活动。读数进入原有采样和活动记录通路。

握手、心跳或采样等待超过 4 秒会终止该代。有效应用样本在宿主发出采样后 2 秒内才可使用。错误 ID、代次、优先级、非递增序号、无对应请求的读数、越界、未知字段、畸形或半截行均拒绝，该代进程终止。退出、管道断开与队列满也会终止该代。失败按 1、2、4 秒退避，第四次失败停用并保存原因，手动重新开启才开始新一轮。明确的版本不兼容、缺 Python 或不支持的平台直接停用。

关闭、卸载、升级及 resident 正常退出时，宿主最多给子进程 120 毫秒退出，然后终止整棵树。Windows 通过进程创建属性将进程直接放入设有关闭即终止的 Job Object。resident 被强制终止时，最后一个 Job 句柄关闭也会终止 Job 中的进程。Linux 开发宿主用进程组和管道看门进程在 resident 退出时清理整组。插件不得主动脱离宿主管理的进程组，也不得委托宿主监控范围之外的服务代替执行。
