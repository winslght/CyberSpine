#![cfg(target_os = "linux")]
// Isolate child creation so a fork cannot transiently inherit other tests' locks.
use cyberspine_journal::{Error, Event, Failure::Refused, Record, Writer};
use std::path::Path;
#[test]
fn process_exit_without_destructors() {
    use std::process::{self, Command};
    const CHILD: &str = "CYBERSPINE_JOURNAL_TEST_CHILD";
    if let Some(root) = std::env::var_os(CHILD) {
        match Writer::open(Path::new(&root), None) {
            Err(Refused(Error::Locked)) => process::exit(41),
            Ok(mut w) => {
                w.append(Event::InFlight { witness: 2 }).unwrap();
                process::exit(42)
            }
            _ => panic!("unexpected open outcome"),
        }
    }
    let path = std::env::temp_dir().join(format!("cs-journal-process-{}", process::id()));
    let w = Writer::provision(&path, 7, [9; 16]).unwrap();
    let child = || {
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "process_exit_without_destructors"])
            .env(CHILD, &path)
            .output()
            .unwrap()
            .status
            .code()
    };
    assert_eq!(child(), Some(41));
    w.close().unwrap();
    assert_eq!(child(), Some(42));
    assert_eq!(
        Writer::open(&path, None).err(),
        Some(Refused(Error::RecoveryRequired))
    );
    let recovered = Writer::recover(&path, None, 8).unwrap();
    assert!(
        recovered.history().unwrap().records()[1]
            == Record::Dispatch(Event::InFlight { witness: 2 })
    );
    recovered.close().unwrap();
    std::fs::remove_dir_all(path).unwrap();
}
