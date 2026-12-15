#![cfg_attr(all(windows, feature = "desktop-entry"), windows_subsystem = "windows")]

mod ask;
mod autostart;
mod coarse_sensing;
mod composition;
#[cfg(any(unix, windows))]
mod desktop_resident;
mod launcher;
mod loop_once;
mod mcp_stdio;
#[cfg(unix)]
mod resident_ipc;
mod synthetic;
mod synthetic_stdio;

use cyberspine_context::{GateConfig, SensoryGate};
use cyberspine_core::{Availability, Fact, PrivacyLevel};
use serde_json::json;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

fn main() -> ExitCode {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    match args.first().map(String::as_str) {
        #[cfg(windows)]
        None if cfg!(feature = "desktop-entry") => launcher::open_desktop(),
        None | Some("--help" | "-h") => {
            print_help();
            ExitCode::SUCCESS
        }
        Some("--version" | "-V") => {
            println!("cyberspine {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some("--status") => print_status(&args[1..]),
        Some("--autostart") => autostart::run(&args[1..]),
        #[cfg(windows)]
        Some("--focus-wrap-up") => desktop_resident::focus_wrap_up(&args[1..]),
        #[cfg(windows)]
        Some("--foreground-judgements") => desktop_resident::foreground_judgements(&args[1..]),
        #[cfg(windows)]
        Some("--resume-workspace") => desktop_resident::resume::run(&args[1..]),
        Some("--launch") => launcher::run(&args[1..]),
        #[cfg(windows)]
        Some("--tray-resident") => launcher::run_managed(&args[1..]),
        Some("--loop-once") => loop_once::run(&args[1..]),
        #[cfg(any(unix, windows))]
        Some("--activity-goal") => desktop_resident::activity_goal::run(&args[1..]),
        Some("--diagnose") => {
            println!(
                "{}",
                serde_json::to_string_pretty(&diagnose()).expect("diagnose JSON")
            );
            ExitCode::SUCCESS
        }
        Some("--composition-demo") => match composition::run() {
            Ok(status) => {
                println!("{status}");
                ExitCode::SUCCESS
            }
            Err(_) => {
                eprintln!("Offline composition check failed");
                ExitCode::FAILURE
            }
        },
        Some("--ask-demo") => match ask_demo() {
            Ok(status) => {
                println!("{status}");
                ExitCode::SUCCESS
            }
            Err(_) => {
                eprintln!("Offline ask check failed");
                ExitCode::FAILURE
            }
        },
        Some("--context-demo") => {
            println!(
                "{}",
                serde_json::to_string_pretty(&context_demo()).expect("context demo JSON")
            );
            ExitCode::SUCCESS
        }
        Some("--mcp-stdio") => {
            let result = match &args[1..] {
                #[cfg(unix)]
                [flag, dir] if matches!(flag.as_str(), "--ipc" | "--ipc-legacy") => {
                    let open = if flag == "--ipc-legacy" {
                        cyberspine_ipc::Client::open_legacy
                    } else {
                        cyberspine_ipc::Client::open
                    };
                    let Ok(client) = open(dir.as_ref()) else {
                        eprintln!("Cannot open private IPC directory or token");
                        return ExitCode::FAILURE;
                    };
                    cyberspine_mcp::serve_stdio(client)
                }
                [flag] if flag == "--synthetic" => synthetic_stdio::serve(),
                [] => cyberspine_mcp::serve_stdio(cyberspine_mcp::Disconnected),
                [store, path, sensors, file, approvals, ledger]
                    if store == "--store"
                        && sensors == "--sensors"
                        && approvals == "--approvals" =>
                {
                    let Some((host, provider)) = std::fs::read(file).ok().and_then(|allowlist| {
                        mcp_stdio::open(path.as_ref(), &allowlist, ledger.as_ref()).ok()
                    }) else {
                        eprintln!("Cannot open agent ledger or sensor allowlist");
                        return ExitCode::FAILURE;
                    };
                    let result = cyberspine_mcp::serve_stdio(provider);
                    drop(host);
                    result
                }
                [store, path, sensors, file] if store == "--store" && sensors == "--sensors" => {
                    let Some(agent) = std::fs::read(file).ok().and_then(|allowlist| {
                        cyberspine_agent::Agent::open_for_reads(path.as_ref(), &allowlist).ok()
                    }) else {
                        eprintln!("Cannot open agent ledger or sensor allowlist");
                        return ExitCode::FAILURE;
                    };
                    // The provider holds a weak reference. Keep the owner until EOF.
                    cyberspine_mcp::serve_stdio(agent.provider())
                }
                _ => {
                    eprintln!(
                        "Usage: cyberspine --mcp-stdio [--synthetic | --store DB --sensors JSON [--approvals DB] | --ipc DIR (Unix)]"
                    );
                    return ExitCode::from(2);
                }
            };
            match result {
                Ok(()) => ExitCode::SUCCESS,
                Err(_) => {
                    eprintln!("MCP stdio transport failed");
                    ExitCode::FAILURE
                }
            }
        }
        #[cfg(any(unix, windows))]
        Some("--agent") if args.get(1).is_some_and(|arg| arg == "--serve") => {
            desktop_resident::serve(&args[2..])
        }
        #[cfg(windows)]
        Some("--agent") if args.get(1).is_some_and(|arg| arg == "--makeup-calendar") => {
            desktop_resident::activity_goal::makeup::run(&args[2..])
        }
        #[cfg(unix)]
        Some("--agent") if args.len() > 1 => resident(&args[1..]),
        #[cfg(not(unix))]
        Some("--agent") if args.len() > 1 => {
            eprintln!("Resident IPC is unavailable on this platform");
            ExitCode::FAILURE
        }
        Some("--agent") => match cyberspine_agent::smoke() {
            Ok(count) => {
                println!(
                    "{}",
                    json!({"mode":"in_memory_smoke", "resident":false, "verified_audit_entries":count})
                );
                ExitCode::SUCCESS
            }
            Err(_) => {
                eprintln!("Agent smoke check failed");
                ExitCode::FAILURE
            }
        },
        Some(role @ "--ui") => {
            eprintln!(
                "cyberspine {role} is not implemented yet in the M0 foundation build; see docs/roadmap.md"
            );
            ExitCode::from(2)
        }
        Some(other) => {
            eprintln!("unknown argument: {other}\n");
            print_help();
            ExitCode::from(2)
        }
    }
}

#[cfg(unix)]
fn resident(args: &[String]) -> ExitCode {
    let usage = "Usage: cyberspine --agent --ipc DIR --store DB --sensors JSON";
    let [ipc, dir, store, path, sensors, file] = args else {
        eprintln!("{usage}");
        return ExitCode::from(2);
    };
    if !matches!(ipc.as_str(), "--ipc" | "--ipc-legacy")
        || store != "--store"
        || sensors != "--sensors"
    {
        eprintln!("{usage}");
        return ExitCode::from(2);
    }
    let bind = if ipc == "--ipc-legacy" {
        cyberspine_ipc::Server::bind_legacy
    } else {
        cyberspine_ipc::Server::bind
    };
    let server = match bind(dir.as_ref()) {
        Ok(server) => server,
        Err(err) => {
            if err.kind() == std::io::ErrorKind::AddrInUse {
                eprintln!("Local agent already running");
            } else {
                eprintln!("Cannot bind private IPC endpoint");
            }
            return ExitCode::FAILURE;
        }
    };
    let Some(agent) = std::fs::read(file).ok().and_then(|allowlist| {
        cyberspine_agent::Agent::open_for_reads(path.as_ref(), &allowlist).ok()
    }) else {
        eprintln!("Cannot open agent ledger or sensor allowlist");
        return ExitCode::FAILURE;
    };
    let server = if ipc == "--ipc-legacy" {
        server
    } else {
        match resident_ipc::with_fake_ask(server) {
            Ok(server) => server,
            Err(_) => {
                eprintln!("Cannot initialize resident Ask");
                return ExitCode::FAILURE;
            }
        }
    };
    if server.serve(&agent.provider()).is_err() {
        eprintln!("Agent IPC listener failed");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn ask_demo() -> Result<serde_json::Value, cyberspine_agent::Error> {
    let mut host = crate::synthetic::start()?;
    host.poll(crate::synthetic::CLOCK)?;
    host.set_sensitive(vec![crate::synthetic::CANARY.to_owned()])?;
    // Exercise the UI IPC handler with the synthetic demo resident.
    let host = std::sync::Arc::new(std::sync::Mutex::new(host));
    let handler = ask::ResidentAskHandler::new(
        ask::AskService::new(ask::FakeAskProvider, vec![]),
        std::sync::Arc::clone(&host),
        std::sync::Arc::new(|| crate::synthetic::CLOCK),
        // Synthetic demo: no OS session adapter yet; a real adapter must
        // bump the epoch on every lock/unlock transition.
        std::sync::Arc::new(|| cyberspine_agent::resident::SessionContext::unlocked(0)),
    );
    let reply = cyberspine_ipc::AskHandler::ask(
        &handler,
        cyberspine_ipc::AskRequest {
            query: "how is the synthetic power level".into(),
            include_context: true,
            deadline_ms: 5_000,
            request_id: 1,
        },
    );
    let verified = host
        .lock()
        .map_err(|_| cyberspine_agent::Error::Rejected)?
        .verify_audit()?;
    match reply {
        cyberspine_ipc::AskReply::Answered {
            text,
            context_used,
            fields_dropped,
        } => Ok(json!({
            "mode": "ask_synthetic",
            "answer": text,
            "context_used": context_used,
            "fields_dropped": fields_dropped,
            "verified_audit_entries": verified,
        })),
        _ => Err(cyberspine_agent::Error::Rejected),
    }
}

fn print_help() {
    println!(
        "CyberSpine — local fact and permission layer for AI agents\n\n\
         Usage:\n  \
         cyberspine --status         Print a one-line local status summary\n  \
         cyberspine --status --ipc DIR   Check the resident connection (Unix)\n  \
         cyberspine --loop-once [--sense-power] [--sense-wifi] [--sense-idle]   Run one local pass with optional power, Wi-Fi, and coarse idle sensing\n  \
         cyberspine --activity-goal DB HH:MM HH:MM MIN APP.exe [APP.exe ...]   核对今天一段时间内指定应用的前台用时（北京时间）\n  \
         cyberspine --agent --makeup-calendar 开始 结束 目标分钟 补时开始 应用名...   核对今天的目标后，确认保存补时日历文件（Windows 命令行版本，北京时间）\n  \
         cyberspine --diagnose       Print redacted foundation diagnostics as JSON\n  \
         cyberspine --composition-demo   Check synthetic resident and audited context reads offline\n  \
         cyberspine --ask-demo          Check gated ask loop with synthetic context offline\n  \
         cyberspine --context-demo   Print a synthetic gated context snapshot\n  \
         cyberspine --agent          Check in-memory agent reads and audit, then exit\n  \
         cyberspine --launch [RESIDENT OPTIONS]   Launch the Windows resident with local approvals, daily counts, foreground and idle sensing\n  \
             --no-sense-foreground / --no-sense-idle disable the corresponding sensor\n  \
             --sense-screen opts in to local foreground UI Automation summaries\n  \
             --resume-workspace-for APP.exe LABEL ABS_DIR   为一个应用登记工作目录，可重复使用，为多个应用登记不同目录\n  \
             --workspace LABEL ABS_DIR --resume-workspace-after-lock APP.exe   为应用登记一个工作区，解锁后可手动请求打开\n  \
             --suggest-workspace-on-unlock   主动开启解锁后建议，需先登记工作目录，打开前仍需确认\n  \
             --suggest-workspace-on-return APP.exe   主动开启切回应用后建议，可使用该应用的登记或单独的 --workspace 登记\n  \
         cyberspine --resume-workspace   核对锁屏前的活动，符合条件时提出打开建议（Windows）\n  \
         cyberspine --focus-wrap-up   读取今天已结束的长段前台活动和结束依据（Windows）\n  \
         cyberspine --launch --record-foreground-judgement   试记前台变化是否值得再看一眼（Windows）\n  \
         cyberspine --foreground-judgements   查看今天的判断试记（Windows）\n  \
         cyberspine --autostart enable|disable|status   Manage current-user Windows sign-in startup\n  \
         cyberspine --agent --serve --ipc DIR [--approvals DB] [--daily-counts-dir PRIVATE_DIR] [--workspace LABEL ABS_DIR]   Run the resident with a Unix socket\n  \
         cyberspine --agent --serve --ipc-user-sid SID [--approvals DB] [--daily-counts-dir PRIVATE_DIR] [--sense-foreground|--no-sense-foreground] [--sense-idle|--no-sense-idle] [--sense-wifi] [--sense-power] [--sense-screen|--no-sense-screen] [--workspace LABEL ABS_DIR]   Run the Windows resident with launcher-provisioned named pipes\n  \
         --approve-deepseek-brief AVAILABILITY (Windows)   Approve one DeepSeek assessment on an eligible resident wake within five minutes of launch. The brief has unknown changes and the specified Wi-Fi/power availability.\n  \
         --approve-deepseek-judgement AVAILABILITY (Windows)   Approve one active foreground judgement within five minutes, with up to two DeepSeek requests using a coarse foreground change count, a recovery count if applicable, and the specified Wi-Fi/power availability.\n  \
         --approve-deepseek-judgement-for APP.exe AVAILABILITY (Windows)   配合一个 --workspace 使用，五分钟内只为指定应用的前台变化进行一次判断，打开目录前仍需确认。\n  \
         cyberspine --agent --ipc DIR --store DB --sensors JSON   Serve local reads and fake UI Ask (Unix)\n  \
         cyberspine --mcp-stdio --ipc DIR   Connect to local agent (Unix)\n  \
         --ipc-legacy DIR replaces --ipc DIR for single-token MCP development only\n  \
         cyberspine --ui             Native GPUI interface (planned, M3)\n  \
         cyberspine --mcp-stdio      Read-only MCP (disconnected by default)\n  \
         cyberspine --mcp-stdio --synthetic   Serve an isolated synthetic resident with history\n  \
         cyberspine --mcp-stdio --store DB --sensors JSON [--approvals DB]   Serve audited agent reads\n  \
             --approvals DB attaches an existing dedicated workspace approval ledger\n  \
         cyberspine --version        Print version"
    );
}

fn print_status(args: &[String]) -> ExitCode {
    let connection = match args {
        [] => "not connected (no resident endpoint selected)",
        #[cfg(unix)]
        [flag, dir] if flag == "--ipc" => {
            if cyberspine_ipc::Client::open_ui(dir.as_ref()).is_ok_and(|client| client.probe()) {
                "connected"
            } else {
                "not connected (resident probe failed)"
            }
        }
        _ => {
            let ipc = if cfg!(unix) { " [--ipc DIR]" } else { "" };
            eprintln!("Usage: cyberspine --status{ipc}");
            return ExitCode::from(2);
        }
    };
    println!(
        "CyberSpine {} ({}) | Resident {connection} | Wake decision reason unavailable. | Pending escalations unknown",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
    );
    ExitCode::SUCCESS
}

fn diagnose() -> serde_json::Value {
    json!({
        "name": "CyberSpine",
        "version": env!("CARGO_PKG_VERSION"),
        "phase": "M0 foundation",
        "platform": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "roles": {
            "agent": "in_memory_smoke",
            "ui": "planned",
            "mcp_stdio": "in_process_with_store_and_sensor_allowlist",
            "diagnose": "available"
        },
        "privacy_defaults": {
            "window_titles": "never_collect",
            "typed_content": "never_collect",
            "clipboard_contents": "never_collect",
            "mouse_coordinates": "never_collect",
            "screen_pixels": "never_collect",
            "notification_bodies": "never_collect"
        }
    })
}

fn context_demo() -> serde_json::Value {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or_default();
    let facts = vec![
        Fact {
            id: "demo-fact-foreground".into(),
            source: "demo.synthetic".into(),
            kind: "foreground_app".into(),
            observed_at_ms: now_ms,
            valid_until_ms: Some(now_ms + 60_000),
            privacy: PrivacyLevel::Internal,
            availability: Availability::Observed,
            dedupe_key: Some("Code.exe".into()),
            payload: json!({"app": "Code.exe", "synthetic": true}),
        },
        Fact {
            id: "demo-fact-restricted".into(),
            source: "demo.synthetic".into(),
            kind: "restricted_example".into(),
            observed_at_ms: now_ms,
            valid_until_ms: Some(now_ms + 60_000),
            privacy: PrivacyLevel::Restricted,
            availability: Availability::Observed,
            dedupe_key: None,
            payload: json!({"synthetic": true}),
        },
    ];
    let mut gate = SensoryGate::new(GateConfig::default());
    let outcome = gate.project(facts, vec![], now_ms);
    json!({
        "synthetic": true,
        "snapshot": outcome.snapshot,
        "gate_stats": outcome.stats
    })
}
