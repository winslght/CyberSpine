use super::*;

fn slot(t: &Temp) -> PathBuf {
    t.0.with_file_name("protected")
}

fn monotonic(store: &mut impl HeadStore) {
    let t = Temp::new();
    let mut w = t.writer();
    let first = StoredHead {
        epoch: 7,
        head: w.history().unwrap().head(),
    };
    let next = StoredHead {
        epoch: 7,
        head: w.append(witness()).unwrap(),
    };
    let genesis = Publication {
        previous: None,
        next: first,
    };
    let update = Publication {
        previous: Some(first),
        next,
    };
    assert_eq!(store.load().err(), Some(Error::MissingHead));
    assert_eq!(store.publish(&update), Err(Error::MissingHead));
    store.publish(&genesis).unwrap();
    assert!(store.load() == Ok(first));
    store.publish(&update).unwrap();
    store.publish(&update).unwrap();
    assert_eq!(store.publish(&genesis), Err(Error::StaleHead));
    let mut fork = next;
    fork.head.hash[1] ^= 1;
    for bad in [fork, StoredHead { epoch: 8, ..next }] {
        assert_eq!(
            store.publish(&Publication {
                previous: Some(next),
                next: bad
            }),
            Err(Error::HeadConflict)
        );
    }
    let later = StoredHead {
        epoch: 7,
        head: w.append(flight()).unwrap(),
    };
    for (previous, candidate) in [(first, later), (next, StoredHead { epoch: 6, ..later })] {
        assert_eq!(
            store.publish(&Publication {
                previous: Some(previous),
                next: candidate
            }),
            Err(Error::StaleHead)
        );
    }
    assert!(store.load() == Ok(next));
    w.close().unwrap();
}

#[test]
fn both_stores_require_genesis_and_monotonic_compare_and_publish() {
    monotonic(&mut MemoryHeadStore::default());
    let t = Temp::new();
    monotonic(&mut FileHeadStore::new(slot(&t)));
}

#[test]
fn exact_replay_and_stale_expectation_across_checkpoint() {
    let t = Temp::new();
    let mut store = FileHeadStore::new(slot(&t));
    let mut w = AnchoredWriter::provision(&t.0, 7, [9; 16], &mut store).unwrap();
    let old = w.append(witness()).unwrap();
    for _ in 0..5 {
        w.append(flight()).unwrap();
    }
    let tip = w.append(flight()).unwrap();
    assert_eq!(tip.head.sequence, 9);
    let records = w.history().unwrap().records().to_vec();
    w.close().unwrap();
    let mut store = FileHeadStore::new(slot(&t));
    assert!(store.load() == Ok(tip));
    let err = replay_with_store(&t.bytes(), &store, Some(old))
        .err()
        .unwrap();
    assert_eq!(format!("{err:?}"), "StaleHead");
    assert_eq!(
        AnchoredWriter::open(&t.0, &mut store, Some(old)).err(),
        Some(Refused(Error::StaleHead))
    );
    assert!(
        replay_with_store(&t.bytes(), &store, Some(tip))
            .unwrap()
            .records()
            == records
    );
    let w = AnchoredWriter::open(&t.0, &mut store, Some(tip)).unwrap();
    assert!(w.history().unwrap().records() == records);
    w.close().unwrap();
}

#[test]
fn rollback_to_complete_prefix_or_empty_is_terminal_on_open_and_replay() {
    let t = Temp::new();
    let mut store = MemoryHeadStore::default();
    let mut w = AnchoredWriter::provision(&t.0, 7, [9; 16], &mut store).unwrap();
    let genesis = t.bytes();
    let tip = w.append(witness()).unwrap();
    w.close().unwrap();
    for bytes in [genesis, vec![]] {
        fs::write(t.path(), &bytes).unwrap();
        assert_eq!(
            replay_with_store(&bytes, &store, None).err(),
            Some(Error::Rollback)
        );
        assert_eq!(
            AnchoredWriter::open(&t.0, &mut store, None).err(),
            Some(Refused(Error::Rollback))
        );
        assert!(store.load() == Ok(tip));
    }
}

#[test]
fn missing_and_corrupt_slots_never_reinitialize() {
    let t = Temp::new();
    let path = slot(&t);
    let mut store = FileHeadStore::new(&path);
    AnchoredWriter::provision(&t.0, 7, [9; 16], &mut store)
        .unwrap()
        .close()
        .unwrap();
    let good = fs::read(&path).unwrap();
    fs::remove_file(&path).unwrap();
    assert_eq!(
        AnchoredWriter::open(&t.0, &mut store, None).err(),
        Some(Refused(Error::MissingHead))
    );
    assert_eq!(
        replay_with_store(&t.bytes(), &store, None).err(),
        Some(Error::MissingHead)
    );
    assert!(!path.exists());
    let mut cases = vec![vec![], good[..79].to_vec(), vec![0; 81]];
    for i in [0, 8, 16, 48, 79] {
        let mut bad = good.clone();
        bad[i] ^= 1;
        cases.push(bad);
    }
    for bytes in cases {
        fs::write(&path, &bytes).unwrap();
        assert_eq!(
            AnchoredWriter::open(&t.0, &mut store, None).err(),
            Some(Refused(Error::CorruptHead))
        );
        assert_eq!(
            replay_with_store(&t.bytes(), &store, None).err(),
            Some(Error::CorruptHead)
        );
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
}

#[test]
fn anchored_crash_matrix_sync_publish_ack_and_recovery() {
    for stop in 1..=6 {
        let t = Temp::new();
        let mut store = FileHeadStore::new(slot(&t));
        let mut w = AnchoredWriter::provision(&t.0, 7, [9; 16], &mut store).unwrap();
        let before = t.bytes();
        let expected_len = (before.len()
            + w.history()
                .unwrap()
                .prepare(&Record::Dispatch(witness()))
                .unwrap()
                .bytes
                .len()) as u64;
        let fault = Fault {
            stop,
            expected_len,
            calls: RefCell::default(),
        };
        let result = w.append_with(witness(), &fault);
        assert_eq!(
            fault.calls.into_inner(),
            (1..=stop.min(5)).collect::<Vec<_>>()
        );
        let visible = FileHeadStore::new(slot(&t)).load().unwrap();
        assert_eq!(visible.head.sequence, if stop < 5 { 1 } else { 2 });
        match stop {
            1 => {
                assert_eq!(result.err(), Some(Refused(Error::Io)));
                assert_eq!(t.bytes(), before);
                w.close().unwrap();
            }
            2..=5 => {
                assert_eq!(result.err(), Some(AmbiguousNoRefund));
                assert_eq!(w.append(flight()).err(), Some(Refused(Error::Closed)));
                assert_eq!(w.close(), Err(Error::Closed));
                if stop == 2 {
                    fs::write(t.path(), before).unwrap();
                }
                let replayed = replay_with_store(&t.bytes(), &store, None).unwrap();
                assert_eq!(replayed.head().sequence, if stop == 2 { 1 } else { 2 });
                let w = AnchoredWriter::recover(&t.0, &mut store, Some(visible), 8).unwrap();
                let records = w.history().unwrap().records();
                assert!(records[..records.len() - 1] == *replayed.records());
                assert!(records.last() == Some(&Record::Advance { epoch: 8 }));
                let head = w.history().unwrap().head();
                w.close().unwrap();
                assert!(store.load() == Ok(StoredHead { epoch: 8, head }));
            }
            _ => {
                assert!(result == Ok(visible));
                w.close().unwrap();
            }
        }
    }
}

#[test]
fn clean_catch_up_checks_epoch_at_anchor_before_advancing() {
    let t = Temp::new();
    let mut store = MemoryHeadStore::default();
    drop(AnchoredWriter::provision(&t.0, 7, [9; 16], &mut store).unwrap());
    let old = store.load().unwrap();
    let mut w = Writer::recover(&t.0, Some(old.head), 8).unwrap();
    let tip = w.append(witness()).unwrap();
    w.close().unwrap();
    let mut wrong = MemoryHeadStore::default();
    wrong
        .publish(&Publication {
            previous: None,
            next: StoredHead { epoch: 8, ..old },
        })
        .unwrap();
    assert_eq!(
        AnchoredWriter::open(&t.0, &mut wrong, None).err(),
        Some(Refused(Error::Rollback))
    );
    AnchoredWriter::open(&t.0, &mut store, None)
        .unwrap()
        .close()
        .unwrap();
    assert!(
        store.load()
            == Ok(StoredHead {
                epoch: 8,
                head: tip
            })
    );
}

#[test]
fn publication_io_error_never_becomes_a_refusal() {
    struct FailingStore(MemoryHeadStore);
    impl HeadStore for FailingStore {
        fn load(&self) -> Result<StoredHead, Error> {
            self.0.load()
        }
        fn publish(&mut self, request: &Publication) -> Result<(), Error> {
            if request.head().head.sequence > 1 {
                return Err(Error::Io);
            }
            self.0.publish(request)
        }
    }
    let t = Temp::new();
    let mut store = FailingStore(MemoryHeadStore::default());
    let mut w = AnchoredWriter::provision(&t.0, 7, [9; 16], &mut store).unwrap();
    assert_eq!(w.append(witness()).err(), Some(AmbiguousNoRefund));
    assert_eq!(w.history().err(), Some(Error::Closed));
    assert_eq!(w.close(), Err(Error::Closed));
    assert_eq!(store.load().unwrap().head.sequence, 1);
    let history = replay_with_store(&t.bytes(), &store, None).unwrap();
    assert_eq!(history.head().sequence, 2);
    let ahead = StoredHead {
        epoch: 7,
        head: history.head(),
    };
    assert_eq!(
        replay_with_store(&t.bytes(), &store, Some(ahead)).err(),
        Some(Error::Rollback)
    );
    assert_eq!(
        AnchoredWriter::recover(&t.0, &mut store, Some(ahead), 8).err(),
        Some(Refused(Error::Rollback))
    );
    assert_eq!(replay(&t.bytes(), None).unwrap().head().sequence, 2);
}
