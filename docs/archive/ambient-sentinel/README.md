# CyberSpine 🧬

<p align="center">
  <strong>The On-Device Mini-Sentinel Agent & Sensory Gating Middleware for AI Companions</strong>
</p>

<p align="center">
  <a href="README.md">English</a> •
  <a href="README_zh.md">简体中文</a>
</p>

<p align="center">
  <em>"A 24/7 on-device Mini-Sentinel Agent bridging modular sensory plugins to Master Brain Agents via MCP."</em>
</p>

---

## 🌟 The Core Paradigm: Dual-Agent Collaboration

We are NOT building another monolithic LLM from scratch. 

Frontier AI labs have already built state-of-the-art **"Master Brain Agents"** (Antigravity, Claude, Codex, GPT-4), which already possess versatile **"Hands"** (CLI tools, file editors, and execution pipelines).

**CyberSpine** is the dedicated **"24/7 On-Device Mini-Sentinel Agent"**:
1. **The Mini-Sentinel (CyberSpine)**: Runs locally on an edge 3B SLM (~2GB VRAM, 0% idle CPU), gathering sensory plugins, filtering 99.9% of routine OS noise, and ensuring 100% data privacy on-device;
2. **The Upward Bridge (Native MCP)**: Streams high-signal nerve impulses to Master Cognitive Agents via standardized **Model Context Protocol (MCP)**;
3. **The Downward Plugin Ecosystem**: Provides an open **Peripheral Nerve Plugin SDK**, allowing developers worldwide to modularly build and plug in AI **"Eyes (Vision)", "Ears (Audio)", "Touch (Hardware IO)", and "Viscera (System state)"**!

---

## 🏗️ Dual-Agent & Modular Sensory Architecture

```
┌─────────────────────────────────────────────────────────────┐
│       【 Master Cognitive Agent: Strategic Commander 】      │
│           (Antigravity / Claude / OpenAI / Cursor)          │
│          - Self-equipped with "Hands" (Tool Calling & CLI)   │
└──────────────────────────────▲──────────────────────────────┘
                               │ 🔌 Upward: Standard MCP Protocol
                               │    (Context Streaming & Reactive Wakeup)
┌─────────────────────────────────────────────────────────────┐
│    【 🧬 CyberSpine: 24/7 On-Device Mini-Sentinel Agent 】   │
│  - Micro-Brain: Local 3B SLM (Qwen2.5-3B / Llama-3.2, ~2GB) │
│  - Dedicated Tools: tool_ignore_noise / tool_dispatch_impulse│
│  - Sensory Gating & Anti-Fatigue State Machine              │
│  - Hot-Pluggable Sensory Bus & Lifecycle Manager            │
└──────────────────────────────▲──────────────────────────────┘
                               │ 🧩 Downward: Peripheral Nerve SDK
                               │    (Open Sensor Hook API)
┌─────────────────────────────────────────────────────────────┐
│           【 Modular Sensory Nerve Plugins (Community) 】    │
│                                                             │
│  👀 [Vision Plugins] Screen Diff Snapshot / Window Focus    │
│  👂 [Audio Plugins]  Microphone VAD / System Audio Stream   │
│  ✋ [Tactile Plugins] USB/WMI Plug & Play / Bus IO Hooks     │
│  🫀 [Visceral Plugins] FileSystem Watcher / Clipboard Bridge│
└─────────────────────────────────────────────────────────────┘
```

---

## ✨ Core Advantages

- 🧩 **100% Vibe-Codable Minimalist Core**: The central sentinel agent is only ~500 lines of Python connecting WMI, local Ollama, and FastMCP!
- 🛡️ **Edge-First Privacy**: Raw sensory streams (audio, screen, files) are processed 100% on-device by local 3B models and never leak to the cloud.
- ⚡ **0% Idle Overhead**: Completely event-driven, operating with zero CPU usage during idle periods.
- 🔌 **Native MCP Ecosystem Integration**: Any MCP-compatible Agent host (like Antigravity, Claude Desktop, Cursor) can immediately attach CyberSpine as its central nervous system.

---

## 📁 Repository Structure

```
CyberSpine/
├── docs/                       # Core Architecture & RFC Documentation
│   ├── PROJECT_PROPOSAL.md     # Vision Whitepaper & Dual-Agent Philosophy (v2.1)
│   ├── ARCHITECTURE.md         # Mini-Sentinel Specs & Plugin SDK Protocols (v2.1)
│   └── ROADMAP.md              # Engineering Milestones & Gantt Chart
├── src/                        # Core Mini-Sentinel Agent (In Development)
│   ├── sentinel_agent/         # Spinal Bus & Micro-Tool State Machine
│   ├── gating_engine/          # Local 3B SLM Sensory Gating & Fusion
│   └── mcp_server/             # Upward MCP Protocol Server
├── plugins/                    # Official & Community Sensory Plugins
│   ├── plugin_tactile_wmi/     # [Touch] Windows WMI Plug-and-Play
│   ├── plugin_visceral_fs/     # [Viscera] FileSystem & Clipboard Watcher
│   ├── plugin_vision_diff/     # [Vision] Screen Event Diff Snapshot
│   └── plugin_audio_vad/       # [Audio] Local Voice Activity Detection
├── config/                     # Configuration (Plugin & Cooldown Settings)
├── CONTRIBUTING.md              # Open RFC & Plugin Contribution Guide
├── README_zh.md                # 简体中文说明文档
├── README.md                   # Global English Documentation
└── LICENSE                     # MIT License
```

---

## 📚 Documentation Navigation

* 📖 **[Vision Whitepaper (docs/PROJECT_PROPOSAL.md)](docs/PROJECT_PROPOSAL.md)**
* 🏛️ **[Architecture & Protocol Specs (docs/ARCHITECTURE.md)](docs/ARCHITECTURE.md)**
* 🗺️ **[Engineering Roadmap (docs/ROADMAP.md)](docs/ROADMAP.md)**
* 🤝 **[Call for Contributors & Plugin Dev (CONTRIBUTING.md)](CONTRIBUTING.md)**
* 🇨🇳 **[简体中文文档 (README_zh.md)](README_zh.md)**

---

## 🤝 Join the Open RFC!

CyberSpine is an **Open Architecture RFC**. We invite global hackers to build sensory plugins, optimize local SLM gating, or integrate with new Agent hosts! See **[CONTRIBUTING.md](CONTRIBUTING.md)** for details.
