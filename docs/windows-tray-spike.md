# Windows 通知区托盘评估

> 这是托盘选型及早期验证记录。当前托盘打开 WinUI，构建及验收见 [WinUI 客户端](winui3-client.md) 和[开发路线](roadmap.md)。

评估日期 2026-12-13，基线 `develop` `a7f52e3`。

## 选型

当时优先试用 Tauri 团队维护的 `tray-icon` 和 `muda`。`tray-icon` 提供通知区图标、生命周期和菜单挂接，`muda` 提供原生菜单项和点击事件。尖峰锁定 `tray-icon` 0.28.0，由它重导出 `muda`，独立锁文件解析为 0.22.2。两个组件均可按 MIT 或 Apache-2.0 使用，当时的托盘清单声明 MIT。412 候选的独立托盘清单仍声明 MIT，主工作区采用 AGPL-3.0-only 或商业许可。发布记录在 12 月 3 日和 12 月 5 日分别显示上述版本发布，上游还记录了 Windows 菜单出现在任务栏后方的修复。该记录提供了维护迹象。
[tray-icon 0.28.0 清单](https://github.com/tauri-apps/tray-icon/blob/tray-icon-v0.28.0/Cargo.toml) · [tray-icon 发布记录](https://github.com/tauri-apps/tray-icon/releases) · [muda 0.22.2 清单](https://github.com/tauri-apps/muda/blob/muda-v0.22.2/Cargo.toml) · [muda 0.22.2 发布记录](https://github.com/tauri-apps/muda/releases/tag/muda-v0.22.2)

## Windows 行为

宿主需要在运行 Windows 消息循环的线程创建并持有托盘。上游 Windows 实现用隐藏窗口接收 Shell 消息，通过 `Shell_NotifyIconW` 注册和移除图标，并在收到 `TaskbarCreated` 时尝试重新注册。右键释放后会弹出原生菜单，上游处理前台焦点并在菜单关闭后发送 `WM_NULL`。适配器采用右键菜单，等宿主转交 `muda` 菜单事件后按当前菜单 ID 返回请求。菜单刷新会生成新 ID，旧菜单的迟到事件会被忽略。
[tray-icon API 文档](https://docs.rs/tray-icon/0.28.0/tray_icon/) · [tray-icon Windows 实现](https://github.com/tauri-apps/tray-icon/blob/tray-icon-v0.28.0/src/platform_impl/windows/mod.rs) · [muda 菜单事件](https://github.com/tauri-apps/muda/blob/muda-v0.22.2/src/menu_event.rs) · [Microsoft 任务栏文档](https://learn.microsoft.com/en-us/windows/win32/shell/taskbar)

尖峰只提供库。宿主传入粗粒度状态，默认显示「未连接」并禁用「暂停」。收到「运行中」或「已暂停」快照后，第二项分别提供暂停或恢复请求。「打开窗口」和「退出」也只是请求。托盘显示状态以宿主后续快照为准。

## 体积与备选方案

尖峰把 `tray-icon` 限定在 Windows 并关闭默认特性。Windows 依赖使用 `windows-sys`，引入菜单、事件通道和快捷键等支持代码。Windows 依赖树未引入 GTK、WebView 或 Tauri 应用框架。直接用 `windows-rs` 调 `Shell_NotifyIconW` 可以省去托盘和菜单 crate，但项目随之需要维护消息处理、菜单焦点和命令分发、Explorer 重启恢复及资源清理。现阶段优先复用。
[tray-icon 依赖清单](https://github.com/tauri-apps/tray-icon/blob/tray-icon-v0.28.0/Cargo.toml) · [muda 依赖清单](https://github.com/tauri-apps/muda/blob/muda-v0.22.2/Cargo.toml) · [windows-rs](https://github.com/microsoft/windows-rs) · [Shell_NotifyIconW](https://learn.microsoft.com/en-us/windows/win32/api/shellapi/nf-shellapi-shell_notifyiconw) · [Win32 菜单文档](https://learn.microsoft.com/en-us/windows/win32/menurc/using-menus)

本轮只有库和交叉检查，最终 Windows EXE 体积增量未测。发布页的归档大小衡量源码分发包。可用同一宿主、工具链和 Release 配置分别构建基线和启用托盘的版本，比较去符号后的 EXE 字节数。

## 真机验证范围

用真实 Windows 会话核对图标注册、折叠区显示、右键和键盘操作、焦点归还、多屏/DPI 和主题、Explorer 重启、退出后图标清理及空闲资源占用。状态切换还需检查打开菜单期间的刷新和事件投递，以及连接中断时能否恢复为「未连接」。
