# 已装 Codex 兼容性检查

2026-12-16（北京时间），在 `dev` 基线 `1ba33f0` 上测试 Linux 服务器预装的
`/root/.local/bin/codex`（`codex-cli 0.177.3`）。生产发现以
`IncompatibleHarness` 结束。版本低于 `0.178.0`，因此生产流程在启动
app-server 前淘汰了该候选。同一程序的独立探针完成了
`initialize → initialized → thread/start`，确认还缺少隔离回显。
没有发送 `turn/start`，没有模型回复、记录工具调用或额度消耗。
Linux 结果只覆盖这台服务器和这个构建，Windows 桌面安装待验。412 的「已安装 Codex」与「集成 Codex」是独立选项。集成版由[本地打包脚本](../tools/Package-CyberSpine.ps1)固定为 Codex `0.180.0-alpha.2`，这是集成工具的版本。Windows 产品版本仍是 `0.0.1.0`。

## 手动执行

在仓库根目录运行。第一条命令直接探测指定可信原生程序的回显，使用新建空白
Codex 主目录，只打印检查字段，结束时删除临时文件。它也检查低于版本门槛的
程序，退出码 `1` 表示存在不匹配或握手失败，`2` 表示无法启动探针。
探针的协议等待上限为 25 秒，生产握手保持 6 秒。默认测试套件不运行探针和真实会话。

```sh
export TZ=Asia/Shanghai TMPDIR=/opt/codex-work/tmp
export CARGO_TARGET_DIR=/opt/codex-work/target-business2
python3 tools/probe-codex-app-server.py --codex /root/.local/bin/codex --scratch-root "$TMPDIR"

export CODEX_HOME=/root/.codex-business2
export PATH=/root/.local/bin:/root/.cargo/bin:/usr/bin:/bin
unset CYBERSPINE_HARNESS_DIR
cargo test --offline -p cyberspine-topbrain --test real_codex_app_server -- --ignored --nocapture
```

第二条检查走生产 `CodexSession::discover`，按平台默认规则发现桌面程序或 PATH
程序并严格校验握手。用可写且没有 Git 仓库或 Codex 项目配置祖先目录的系统临时
路径，保留当前账号既有登录。Windows 下用当前登录用户打开 PowerShell，移除
`CYBERSPINE_HARNESS_DIR`，按需要指定本机 `CODEX_HOME`，使用上述 Cargo
命令。手动给该命令设置 `CYBERSPINE_CODEX_SMOKE_TURN=1`，只有生产握手通过且
来源为 `Installed` 才会发送一句固定问题。测试用默认模型，维持只读、工具无
网络权限和 `on-request`，由生产客户端拒绝未经批准的请求。测试回调只提供一条
固定的「纸飞机」夹具。成功需要真实模型调用查询今日活动的工具、完成当前轮，并在
回复中包含夹具代号。这里走生产对话适配器，常驻的记录授权、真实记录查询和 WinUI
显示由真机验收覆盖。

## Linux 回显

| 字段 | 生产期望 | 0.177.3 实测 |
| --- | --- | --- |
| CLI 版本 | 至少 `0.178.0` | `0.177.3`，不符 |
| `initialize.userAgent` 的版本段 | 等于 CLI 版本 | `0.177.3`，符合 |
| `initialize.codexHome` | 启动时指定的绝对路径 | 探针临时 Codex 主目录，符合 |
| `initialize.platformOs` | `linux` | `linux`，符合 |
| `isolatedDynamicTools` | `true` | 字段缺失，不符 |
| `approvalsReviewer` | `"user"` | `"user"`，符合 |
| `approvalPolicy` | `"on-request"` | `"on-request"`，符合 |
| `sandbox.type` | `"readOnly"` | `"readOnly"`，符合 |
| `sandbox.networkAccess` | `false` | `false`，符合 |
| `modelProvider` | `"openai"` | `"openai"`，符合 |
| `thread.ephemeral` | `true` | `true`，符合 |
| `thread.cliVersion` | 等于 CLI 版本 | `0.177.3`，符合 |
| `cwd` | 指定的绝对工作目录 | 探针临时工作目录，符合 |
| `thread.environments` | `[]` | `[]`，符合 |
| `instructionSources` | `[]` | `[]`，符合 |
| `thread.id` | 非空字符串 | 非空字符串，符合 |

## Windows 验收

用晋宇实际安装的 Codex 或 ChatGPT 桌面版及现有登录运行检查，记录真实版本和
来源。如果要单独查回显差异，将探针指向桌面包内的实际 `codex.exe`。通过后，
在解锁且记录已开启的电脑上启动常驻，选「按需要查记录」，确认对话页显示已装
来源和版本，再问一句「今天下午我主要用了哪些应用？」并对照时间线。若被淘汰，
记下失败阶段，看界面的更新或切换引导是否与失败原因一致。
