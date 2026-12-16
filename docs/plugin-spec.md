# CyberSpine 本地插件规范 v1

resident 是插件的唯一宿主。安装记录、开关、有效采集许可和审批分别由宿主与现有策略管理。前台应用与窗口摘要由 315 已有的独立适配器负责，采样和历史沿用原通路。宿主接收能力注册、装卸目录包并执行生命周期管理。首版包是声明式的，目录内容没有脚本、动态库、命令行、网络下载或额外采集权限。新增适配器通过 resident 注册，单独换包可更新清单和该适配器已实现的只读反射规则。

## 本地目录包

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
- `protocol` 精确等于 1。发布版本是 `0.0.1.x`，末段为无前导零的十进制 `u32`，按数字比较。安装使用本地目录或该适配器的随包清单。升级要求同一 ID、同一协议且末段严格增大。宿主把已安装清单持久化，移动或改写来源目录不会改变已安装实例。
- 安装、升级完成后处于关闭状态，由晋宇确认开启。升级废弃该插件上一代信号、开关和会话缓存，新版使用新的代次。卸载清除已安装副本和在途信号，保留历史账本、拒绝记录、目录来源和可重装条目。其他插件不受影响。
- `plugins.db` 保存已安装清单和开关，卸载保存空安装记录。首次建库迁移 315 的 `perception-plugins/<id>` 及旧启动默认，此后宿主数据库是状态来源。损坏或无法打开时采集停用，管理报告读不到状态。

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

## 反射授权

- 已授权采集内的只读异常判断、去重、立即报告和清理本插件的无效实时读数可先行。只读反射不能提升权限、恢复已关闭的采集、读取任意目标或把内容交给外部服务。
- 打开文件、目录、应用、链接及任何改写、发送或外部调用，必须进入 resident 的提案和确认链。插件不得调用打开器或执行器。当前信号协议拒绝这类动作载荷。将来若有动作意图，必须由宿主针对已注册目标构造精确提案，审批来源用 `plugin_reflex`，经既有策略、用户确认、时限、目标身份复核及一次性执行授权。模型判断也由相同批准链约束。
- 拒绝写入既有审批账本，按动作和目标范围冷却，重启仍记住。切换插件版本、重新安装或改变建议来源均不能绕过拒绝。需要动作的方案在启用前还须把来源代次绑定到待审提案，关闭、卸载或升级时撤回待审项，执行前再次校验。314 没有生产插件发起动作意图。

## 给 316 的桥接口

`cyberspine_plugin_list_v1(output, capacity)` 浏览。

`cyberspine_plugin_change_v1(input, length, output, capacity)` 接收 UTF-8 JSON，例 `{"id":"foreground-perception","operation":"disable"}`。操作枚举为 `install`、`uninstall`、`enable`、`disable`、`upgrade`。请求最多 512 字节，输出缓冲区至少 16 KiB。正数为 UTF-8 字节数，无终止 NUL，负数为桥入参或内部错误。输出容量在发送操作前验证。

JSON 回复包含 `version: 1`、`connected`、`plugins`、`enabled`、`error` 和 `notice`。每张卡片含 `id,name,description,icon,version,category,state`，四种状态为 `installed_enabled`、`installed_disabled`、`not_installed`、`upgrade_available`。有新版时 `version` 是当前已安装版本，`enabled` 顶层数组给出实际已启用的 ID，包括有新版的卡片。旧概览继续返回应用到采集入口的状态。读操作不修改状态，安装和升级只能由已认证的 UI 通道发起。桥不写文件或猜测开关。扫描在退出时可返回 `busy`，随后读回收敛的状态。旧 resident 无管理接口时，桥返回 `connected:false`，316 可回读旧概览。
