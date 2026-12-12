# 欢迎参与 CyberSpine 建设 (Contributing to CyberSpine)

> **"The Biomimetic Spinal Cord for Desktop AI Agents."**  
> 感谢你关注 **CyberSpine（赛博脊椎）**！

---

## 📌 项目定位：开放式架构规范与愿景提案 (Open RFC & Blueprint)

本项目目前处于 **架构立项与开源征求意见阶段（RFC, Request for Comments）**。

我们坚信：下一代桌面 AI 的终局形态，绝不是频繁打扰人类的“大眼夹（Clippy）”，也不是消耗巨大能耗的“24小时无脑录屏”，而是**仿生学的类脑分层协同**——用底层硬件中断作为神经末梢，用本地 3B 端侧小模型作为小脑与丘脑（负责 99.9% 的噪音过滤与隐私脱敏），仅在识别到高价值任务时主动唤醒前额叶高级决策 Agent。

如果你赞同这一人机协同哲学，欢迎以任何形式参与共建！

---

## 🛠️ 如何参与贡献？

无论你是擅长底层驱动的系统大牛、玩转大模型量化的 AI 极客，还是关注用户体验的人机交互专家，我们都热切期待你的加入：

### 1. 认领核心研发模块 (Claim a Module)
你可以通过提交 Issue 或 Pull Request 认领以下方向的原型开发：

* 🧩 **模块 A：神经末梢监听 (Layer 1: OS Sentinel Daemon)**
  * Windows WMI 硬件插拔事件捕获器 (`Win32_DeviceChangeEvent`)
  * 基于 `watchdog` / `FileSystemWatcher` 的轻量下载与工作区变动监听器
  * Win32 剪贴板广播监听与防抖提取器 (`AddClipboardFormatListener`)
* 🧩 **模块 B：感知皮层门控 (Layer 2: Edge SLM Intent Filter)**
  * 本地 Ollama / llama.cpp REST 客户端封装
  * Qwen2.5-3B / Llama-3.2-3B 的结构化 JSON 意图 Prompt 调优
  * 防疲劳冷却状态机（Cooldown State Machine）与置信度过滤算法
* 🧩 **模块 C：跨 Agent 通信总线 (Layer 3: Master Agent Bridge)**
  * 标准 **MCP (Model Context Protocol)** Server 实现
  * 跨 Agent Webhook 推送中继器
* 🧩 **模块 D：桌面轻量交互端 (Layer 4: Desktop HUD / Avatar)**
  * 基于 Live2D / Tauri / PyQt 的虚拟伴侣与非阻断式建议气泡

---

### 2. 参与架构探讨与 RFC 评审 (Discussions & Ideas)
* 在 **GitHub Issues / Discussions** 中分享你对“主动式 AI 防打扰算法”、“类脑分层”或“本地隐私保护”的见解。
* 为白皮书与架构设计提出修正与补充。

---

## 📝 贡献工作流 (Workflow)

1. **Fork** 本仓库到你的个人 GitHub 账号。
2. 创建新的特性分支：`git checkout -b feature/your-feature-name`
3. 提交你的设计文档或代码：`git commit -m 'feat: add windows wmi event listener PoC'`
4. 推送分支并提交 **Pull Request**。

---

## 📜 行为准则与开源许可

* 本项目遵循 **[MIT License](LICENSE)** 开源协议。
* 请保持友善、开放、互助的开源社区交流氛围。
