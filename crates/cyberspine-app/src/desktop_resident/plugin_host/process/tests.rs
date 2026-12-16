use super::*;
use crate::desktop_resident::{
    Clock, Host, PollSelection, Session,
    plugin_host::PluginHost,
    plugins::{APP_WINDOW, FOREGROUND, ForegroundInput, ForegroundSource, Selection, WINDOW},
    tests::Scratch,
    today::{Reading as Activity, Timeline},
};
use cyberspine_ipc::plugins::{Command as PluginCommand, Operation};
use cyberspine_sensing::desktop::{PollSource, PollUnavailable};
use std::sync::{Arc, Mutex};

const ID: &str = "foreground-perception";
const FAKE: &str = r#"
import json, os, subprocess, sys, time

mode = sys.argv[1]
if mode == "recover" and not os.path.exists("started"):
    with open("started", "w"):
        pass
    mode = "malformed"
if mode == "exit":
    with open("starts", "a") as out:
        out.write("start\n")
    sys.exit(3)
child = None
if mode in ("tree", "stubborn"):
    child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(120)"],
                             stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                             stderr=subprocess.DEVNULL)
    with open("pids", "w") as out:
        out.write(f"{os.getpid()} {child.pid}")
sequence = 0
count = 0
for line in sys.stdin:
    f = json.loads(line)
    b = f["body"]["kind"]
    if b == "hello":
        if mode == "oversize":
            print(" " * 4096)
            continue
        if mode == "malformed":
            print("{")
            continue
        if mode == "partial":
            os.write(sys.stdout.fileno(), b"{")
            os.close(sys.stdout.fileno())
            continue
        body = {"kind": "hello", "supported_versions": [99 if mode == "incompatible" else 2]}
        priority = "control"
    elif b == "ping":
        if mode == "timeout":
            continue
        body = {"kind": "pong"}
        if mode == "extra":
            body["target"] = "Editor.exe"
        priority = "control"
    elif b == "sample":
        count += 1
        body = {"kind": "perception", "app": "Editor.exe" if count <= 7 else "Browser.exe"}
        if mode == "path":
            body["app"] = "C:\\Users\\Editor.exe"
        if mode == "action":
            body = {"kind": "open", "target": "Editor.exe"}
        priority = "normal"
    elif b == "shutdown":
        if mode == "stubborn":
            time.sleep(120)
        sys.exit(0)
    else:
        continue
    sequence += 1
    f.update(body=body, priority=priority,
             sequence=1 if mode == "replay" else sequence + (mode == "first_sequence"),
             generation=f["generation"] + (mode == "generation"))
    if mode in ("tree", "stubborn"):
        assert "PATH" not in os.environ and "HOME" not in os.environ
    print(json.dumps(f), flush=True)
    if b == "sample" and mode == "stubborn":
        with open("samples", "a") as out:
            out.write("sent\n")
"#;

fn fake(dir: &Path, mode: &str) -> Entry {
    fs::write(dir.join("fake.py"), FAKE).unwrap();
    Entry {
        command: "fake.py".into(),
        args: vec![mode.into()],
        interpreter: Some(Interpreter::Python3),
    }
}

fn catalog_package(root: &Path, mode: &str, version: &str) -> PathBuf {
    let source = root.join("plugin-catalog").join(ID);
    fs::create_dir_all(&source).unwrap();
    let entry = fake(&source, mode);
    let manifest = serde_json::json!({
        "protocol": 2, "id": ID, "name": "应用及窗口感知", "description": "读取前台应用",
        "version": version, "icon": "apps", "category": "perception", "entry": entry,
        "permissions": { "foreground_app": true, "window_title": false, "network": false }
    });
    fs::write(
        source.join("plugin.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    source
}

fn change(host: &mut PluginHost, id: &str, operation: Operation) {
    host.change(PluginCommand {
        id: id.into(),
        operation,
    })
    .unwrap();
}

fn until<T>(seconds: u64, mut check: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(seconds);
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < end, "condition did not arrive");
        thread::sleep(Duration::from_millis(15));
    }
}

fn running(dir: &Path, entry: &Entry) -> Running {
    Running::start(dir, entry, ID, 2, 1000).unwrap()
}

#[test]
fn process_protocol_rejects_invalid_frames_and_incompatible_versions() {
    let scratch = Scratch::new();
    for mode in [
        "oversize",
        "malformed",
        "partial",
        "replay",
        "first_sequence",
        "generation",
        "path",
        "action",
        "extra",
        "incompatible",
        "timeout",
    ] {
        let mut child = running(&scratch.0, &fake(&scratch.0, mode));
        let error = until(6, || child.tick(1000, true, false).err());
        let expected = match mode {
            "incompatible" => Reason::Incompatible,
            "timeout" => Reason::Timeout,
            _ => Reason::Protocol,
        };
        assert_eq!(error.notice(), expected.notice(), "{mode}");
    }
}

#[test]
fn process_protocol_recovers_after_rejecting_a_bad_frame() {
    let scratch = Scratch::new();
    catalog_package(&scratch.0, "recover", "0.0.1.20");
    let adapters = Selection::for_platform(false, false, false).registered();
    let mut host = PluginHost::open(&scratch.0, &adapters).unwrap();
    change(&mut host, APP_WINDOW, Operation::Install);
    change(&mut host, APP_WINDOW, Operation::Enable);
    until(4, || {
        assert_eq!(host.tick_process(1000, true, None), None);
        matches!(host.process.notice, Some(Reason::Protocol)).then_some(())
    });
    assert!(host.process.running.is_none());
    let rejected_generation = host.slots[FOREGROUND].generation;
    let app = until(4, || host.tick_process(1000, true, None));
    assert_eq!(app, "Editor.exe");
    assert_eq!(host.slots[FOREGROUND].generation, rejected_generation + 1);
}

#[test]
fn process_protocol_reference_reports_unsupported_platform() {
    let example =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/plugins/foreground-perception");
    let entry = Entry {
        command: "foreground.py".into(),
        args: vec![],
        interpreter: Some(Interpreter::Python3),
    };
    let mut child = running(&example, &entry);
    let error = until(5, || child.tick(1000, false, true).err());
    assert!(matches!(error, Reason::UnsupportedPlatform));
}

#[test]
fn process_protocol_restarts_with_backoff_then_stops() {
    let scratch = Scratch::new();
    let entry = fake(&scratch.0, "exit");
    let mut supervisor = Supervisor::default();
    let mut generation = 1;
    let start = Instant::now();
    let error = until(12, || {
        supervisor
            .tick(
                &scratch.0,
                &entry,
                ID,
                &mut generation,
                Tick {
                    wall: 1000,
                    collect: true,
                    reflex: false,
                },
            )
            .err()
    });
    assert!(matches!(error, Reason::Exited));
    assert!(start.elapsed() >= Duration::from_secs(7));
    assert_eq!(generation, 5);
    assert_eq!(
        fs::read_to_string(scratch.0.join("starts"))
            .unwrap()
            .lines()
            .count(),
        4
    );
}

fn alive(pid: &str) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(") ")
            .is_some_and(|(_, rest)| !rest.starts_with('Z'))
    })
}

#[test]
fn process_protocol_stop_kills_descendants_and_pause_blocks_samples() {
    let scratch = Scratch::new();
    let mut child = running(&scratch.0, &fake(&scratch.0, "tree"));
    let pids = until(5, || {
        let pids = fs::read_to_string(scratch.0.join("pids")).ok()?;
        (pids.split_whitespace().count() == 2).then_some(pids)
    });
    until(5, || match child.tick(1000, true, false).unwrap() {
        Reading::App(app) => {
            assert_eq!(app, "Editor.exe");
            Some(())
        }
        _ => None,
    });
    let start = Instant::now();
    until(3, || {
        assert!(matches!(
            child.tick(1000, false, false).unwrap(),
            Reading::NoSample
        ));
        (start.elapsed() >= Duration::from_millis(1100)).then_some(())
    });
    assert!(pids.split_whitespace().all(alive));
    child.stop(1000);
    until(4, || {
        pids.split_whitespace().all(|pid| !alive(pid)).then_some(())
    });
}

#[test]
fn process_protocol_foreground_reaches_existing_activity_history() {
    struct NoNative;
    impl PollSource for NoNative {
        fn foreground_app(&mut self) -> Result<String, PollUnavailable> {
            panic!("the native source must not run alongside the process")
        }
        fn idle_seconds(&mut self) -> Result<u32, PollUnavailable> {
            panic!("idle is not selected")
        }
    }

    let scratch = Scratch::new();
    let at = |tick| Clock {
        unix_ms: 1797405300000 + tick,
        offset_minutes_east: 480,
    };
    let timeline = Timeline::open(&scratch.0, at(0)).unwrap();
    let input = Arc::new(Mutex::new(ForegroundInput::Process(None)));
    catalog_package(&scratch.0, "events", "0.0.1.20");
    let adapters = Selection::for_platform(false, false, false).registered();
    let mut plugins = PluginHost::open(&scratch.0, &adapters).unwrap();
    change(&mut plugins, APP_WINDOW, Operation::Install);
    change(&mut plugins, APP_WINDOW, Operation::Enable);
    let mut host = Host::start_with_desktop(
        at(0),
        vec![],
        ForegroundSource {
            native: NoNative,
            input: input.clone(),
        },
        PollSelection {
            foreground: true,
            idle: false,
        },
    )
    .unwrap();
    let revision = cyberspine_ipc::ControlRevision::new_instance().unwrap();
    for sample in 0..9 {
        let tick = sample * 1000;
        let app = until(4, || {
            let selected = Selection::for_collection(&plugins, at(tick).unix_ms);
            let collect = selected.desktop_poll(false).foreground;
            plugins.tick_process(at(tick).unix_ms, collect, Some((revision, 0)))
        });
        *input.lock().unwrap() = ForegroundInput::Process(Some(app.clone()));
        host.poll_with_session(at(tick), tick, Session::Unlocked)
            .unwrap();
        let admitted = host.foreground_at(tick);
        assert_eq!(admitted, Some(app.as_str()));
        timeline.observe(at(tick), tick, revision, admitted.map(Activity::App));
    }
    drop(timeline);
    let db = rusqlite::Connection::open(scratch.0.join(crate::desktop_resident::today::FILE_NAME))
        .unwrap();
    let segment: (String, i64) = db
        .query_row("SELECT app, end_ms - start_ms FROM segments", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap();
    assert_eq!(segment, ("Editor.exe".into(), 7000));
}

#[test]
fn process_protocol_revocation_kills_tree_and_drops_queued_event() {
    let scratch = Scratch::new();
    let version = "0.0.1.20";
    catalog_package(&scratch.0, "stubborn", version);
    let installed = scratch
        .0
        .join("plugin-installed")
        .join(format!("{ID}-{version}"));
    let adapters = Selection::for_platform(false, false, false).registered();
    let mut host = PluginHost::open(&scratch.0, &adapters).unwrap();
    change(&mut host, APP_WINDOW, Operation::Install);
    let manifest = installed.join("plugin.json");
    for id in [Some(FOREGROUND), Some(WINDOW), Some(APP_WINDOW), None] {
        change(&mut host, APP_WINDOW, Operation::Enable);
        let pids = until(4, || {
            assert_eq!(host.tick_process(1000, false, None), None);
            let pids = fs::read_to_string(installed.join("pids")).ok()?;
            (pids.split_whitespace().count() == 2 && host.process.ready()).then_some(pids)
        });
        assert!(pids.split_whitespace().all(alive));

        // Leave a real response unread in the pipe before switching off.
        assert_eq!(host.tick_process(1000, true, None), None);
        until(3, || fs::read_to_string(installed.join("samples")).ok());
        if let Some(id) = id {
            change(&mut host, id, Operation::Disable);
        } else {
            fs::write(&manifest, b"{}").unwrap();
            assert!(!host.uses_process());
            assert_eq!(host.tick_process(1000, true, None), None);
        }
        assert!(host.process.running.is_none());
        until(3, || {
            pids.split_whitespace().all(|pid| !alive(pid)).then_some(())
        });
        for _ in 0..4 {
            assert_eq!(host.tick_process(1000, true, None), None);
            assert!(host.process.running.is_none());
        }
        assert!(
            !Selection::for_collection(&host, 1000)
                .desktop_poll(false)
                .foreground
        );
        fs::remove_file(installed.join("pids")).unwrap();
        fs::remove_file(installed.join("samples")).unwrap();
    }
}

#[test]
fn process_protocol_watchdog_on_resident_kill() {
    let test = concat!(
        module_path!(),
        "::process_protocol_watchdog_on_resident_kill"
    );
    let (_, test) = test.split_once("::").unwrap();
    const ROOT: &str = "CYBERSPINE_TEST_WATCHDOG_ROOT";
    if let Some(root) = std::env::var_os(ROOT) {
        let root = PathBuf::from(root);
        let _process = running(&root, &fake(&root, "tree"));
        thread::sleep(Duration::from_secs(30));
        return;
    }
    let scratch = Scratch::new();
    let mut resident = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test])
        .env(ROOT, &scratch.0)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let pids = until(5, || {
        let pids = fs::read_to_string(scratch.0.join("pids")).ok()?;
        (pids.split_whitespace().count() == 2).then_some(pids)
    });
    assert!(pids.split_whitespace().all(alive));
    resident.kill().unwrap();
    resident.wait().unwrap();
    until(5, || {
        pids.split_whitespace().all(|pid| !alive(pid)).then_some(())
    });
}

#[test]
fn process_protocol_manage_stops_on_disable_upgrade_and_uninstall() {
    use Operation::*;

    let scratch = Scratch::new();
    let source = catalog_package(&scratch.0, "tree", "0.0.1.20");
    let adapters = Selection::for_platform(true, true, false).registered();
    let mut host = PluginHost::open(&scratch.0, &adapters).unwrap();
    change(&mut host, FOREGROUND, Upgrade);
    drop(host);
    let mut host = PluginHost::open(&scratch.0, &adapters).unwrap();
    // A saved window switch that was dormant under v2 stays dormant until
    // the user explicitly opens the whole card.
    let selected = Selection::for_host(&host, 1000);
    assert!(
        host.store_inventory(|id| selected.state(id))
            .enabled
            .is_empty()
    );
    change(&mut host, FOREGROUND, Enable);
    // A legacy one-member enable cannot start the process or window polling.
    assert_eq!(host.tick_process(1000, true, None), None);
    assert!(!host.process.ready());
    let selected = Selection::for_collection(&host, 1000);
    assert!(!cyberspine_ipc::today::PluginState::enabled(
        selected.foreground
    ));
    assert!(!cyberspine_ipc::today::PluginState::enabled(
        selected.window
    ));
    // The catalog can change independently from the installed copy.
    fs::write(source.join("fake.py"), "raise SystemExit(1)\n").unwrap();
    let launch = |host: &mut PluginHost, version| {
        let path = scratch
            .0
            .join("plugin-installed")
            .join(format!("{ID}-{version}"))
            .join("pids");
        change(host, APP_WINDOW, Enable);
        let app = until(4, || host.tick_process(1000, true, None));
        assert_eq!(app, "Editor.exe");
        let selected = Selection::for_host(host, 1000);
        assert_eq!(
            host.store_inventory(|id| selected.state(id)).enabled,
            [FOREGROUND, WINDOW]
        );
        let pids = fs::read_to_string(path).unwrap();
        assert!(pids.split_whitespace().all(alive));
        pids
    };
    let check_stopped = |pids: String| {
        until(4, || {
            pids.split_whitespace().all(|pid| !alive(pid)).then_some(())
        });
    };

    let pids = launch(&mut host, "0.0.1.20");
    change(&mut host, APP_WINDOW, Disable);
    let selected = Selection::for_host(&host, 1000);
    assert!(
        host.store_inventory(|id| selected.state(id))
            .enabled
            .is_empty()
    );
    check_stopped(pids);
    let pids = launch(&mut host, "0.0.1.20");
    catalog_package(&scratch.0, "tree", "0.0.1.21");
    change(&mut host, APP_WINDOW, Upgrade);
    check_stopped(pids);
    let pids = launch(&mut host, "0.0.1.21");
    change(&mut host, APP_WINDOW, Uninstall);
    check_stopped(pids);
}
