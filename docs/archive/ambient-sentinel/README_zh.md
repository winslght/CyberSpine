# CyberSpine (赛博脊椎) 🧬

<p align="center">
  <strong>本地常驻微型哨兵 Agent 与 MCP 感觉门控中间件</strong>
</p>

<p align="center">
  <a href="README.md">English</a> •
  <a href="README_zh.md">简体中文</a>
</p>

<p align="center">
  <em>“用一个 24 小时常驻本地的微型哨兵 Agent，统筹末梢神经插件，并通过 MCP 为战略主脑 Agent 注入主动感知。”</em>
</p>

---

## 🌟 核心本质：双 Agent 协同系统 (Dual-Agent Architecture)

我们绝对不需要从零造一个庞大的大模型。

前沿 AI 大模型（如 Antigravity, Claude, Codex, GPT-4）已经在**“战略主脑（前额叶大脑）”**上做到了极致，并且自带了极其强大的**“双手（工具调用、终端执行、代码修改）”**。

**CyberSpine 的本质是一个专职的“本地微型哨兵 Agent（Mini Sentinel Agent）”**：
1. **微型哨兵 Agent (CyberSpine)**：运行在本地 3B 端侧小模型（~2GB 显存，0% 空闲占用），统筹感官插件，过滤 99.9% 无关系统噪音，确保 100% 隐私脱敏；
2. **向上标准桥接 (Native MCP)**：通过行业标准的 **Model Context Protocol (MCP)** 向战略主脑 Agent 实时推送高价值神经冲动；
3. **向下开放插件生态 (Plugin SDK)**：提供开放的 **末梢神经插件开发套件**，让全球开发者自由开发与选配 AI 的**“眼睛（视觉）、耳朵（听觉）、触觉（IO硬件）与内脏（系统文件）”**！

---

## 🏗️ 双 Agent 协同架构全景

```
┌─────────────────────────────────────────────────────────────┐
│       【 战略决策总指挥部：Master Cognitive Agent 】        │
│           (Antigravity / Claude / OpenAI / Cursor)          │
│          - 自带“双手”：CLI执行、代码修改、工具调用           │
└──────────────────────────────▲──────────────────────────────┘
                               │ 🔌 向上标准接口：MCP Protocol
                               │    (上下文感知流 & 反应式唤醒)
┌─────────────────────────────────────────────────────────────┐
│    【 🧬 CyberSpine：24小时本地常驻微型哨兵 Agent 】         │
│  - 哨兵微脑：本地 3B SLM (Qwen2.5-3B / Llama-3.2, ~2GB)      │
│  - 专属微工具：tool_ignore_noise / tool_dispatch_impulse    │
│  - 仿生感觉门控与防疲劳状态机 (Sensory Gating)              │
│  - 可插拔末梢神经总线与生命周期管理 (Plugin Bus)             │
└──────────────────────────────▲──────────────────────────────┘
                               │ 🧩 向下开放标准：Peripheral Nerve SDK
                               │    (传感器与系统钩子标准接口)
┌─────────────────────────────────────────────────────────────┐
│           【 下层：可插拔式末梢神经插件生态 (Sensory Plugins) 】│
│                                                             │
│  👀 [视觉插件生态] 屏幕差分快照 / 窗口焦点跟踪 / 游戏画面捕获  │
│  👂 [听觉插件生态] 麦克风VAD唤醒 / 系统音频监听 / 会议语音识别 │
│  ✋ [触觉插件生态] USB/WMI即插即用 / 蓝牙设备 / 外设总线IO    │
│  🫀 [内脏插件生态] 文件系统变动 / 剪贴板广播 / 系统资源度量    │
└─────────────────────────────────────────────────────────────┘
```

---

## ✨ 核心优势

- 🧩 **100% 极简 Vibe Coding 可行性**：微型哨兵核心仅需约 500 行 Python 代码，轻松将 WMI、本地 Ollama 和 FastMCP 串联起来！
- 🛡️ **端侧绝对隐私（Edge-First Privacy）**：所有的原始音视频流和私密文件均在本地 3B 模型闭环消化，绝不向云端泄漏原始数据。
- ⚡ **0% 空闲占用（Interrupt-Driven）**：纯事件中断驱动，没有事件时 0% CPU 占用，彻底告别“24小时无脑录屏”的高能耗困境。
- 🔌 **原生 MCP 生态兼容**：任何支持 MCP 协议的大脑宿主（Antigravity、Claude Desktop、Cursor 等）均可即插即用接入 CyberSpine 神经系统。

---

## 📁 目录结构

```
CyberSpine/
├── docs/                       # 核心技术文档
│   ├── PROJECT_PROPOSAL.md     # 项目立项白皮书 (v2.1 双Agent协同)
│   ├── ARCHITECTURE.md         # 微型哨兵架构与插件规范 (v2.1)
│   └── ROADMAP.md              # 研发路线图与里程碑
├── src/                        # 核心微型哨兵代码 (研发中)
│   ├── sentinel_agent/         # 哨兵总线与微型工具状态机
│   ├── gating_engine/          # 本地 3B SLM 门控与融合引擎
│   └── mcp_server/             # 向上 MCP 协议服务端
├── plugins/                    # 官方与社区末梢神经插件
│   ├── plugin_tactile_wmi/     # [触觉] Windows WMI 设备即插即用
│   ├── plugin_visceral_fs/     # [内脏] 文件系统与剪贴板监听
│   ├── plugin_vision_diff/     # [视觉] 屏幕差分事件快照
│   └── plugin_audio_vad/       # [听觉] 本地语音活动检测
├── config/                     # 插件与冷却配置
├── CONTRIBUTING.md              # 开源贡献指南 (RFC 插件开发)
├── README_zh.md                # 简体中文说明文档
├── README.md                   # 全球英文说明文档
└── LICENSE                     # MIT 开源许可证
```

---

## 📚 详细文档导航

* 📖 **[项目立项与全景白皮书 (docs/PROJECT_PROPOSAL.md)](docs/PROJECT_PROPOSAL.md)**
* 🏛️ **[微型哨兵架构与插件规范 (docs/ARCHITECTURE.md)](docs/ARCHITECTURE.md)**
* 🗺️ **[工程研发路线图 (docs/ROADMAP.md)](docs/ROADMAP.md)**
* 🤝 **[插件开发与贡献指南 (CONTRIBUTING.md)](CONTRIBUTING.md)**
* 🌐 **[English Version (README.md)](README.md)**

---

## 🤝 欢迎参与开源 RFC 建设！

CyberSpine 目前处于 **开放式架构征求意见阶段（RFC）**。欢迎全球极客认领末梢神经插件开发、优化本地 SLM 门控算法，或对接新的 Agent 宿主！详见 **[CONTRIBUTING.md](CONTRIBUTING.md)**。
