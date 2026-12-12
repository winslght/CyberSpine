# Product definition

## One sentence

CyberSpine is the local fact and permission layer on a Windows PC: it observes
only user-authorized machine facts, gates them into small traceable context for
top-level AI agents, and requires explicit confirmation before bounded local
actions.

## Why it exists

Modern agents can reason and call tools, but they are usually blind to the
machine they are helping with. Giving them raw desktop telemetry would be noisy,
privacy-invasive, and hard to audit. CyberSpine is the missing spinal layer:

- peripheral sensing for foreground app, session state, system load, and later
  workspace/media/clipboard metadata;
- sensory gating that deduplicates, aggregates, suppresses, cools down, and
  explains why something was or was not surfaced;
- context projection that separates facts from hypotheses;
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

It should not behave like a cockpit of gauges, a chat companion competing with
the top-level agent, or a notification machine.

## First vertical slice

```text
foreground app + idle/lock/power + system load
  -> SQLite state/event/audit ledger
  -> deterministic gating and context snapshot
  -> MCP read-only context
  -> proposal to open an approved workspace
  -> native confirmation
  -> bounded execution
  -> audit write-back
```

ACP client support follows in the same first phase so CyberSpine can drive one
external agent with permission, cancellation, streaming updates, and audit.

## Non-goals for phase one

- general agent harness or coding-agent replacement;
- autonomous desktop control or GUI click automation;
- plugin marketplace or third-party plugin runtime;
- local model management, model downloads, or hot swapping;
- vector database, long-term persona memory, avatar, or voice companion;
- screen recording, OCR, audio monitoring, notification-body reading, or
  keystroke-content recording;
- privileged Windows service, deep hardware telemetry, or ETW firehose;
- cloud account, multi-device sync, or hosted memory;
- Electron or a self-maintained WinUI 3 Rust projection.
