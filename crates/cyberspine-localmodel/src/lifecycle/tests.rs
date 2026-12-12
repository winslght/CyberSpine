use super::*;
use crate::Situation;
use cyberspine_core::{Availability, PrivacyLevel};
use std::{fs, os::unix::fs::symlink, path::Path};

fn fixture(mode: &str) -> Launch {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .canonicalize()
        .unwrap();
    Launch {
        executable: "/bin/sh".into(),
        args: vec![
            root.join("src/lifecycle/fake.sh").to_str().unwrap().into(),
            mode.into(),
            root.join("src").to_str().unwrap().into(),
        ],
        root,
        cwd: "src".into(),
        readiness: Duration::from_secs(1),
    }
}

fn request() -> Request {
    Request {
        current: Situation::Low,
        prior: None,
        availability: Availability::Observed,
        privacy: PrivacyLevel::Internal,
    }
}

fn until(log: &Audit, event: Event) {
    let end = Instant::now() + Duration::from_secs(5);
    while !log.snapshot().contains(&event) {
        assert!(
            Instant::now() < end,
            "missing {event:?} in {:?}",
            log.snapshot()
        );
        thread::sleep(TICK);
    }
}

#[test]
fn ready_reuses_process_and_cleans_up() {
    let server = Server::start(fixture("normal")).unwrap();
    let log = server.audit();
    for _ in 0..2 {
        let inference = server.infer(request(), Instant::now() + LIMIT).unwrap();
        assert_eq!(inference.response.unwrap().assessment, Situation::Low);
    }
    drop(server);
    use Event::*;
    assert_eq!(
        log.snapshot(),
        [
            Starting, Ready, Busy, Completed, Busy, Completed, Reaped, Stopped
        ]
    );
}

#[test]
fn silent_start_is_killed() {
    let mut config = fixture("silent");
    config.readiness = Duration::from_millis(100);
    let server = Server::start(config).unwrap();
    let log = server.audit();
    until(&log, Event::Reaped);
    assert!(
        log.snapshot()
            .starts_with(&[Event::Starting, Event::ReadinessTimeout, Event::Reaped])
    );
}

#[test]
fn flood_without_newline_is_bounded() {
    let server = Server::start(fixture("flood")).unwrap();
    assert!(server.infer(request(), Instant::now() + LIMIT).is_err());
    let log = server.audit();
    until(&log, Event::Reaped);
    assert!(log.snapshot().contains(&Event::OutputLimit));
}

#[test]
fn crash_loop_latches_closed() {
    let start = Instant::now();
    let server = Server::start(fixture("crash")).unwrap();
    let log = server.audit();
    until(&log, Event::Stopped);
    let events = log.snapshot();
    assert!(start.elapsed() >= Duration::from_millis(175));
    assert_eq!(events.iter().filter(|&&e| e == Event::Starting).count(), 4);
    assert_eq!(
        events
            .iter()
            .filter_map(|e| match e {
                Event::Backoff(d) => Some(d.as_millis()),
                _ => None,
            })
            .collect::<Vec<_>>(),
        [25, 50, 100]
    );
    assert!(events.ends_with(&[Event::Exhausted, Event::Stopped]));
    assert!(matches!(
        server.infer(request(), Instant::now() + LIMIT),
        Err(Error::ProviderUnavailable)
    ));
}

#[test]
fn isolated_tree_and_environment() {
    // Keep subreaping and the synthetic parent environment local to this test.
    if std::env::var_os("SYNTHETIC_MARKER").is_none() {
        assert!(
            Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "lifecycle::tests::isolated_tree_and_environment"])
                .env("SYNTHETIC_MARKER", "synthetic")
                .status()
                .unwrap()
                .success()
        );
        return;
    }
    // SAFETY: integer-only prctl in this isolated test process.
    assert_eq!(
        unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) },
        0
    );
    let root = std::env::temp_dir().join(format!("localmodel-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    symlink("..", root.join("escape")).unwrap();
    let mut config = fixture("hang");
    config.root = root.clone();
    config.cwd = "escape".into();
    assert!(Server::start(config).is_err());

    let mut config = fixture("hang");
    config.root = root.clone();
    config.cwd = ".".into();
    config.args[2] = root.canonicalize().unwrap().to_str().unwrap().into();
    let server = Server::start(config).unwrap();
    let log = server.audit();
    until(&log, Event::Ready);
    let submit = |duration| {
        let (reply, rx) = mpsc::sync_channel(1);
        server
            .jobs
            .try_send(Job {
                request: request(),
                deadline: Instant::now() + duration,
                reply,
            })
            .unwrap();
        rx
    };
    let active = submit(Duration::from_millis(600));
    until(&log, Event::Busy);
    let queued = submit(Duration::from_millis(50));
    assert!(matches!(
        server.infer(request(), Instant::now() + LIMIT),
        Err(Error::Backoff)
    ));
    until(&log, Event::Reaped);
    assert!(log.snapshot().contains(&Event::RequestTimeout));
    assert!(active.recv().is_err());
    assert!(queued.recv_timeout(LIMIT).is_err());
    drop(server);
    assert_eq!(
        log.snapshot().iter().filter(|&&e| e == Event::Busy).count(),
        1
    );
    let pid: i32 = fs::read_to_string(root.join("child.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(pid > 0);
    let mut status = 0;
    let end = Instant::now() + LIMIT;
    loop {
        // SAFETY: status is writable, pid is the adopted fixture descendant.
        let result = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        if result == pid {
            break;
        }
        assert!(result == 0 && Instant::now() < end);
        thread::sleep(TICK);
    }
    assert!(libc::WIFSIGNALED(status));
    assert_eq!(libc::WTERMSIG(status), libc::SIGKILL);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn rejects_unsafe_launch_settings() {
    let mut config = fixture("normal");
    config.executable = "sh".into();
    assert!(Server::start(config).is_err());
    for readiness in [Duration::ZERO, LIMIT + TICK] {
        let mut config = fixture("normal");
        config.readiness = readiness;
        assert!(Server::start(config).is_err());
    }
    let mut config = fixture("normal");
    config.cwd = "../".into();
    assert!(Server::start(config).is_err());
}

#[test]
fn line_limit_excludes_delimiter_and_rejects_trailing_data() {
    let read = |mut data: &[u8]| {
        exchange(
            &mut io::sink(),
            &mut data,
            b"ping\n",
            Instant::now() + LIMIT,
            Event::ReadinessTimeout,
        )
    };
    let mut data = vec![b'x'; MAX_OUTPUT];
    data.push(b'\n');
    assert_eq!(read(&data).unwrap().len(), MAX_OUTPUT);
    data.insert(0, b'x');
    assert_eq!(read(&data), Err(Event::OutputLimit));
    assert_eq!(read(b"ready\nextra"), Err(Event::InvalidFrame));
}
