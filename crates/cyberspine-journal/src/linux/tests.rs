use super::*;
use Failure::*;
use std::{
    cell::RefCell,
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "cs-journal-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        DirBuilder::new().mode(0o700).create(&dir).unwrap();
        Self(dir.join("store"))
    }
    fn writer(&self) -> Writer {
        Writer::provision(&self.0, 7, [9; 16]).unwrap()
    }
    fn path(&self) -> PathBuf {
        self.0.join("journal")
    }
    fn bytes(&self) -> Vec<u8> {
        fs::read(self.path()).unwrap()
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        fs::remove_dir_all(self.0.parent().unwrap()).unwrap()
    }
}
fn witness() -> Event {
    Event::Witness {
        binding: [4; 32],
        consent: 1,
        policy: 2,
        created_ms: 3,
    }
}
fn flight() -> Event {
    Event::InFlight { witness: 2 }
}

#[test]
fn exact_order_and_clean_reopen() {
    let t = Temp::new();
    let mut w = t.writer();
    let mut expected = vec![Record::Genesis {
        epoch: 7,
        nonce: [9; 16],
    }];
    for event in [
        witness(),
        flight(),
        Event::Revocation {
            consent: 2,
            policy: 3,
            witnesses: vec![2],
        },
    ] {
        let head = w.append(event.clone()).unwrap();
        expected.push(Record::Dispatch(event));
        assert_eq!(head.sequence, expected.len() as u64);
        assert!(replay(&t.bytes(), Some(head)).unwrap().records() == expected);
    }
    w.close().unwrap();
    let w = Writer::open(&t.0, None).unwrap();
    assert!(w.history().unwrap().records() == expected);
    w.close().unwrap();
}

#[test]
fn live_and_stale_lock_are_distinct() {
    let t = Temp::new();
    let w = t.writer();
    assert_eq!(Writer::open(&t.0, None).err(), Some(Refused(Error::Locked)));
    assert_eq!(
        Writer::recover(&t.0, None, 8).err(),
        Some(Refused(Error::Locked))
    );
    drop(w);
    assert_eq!(
        Writer::open(&t.0, None).err(),
        Some(Refused(Error::RecoveryRequired))
    );
    for epoch in [6, 7] {
        assert_eq!(
            Writer::recover(&t.0, None, epoch).err(),
            Some(Refused(Error::Epoch))
        );
    }
    let w = Writer::recover(&t.0, None, 8).unwrap();
    assert_eq!(w.history().unwrap().epoch(), 8);
    w.close().unwrap();
    assert!(matches!(
        replay(&t.bytes(), None).unwrap().records(),
        [Record::Genesis { .. }, Record::Advance { epoch: 8 }]
    ));
}

#[test]
fn missing_empty_and_non_genesis_fail_closed() {
    let t = Temp::new();
    assert_eq!(
        Writer::open(&t.0, None).err(),
        Some(Refused(Error::Unknown))
    );
    assert_eq!(
        Writer::provision(&t.0, 0, [0; 16]).err(),
        Some(Refused(Error::Unknown))
    );
    t.writer().close().unwrap();
    let (bad, _) = encode(History::empty().head(), &Record::Dispatch(witness())).unwrap();
    for bytes in [bad, vec![]] {
        fs::write(t.path(), bytes).unwrap();
        assert_eq!(
            Writer::open(&t.0, None).err(),
            Some(Refused(Error::Unknown))
        );
    }
    fs::remove_file(t.path()).unwrap();
    assert_eq!(
        Writer::open(&t.0, None).err(),
        Some(Refused(Error::Unknown))
    );
    assert!(Writer::provision(&t.0, 0, [1; 16]).is_err());
    assert!(!t.path().exists());
}

#[test]
fn all_partial_tail_cuts_block_replay_and_recovery() {
    let t = Temp::new();
    let mut w = t.writer();
    let start = t.bytes().len();
    w.append(witness()).unwrap();
    drop(w);
    let bytes = t.bytes();
    for cut in start + 1..bytes.len() {
        let kind = if cut - start < 4 {
            Error::TruncatedPrefix
        } else {
            Error::TornRecord
        };
        assert_eq!(replay(&bytes[..cut], None).err(), Some(kind));
    }
    fs::write(t.path(), &bytes[..bytes.len() - 1]).unwrap();
    assert_eq!(
        Writer::recover(&t.0, None, 8).err(),
        Some(Refused(Error::TornRecord))
    );
    assert_eq!(t.bytes().len(), bytes.len() - 1);
}

#[test]
fn gap_reorder_duplicate_and_tampering() {
    let t = Temp::new();
    let mut w = t.writer();
    let a = t.bytes().len();
    w.append(witness()).unwrap();
    let b = t.bytes().len();
    w.append(flight()).unwrap();
    let data = t.bytes();
    let (g, x, y) = (&data[..a], &data[a..b], &data[b..]);
    for bytes in [[g, y].concat(), [g, y, x].concat(), [g, x, x].concat()] {
        assert_eq!(replay(&bytes, None).err(), Some(Error::Sequence));
    }
    for offset in [a + 12, a + 46, b - 1, data.len() - 1] {
        let mut bytes = data.clone();
        bytes[offset] ^= 1;
        assert_eq!(replay(&bytes, None).err(), Some(Error::Integrity));
    }
    let (mut forged, _) = encode(
        Head {
            sequence: 2,
            hash: [1; 32],
        },
        &Record::Dispatch(flight()),
    )
    .unwrap();
    assert_eq!(
        replay(&[g, x, &forged].concat(), None).err(),
        Some(Error::Integrity)
    );
    forged[..4].copy_from_slice(&u32::MAX.to_be_bytes());
    assert_eq!(replay(&forged, None).err(), Some(Error::Oversized));
}

#[test]
fn checkpoint_and_external_anchor() {
    let t = Temp::new();
    let mut w = t.writer();
    for _ in 0..6 {
        w.append(witness()).unwrap();
    }
    let old = t.bytes();
    let prev = w.history().unwrap().head();
    let (wrong, _) = encode(prev, &Record::Checkpoint(History::empty().head())).unwrap();
    assert_eq!(
        replay(&[old.as_slice(), &wrong].concat(), None).err(),
        Some(Error::Integrity)
    );
    let (missing, _) = encode(prev, &Record::Dispatch(flight())).unwrap();
    assert_eq!(
        replay(&[old.as_slice(), &missing].concat(), None).err(),
        Some(Error::Invalid)
    );
    w.append(flight()).unwrap();
    let anchor = w.history().unwrap().checkpoint().unwrap();
    assert_eq!(anchor.sequence, 8);
    assert!(w.history().unwrap().records()[7] == Record::Checkpoint(prev));
    w.close().unwrap();
    Writer::open(&t.0, Some(anchor)).unwrap().close().unwrap();
    assert_eq!(
        replay(
            &t.bytes(),
            Some(Head {
                hash: [0; 32],
                ..anchor
            })
        )
        .err(),
        Some(Error::Rollback)
    );
    fs::write(t.path(), old).unwrap();
    assert!(replay(&t.bytes(), None).is_ok());
    assert_eq!(
        Writer::open(&t.0, Some(anchor)).err(),
        Some(Refused(Error::Rollback))
    );
}

#[test]
fn oversized_before_even_a_due_checkpoint() {
    let t = Temp::new();
    let mut w = t.writer();
    for _ in 0..6 {
        w.append(witness()).unwrap();
    }
    let before = t.bytes();
    let large = Event::Revocation {
        consent: 3,
        policy: 4,
        witnesses: vec![2; 25],
    };
    assert_eq!(w.append(large).err(), Some(Refused(Error::Oversized)));
    assert_eq!(before, t.bytes());
    assert_eq!(w.append(flight()).unwrap().sequence, 9);
}

struct Fault {
    stop: u8,
    calls: RefCell<Vec<u8>>,
    expected_len: u64,
}
impl Fault {
    fn step(&self, n: u8) -> io::Result<()> {
        self.calls.borrow_mut().push(n);
        if self.stop == n {
            Err(io::Error::other("injected"))
        } else {
            Ok(())
        }
    }
}
impl SyncOps for Fault {
    fn before_write(&self) -> io::Result<()> {
        self.step(1)
    }
    fn sync_file(&self, f: &File) -> io::Result<()> {
        assert_eq!(f.metadata()?.len(), self.expected_len);
        self.step(2)?;
        f.sync_all()
    }
    fn sync_dir(&self, d: &File) -> io::Result<()> {
        self.step(3)?;
        d.sync_all()
    }
    fn before_ack(&self) -> io::Result<()> {
        self.step(4)
    }
}

#[test]
fn crash_matrix_and_terminal_fence() {
    for stop in 1..=5 {
        let t = Temp::new();
        let mut w = t.writer();
        w.append(witness()).unwrap();
        let before = t.bytes();
        let record = Record::Dispatch(flight());
        let expected_len =
            (before.len() + w.history().unwrap().prepare(&record).unwrap().bytes.len()) as u64;
        let fault = Fault {
            stop,
            calls: RefCell::default(),
            expected_len,
        };
        let outcome = w.commit(record, &fault);
        assert_eq!(
            fault.calls.into_inner(),
            (1..=stop.min(4)).collect::<Vec<_>>()
        );
        match stop {
            1 => {
                assert_eq!(outcome.err(), Some(Refused(Error::Io)));
                assert_eq!(t.bytes(), before);
                w.close().unwrap();
            }
            2..=4 => {
                assert_eq!(outcome.err(), Some(AmbiguousNoRefund));
                assert_eq!(w.history().err(), Some(Error::Closed));
                assert_eq!(w.append(flight()).err(), Some(Refused(Error::Closed)));
                assert_eq!(w.close(), Err(Error::Closed));
                assert_eq!(
                    Writer::open(&t.0, None).err(),
                    Some(Refused(Error::RecoveryRequired))
                );
                // Model loss of unsynced bytes as well as a surviving full frame.
                if stop == 2 {
                    fs::write(t.path(), before).unwrap();
                }
                let recovered = Writer::recover(&t.0, None, 8).unwrap();
                let history = recovered.history().unwrap();
                assert_eq!(
                    history.records().contains(&Record::Dispatch(flight())),
                    stop != 2
                );
                assert_eq!(history.epoch(), 8);
            }
            _ => {
                assert_eq!(outcome.unwrap().sequence, 3);
                w.close().unwrap();
            }
        }
    }
}

#[test]
fn segment_capacity_includes_checkpoints() {
    let mut history = History::empty();
    let mut bytes = Vec::new();
    for n in 1..MAX_RECORDS {
        if n % PERIOD as usize == 0 {
            continue;
        }
        let r = if n == 1 {
            Record::Genesis {
                epoch: 0,
                nonce: [1; 16],
            }
        } else {
            Record::Dispatch(witness())
        };
        let pending = history.prepare(&r).unwrap();
        bytes.extend(pending.bytes);
        if let Some((r, h)) = pending.checkpoint {
            history.apply(r, h)
        }
        history.apply(r, pending.head);
    }
    assert_eq!(history.records().len(), MAX_RECORDS - 1);
    assert_eq!(
        history.prepare(&Record::Dispatch(flight())).err(),
        Some(Error::Full)
    );
    assert!(replay(&bytes, None).unwrap().head() == history.head());
    assert_eq!(
        replay(&vec![0; MAX_BYTES + 1], None).err(),
        Some(Error::Full)
    );
}

#[test]
fn process_exit_without_destructors() {
    use std::process::{self, Command};
    const CHILD: &str = "CYBERSPINE_JOURNAL_TEST_CHILD";
    if let Some(root) = std::env::var_os(CHILD) {
        match Writer::open(Path::new(&root), None) {
            Err(Refused(Error::Locked)) => process::exit(41),
            Ok(mut w) => {
                w.append(witness()).unwrap();
                process::exit(42)
            }
            _ => panic!("unexpected open outcome"),
        }
    }
    let t = Temp::new();
    let w = t.writer();
    let child = || {
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "linux::tests::process_exit_without_destructors"])
            .env(CHILD, &t.0)
            .output()
            .unwrap()
            .status
            .code()
    };
    assert_eq!(child(), Some(41));
    w.close().unwrap();
    assert_eq!(child(), Some(42));
    assert_eq!(
        Writer::open(&t.0, None).err(),
        Some(Refused(Error::RecoveryRequired))
    );
    let recovered = Writer::recover(&t.0, None, 8).unwrap();
    assert!(recovered.history().unwrap().records()[1] == Record::Dispatch(witness()));
    recovered.close().unwrap();
}

#[test]
fn lock_marker_damage_is_not_a_clean_shutdown() {
    let t = Temp::new();
    t.writer().close().unwrap();
    let marker = t.0.join("writer.lock");
    for bad in [b"".as_slice(), b"?", b"CD"] {
        fs::write(&marker, bad).unwrap();
        assert_eq!(
            Writer::open(&t.0, None).err(),
            Some(Refused(Error::Unknown))
        );
        assert_eq!(
            Writer::recover(&t.0, None, 8).err(),
            Some(Refused(Error::Unknown))
        );
    }
    fs::remove_file(marker).unwrap();
    assert_eq!(
        Writer::open(&t.0, None).err(),
        Some(Refused(Error::Unknown))
    );
}

#[test]
fn genesis_v1_golden_digest_and_private_modes() {
    use std::os::unix::fs::PermissionsExt;
    let t = Temp::new();
    let w = t.writer();
    // Independently packed big-endian genesis, epoch 7 and nonce [9;16].
    let expected = [
        0xaf, 0x74, 0x9c, 0x65, 0xe1, 0x4f, 0x0e, 0x31, 0x97, 0x25, 0xf0, 0x3d, 0x84, 0xc0, 0x6b,
        0xe3, 0xf4, 0x7a, 0x11, 0xa3, 0x11, 0xab, 0x03, 0x27, 0xf2, 0x22, 0x20, 0x3f, 0x02, 0x30,
        0x75, 0x1a,
    ];
    assert!(w.history().unwrap().head().hash == expected);
    for path in [t.path(), t.0.join("writer.lock"), t.0.clone()] {
        assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o077, 0);
    }
}
