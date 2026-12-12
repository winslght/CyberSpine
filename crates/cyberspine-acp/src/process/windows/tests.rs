//! Real kernel integration tests, colocated to exercise private launch paths.
use super::*;
use crate::{Cleanup, Failure, process::Tree};
use std::{
    env,
    io::{BufRead, BufReader, Read, Write},
    os::windows::io::AsHandle,
    process::Stdio,
    sync::{atomic::AtomicBool, mpsc},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};

const ROLE: &str = "CYBERSPINE_JOB_TEST_ROLE";
const READY: Duration = Duration::from_secs(10);

fn fixture(role: &str) -> Command {
    let mut command = Command::new(env::current_exe().unwrap());
    command
        .args([
            "--ignored",
            "--exact",
            "process::windows::tests::synthetic_peer",
            "--nocapture",
        ])
        .env_clear()
        .env("SystemRoot", env::var_os("SystemRoot").unwrap())
        .env(ROLE, role)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    command
}

#[test]
#[ignore = "fixture for tests that spawn real processes"]
fn synthetic_peer() {
    match env::var(ROLE).as_deref() {
        Ok("parent") => {
            let mut grandchild = fixture("leaf").stdout(Stdio::inherit()).spawn().unwrap();
            grandchild.wait().unwrap();
        }
        Ok("leaf") => {
            writeln!(io::stdout(), "\nleaf={}", std::process::id()).unwrap();
            io::stdout().flush().unwrap();
            thread::sleep(Duration::from_secs(60));
        }
        Ok("exit") => {
            writeln!(io::stdout(), "resumed").unwrap();
        }
        _ => {} // Direct invocation by cargo test -- --ignored.
    }
}

fn assert_running(process: &impl AsRawHandle) {
    // SAFETY: borrowed process handle with synchronization access.
    assert_eq!(
        unsafe { WaitForSingleObject(process.as_raw_handle(), 0) },
        WAIT_TIMEOUT
    );
}

fn assert_exited(process: &impl AsRawHandle) {
    // SAFETY: borrowed process handle remains open for the bounded wait.
    assert_eq!(
        unsafe { WaitForSingleObject(process.as_raw_handle(), 5000) },
        WAIT_OBJECT_0
    );
}

fn live_tree() -> (Group, Child, OwnedHandle) {
    let limits = JobLimits::for_turn(Duration::from_secs(30)).unwrap();
    let (group, mut child) = Group::spawn(&mut fixture("parent"), &limits).unwrap();
    let mut actual = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    // SAFETY: live job, correctly sized writable buffer, optional length omitted.
    check(unsafe {
        QueryInformationJobObject(
            group.0.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            ptr::from_mut(&mut actual).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ptr::null_mut(),
        )
    })
    .unwrap();
    assert_eq!(actual.JobMemoryLimit, limits.memory_bytes);
    assert_eq!(
        actual.BasicLimitInformation.ActiveProcessLimit,
        limits.processes
    );
    assert_eq!(
        actual.BasicLimitInformation.LimitFlags,
        JOB_OBJECT_LIMIT_JOB_MEMORY
            | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
            | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
    );
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Some(pid) = line.strip_prefix("leaf=") {
                let _ = tx.send(pid.parse::<u32>().unwrap());
                break;
            }
        }
    });
    let pid = rx.recv_timeout(READY).unwrap();
    // SAFETY: the synthetic leaf reported its PID. Keep an owned process
    // handle across teardown so PID recycling cannot satisfy the wait.
    let leaf = unsafe {
        owned(OpenProcess(
            PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        ))
    }
    .unwrap();
    let mut member = 0;
    // SAFETY: live process and job handles plus writable BOOL output.
    check(unsafe { IsProcessInJob(leaf.as_raw_handle(), group.0.as_raw_handle(), &mut member) })
        .unwrap();
    assert_ne!(member, 0);
    assert_running(&child);
    assert_running(&leaf);
    (group, child, leaf)
}

#[test]
#[ignore = "spawns real processes on Windows"]
fn close_alone_kills_both_generations() {
    let (group, mut child, leaf) = live_tree();
    drop(group);
    assert_exited(&child);
    assert_exited(&leaf);
    child.wait().unwrap();
}

#[test]
#[ignore = "spawns real processes on Windows"]
fn dropping_tree_kills_both_generations() {
    let (group, child, leaf) = live_tree();
    let leader = child.as_handle().try_clone_to_owned().unwrap();
    drop(Tree {
        group,
        child,
        finished: false,
    });
    assert_exited(&leader);
    assert_exited(&leaf);
}

#[test]
#[ignore = "spawns real processes on Windows"]
fn timeout_kills_both_generations() {
    let (group, child, leaf) = live_tree();
    let tree = Tree {
        group,
        child,
        finished: false,
    };
    let leader = tree.child.as_handle().try_clone_to_owned().unwrap();
    let cancel = AtomicBool::new(false);
    thread::scope(|scope| {
        let mut watchdog = tree
            .supervise(scope, Instant::now() + Duration::from_millis(100), &cancel)
            .unwrap();
        assert_exited(&leader);
        assert_exited(&leaf);
        assert_eq!(watchdog.stop(), (Cleanup::Reaped, Some(Failure::Timeout)));
    });
}

#[test]
#[ignore = "spawns real processes on Windows"]
fn assignment_error_kills_suspended_child() {
    // SAFETY: unnamed, non-inheritable event, immediately owned. A valid
    // handle of the wrong type forces the actual kernel assignment to fail.
    let invalid_job =
        Group(unsafe { owned(CreateEventW(ptr::null(), 0, 0, ptr::null())) }.unwrap());
    let mut child = Group::suspended(&mut fixture("exit")).unwrap();
    let error = invalid_job.attach_or_kill(&mut child).unwrap_err();
    assert_exited(&child);
    assert!(!child.wait().unwrap().success());
    assert_eq!(error.kind(), io::ErrorKind::Other);
    let mut output = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut output)
        .unwrap();
    assert!(!output.contains("resumed"));
}

#[test]
#[ignore = "spawns real processes on Windows"]
fn normal_exit_is_reaped() {
    let mut tree = Tree::spawn(&mut fixture("exit"), &JobLimits::for_turn(READY).unwrap()).unwrap();
    assert_exited(&tree.child);
    assert_eq!(tree.finish(), Cleanup::Reaped);
    assert!(tree.child.wait().unwrap().success());
}
