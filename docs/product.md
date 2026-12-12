# Product definition

## One sentence

CyberSpine is a local-first AI nervous system for a Windows PC: a small local
model continuously perceives and thinks over user-authorized machine facts, a
stronger top-level brain provides high-level judgment through an account login
or API, and specialist agents such as Codex and Antigravity act as bounded
hands and feet.

## Why it exists

Modern agents can reason and call tools, but they are usually blind to the
machine they are helping with. Giving them raw desktop telemetry would be noisy,
privacy-invasive, and hard to audit. CyberSpine is the missing spinal layer:

- peripheral sensing for foreground app, session state, system load, and later
  workspace/media/clipboard metadata;
- sensory gating that deduplicates, aggregates, suppresses, cools down, and
  explains why something was or was not surfaced;
- context projection that separates facts from hypotheses;
- a continuously running local mind that notices change, maintains situation
  awareness, and decides what deserves escalation;
- a pluggable top-level brain for planning, conversation, and judgment;
- specialist external agents as limbs for coding, research, browsing, and
  other bounded work;
- a permission boundary for local actions;
- an audit ledger for context reads, proposals, approvals, rejections, and
  execution results.

## First user experience

The app should feel quiet and native. It lives in the tray, opens to a compact
status view, and answers four questions without drama:

1. What is CyberSpine sensing right now?
2. What context was recently shared, with whom, and why?
3. What action is waiting for my decision?
4. What happened historically, and how do I export or delete it?

It should not behave like a cockpit of gauges or a notification machine. The
local mind is mostly quiet: it thinks continuously so the user and the
top-level brain do not have to.

## First vertical slice

```text
foreground app + idle/lock/power + system load
  -> SQLite state/event/audit ledger
  -> deterministic gating and context snapshot
  -> local model situation awareness and escalation judgment
  -> top-level brain planning when needed
  -> Codex / Antigravity / other specialist limb task
  -> native confirmation for consequential local action
  -> bounded execution
  -> audit write-back
```

ACP client support follows in the same first phase so CyberSpine can drive one
external agent with permission, cancellation, streaming updates, and audit.

## Non-goals for phase one

- replacing mature coding agents instead of orchestrating them as limbs;
- autonomous desktop control or GUI click automation;
- plugin marketplace or third-party plugin runtime;
- training or hosting large foundation models locally;
- avatar or voice companion as the primary product surface;
- screen recording, OCR, audio monitoring, notification-body reading, or
  keystroke-content recording;
- privileged Windows service, deep hardware telemetry, or ETW firehose;
- cloud account, multi-device sync, or hosted memory;
- Electron or a self-maintained WinUI 3 Rust projection.
