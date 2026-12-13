use cyberspine_memory::{Authority::*, Label::*, *};

fn add(l: &mut Ledger, label: Label, now: u64, end: u64) -> Id {
    l.append(now, end, label, Sensor, Kind::Fact, DigestRef([7; 32]))
        .unwrap()
}

fn run(l: &mut Ledger, label: Label, now: u64, n: usize) -> Report {
    let pass = l.pass(label, now, 0, n).unwrap();
    l.compact(pass).unwrap()
}

#[test]
fn full_old_batch_preserves_order_counts_and_bidirectional_provenance() {
    let mut l = Ledger::default();
    let a = add(&mut l, Internal, 2, 60);
    let b = l
        .append(
            3,
            50,
            Internal,
            TopBrain,
            Kind::Proposal,
            DigestRef([1; 32]),
        )
        .unwrap();
    let c = add(&mut l, Internal, 4, 100);
    let early = l.pass(Internal, 12, 10, 2).unwrap();
    assert_eq!(l.compact(early).unwrap().folded, 0);
    let ready = l.pass(Internal, 13, 10, 2).unwrap();
    let summary = l.compact(ready).unwrap().summary.unwrap();
    for id in [a, b] {
        assert_eq!(
            l.tombstone(Internal, id),
            Some(Tombstone::FoldedInto(summary))
        );
    }
    let rows = l.recall(13, Internal, 10);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1].id, c);
    assert_eq!(
        rows[0],
        &Record {
            id: summary,
            at_ms: 13,
            expires_ms: 50,
            content: Content::Summary {
                inputs: vec![a, b],
                counts: [(Kind::Fact, 1), (Kind::Proposal, 1)].into(),
            },
        }
    );
    assert_eq!(run(&mut l, Internal, 14, 2).folded, 0);
    assert_eq!(run(&mut l, Internal, 50, 2).expired, 1);
    assert_eq!(l.tombstone(Internal, summary), Some(Tombstone::Expired));
    let rows = l.recall(13, Internal, 10);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, c);
    assert_eq!(
        l.tombstone(Internal, a),
        Some(Tombstone::FoldedInto(summary))
    );
}

#[test]
fn replay_cannot_consume_another_batch_or_refold_summaries() {
    let mut l = Ledger::default();
    for _ in 0..4 {
        add(&mut l, Public, 1, 30);
    }
    let pass = l.pass(Public, 10, 1, 2).unwrap();
    assert_eq!(l.compact(pass).unwrap().folded, 2);
    let before: Vec<_> = l.recall(10, Public, 9).into_iter().cloned().collect();
    assert!(l.compact(pass).unwrap().stale);
    assert_eq!(l.recall(10, Public, 9), before.iter().collect::<Vec<_>>());
    assert_eq!(run(&mut l, Public, 10, 2).folded, 2);
    assert_eq!(run(&mut l, Public, 10, 2).folded, 0);
}

#[test]
fn summaries_stay_at_the_maximum_input_label() {
    let mut l = Ledger::default();
    for label in [Public, Internal, Sensitive, Restricted] {
        let a = add(&mut l, label, 1, 50);
        let b = add(&mut l, label, 2, 50);
        let id = run(&mut l, label, 3, 2).summary.unwrap();
        let row = l.recall(3, label, 1)[0];
        assert_eq!((row.label(), row.id), (label, id));
        assert!(matches!(&row.content, Content::Summary { inputs, .. } if inputs == &[a,b]));
    }
    assert_eq!(l.recall(3, Internal, 10).len(), 2);
    assert_eq!(l.recall(3, Sensitive, 10).len(), 3);
}

#[test]
fn hidden_records_cannot_change_ids_counts_order_or_scan_budget() {
    let (mut plain, mut mixed) = (Ledger::default(), Ledger::default());
    for l in [&mut plain, &mut mixed] {
        add(l, Public, 1, 100);
    }
    let hidden = add(&mut mixed, Restricted, 2, 100);
    assert_eq!(
        add(&mut plain, Public, 3, 100),
        add(&mut mixed, Public, 3, 100)
    );
    for _ in 0..MAX_SCAN * 3 {
        add(&mut mixed, Restricted, 4, 100);
        add(&mut mixed, Sensitive, 4, 100);
    }
    run(&mut mixed, Restricted, 5, MAX_FOLD);
    assert!(mixed.tombstone(Restricted, hidden).is_some());
    assert_eq!(mixed.tombstone(Internal, hidden), None);
    for limit in [0, 1, 10, usize::MAX] {
        assert_eq!(
            plain.recall(5, Internal, limit),
            mixed.recall(5, Internal, limit)
        );
    }
    assert_eq!(run(&mut plain, Public, 6, 2), run(&mut mixed, Public, 6, 2));
    assert_eq!(plain.recall(6, Internal, 10), mixed.recall(6, Internal, 10));
}

#[test]
fn expiry_wins_over_folding_even_for_newer_episodes() {
    let mut l = Ledger::default();
    let a = add(&mut l, Sensitive, 1, 90);
    let gone = add(&mut l, Sensitive, 2, 5);
    let b = add(&mut l, Sensitive, 3, 60);
    assert_eq!(
        l.recall(5, Sensitive, 10)
            .iter()
            .map(|r| r.id)
            .collect::<Vec<_>>(),
        [b, a]
    );
    let report = run(&mut l, Sensitive, 5, 2);
    assert_eq!((report.expired, report.folded), (1, 2));
    assert_eq!(l.tombstone(Sensitive, gone), Some(Tombstone::Expired));
    assert_eq!(run(&mut l, Sensitive, 5, 2).expired, 0);
}

#[test]
fn large_backlog_respects_hard_caps_and_makes_progress() {
    let mut l = Ledger::default();
    for _ in 0..5000 {
        add(&mut l, Internal, 1, 100);
    }
    for _ in 0..MAX_SCAN * 2 {
        add(&mut l, Internal, 2, 3);
    }
    assert!(l.recall(3, Internal, 1).is_empty());
    for _ in 0..2 {
        let report = run(&mut l, Internal, 3, MAX_FOLD);
        assert_eq!(
            (report.scanned, report.expired, report.folded),
            (MAX_SCAN, MAX_SCAN, 0)
        );
    }
    assert_eq!(l.recall(3, Internal, usize::MAX).len(), MAX_RECALL);
    let report = run(&mut l, Internal, 3, MAX_FOLD);
    assert!(report.scanned <= MAX_SCAN);
    assert_eq!(report.folded, MAX_FOLD);
    for n in [0, 1, MAX_FOLD + 1, usize::MAX] {
        assert_eq!(l.pass(Internal, 3, 0, n).unwrap_err(), Error::InvalidBatch);
    }
}

#[test]
fn identical_content_cannot_assign_authority() {
    let mut l = Ledger::default();
    let digest = DigestRef([42; 32]);
    for source in [User, Limb, TopBrain, Sensor] {
        l.append(1, 10, Internal, source, Kind::Approval, digest)
            .unwrap();
    }
    let rows = l.recall(1, Internal, 4);
    assert_eq!(rows.len(), 4);
    for (row, source) in rows.iter().zip([Sensor, TopBrain, Limb, User]) {
        assert_eq!(
            row.content,
            Content::Episode {
                source,
                kind: Kind::Approval,
                digest
            }
        );
    }
    assert_eq!(format!("{digest:?}"), "DigestRef(..)");
}

#[test]
fn time_boundaries_and_cross_label_order() {
    let mut l = Ledger::default();
    let old = add(&mut l, Restricted, 1, 50);
    let new = add(&mut l, Public, 2, 50);
    assert_eq!(l.recall(2, Restricted, 1)[0].id, new);
    assert_eq!(l.recall(1, Restricted, 1)[0].id, old);
    assert!(l.recall(1, Restricted, 0).is_empty());
    assert_eq!(
        l.append(2, 2, Public, User, Kind::Fact, DigestRef([0; 32])),
        Err(Error::AlreadyExpired)
    );
    let backwards = l.pass(Public, 1, 0, 2).unwrap();
    assert_eq!(l.compact(backwards), Err(Error::ClockRegression));
}

#[test]
fn future_timestamps_tie_with_now_by_stable_id() {
    let mut l = Ledger::default();
    let far = add(&mut l, Public, u64::MAX - 1, u64::MAX);
    let near = add(&mut l, Internal, 11, 50);
    let older_id = add(&mut l, Restricted, 10, 50);
    let newer_id = add(&mut l, Restricted, 10, 50);
    let rows = l.recall(10, Restricted, 4);
    assert_eq!(
        rows.iter().map(|r| r.id).collect::<Vec<_>>(),
        [newer_id, older_id, near, far]
    );
    assert_eq!(l.recall(10, Restricted, 4), rows);
    assert_eq!(l.recall(10, Restricted, 2), rows[..2]);
}

#[test]
fn due_requires_a_full_aged_batch_or_a_deadline_and_is_read_only() {
    let mut l = Ledger::default();
    let due = |l: &Ledger, now| l.due(l.pass(Internal, now, 10, 2).unwrap());
    assert_eq!(due(&l, 100), Ok(false));
    add(&mut l, Internal, 1, 50);
    assert_eq!(due(&l, 49), Ok(false));
    assert_eq!(due(&l, 50), Ok(true));
    add(&mut l, Internal, 5, 60);
    assert_eq!(due(&l, 4), Err(Error::ClockRegression));
    assert_eq!(due(&l, 14), Ok(false));
    assert_eq!(due(&l, 15), Ok(true));
    assert_eq!(run(&mut l, Internal, 15, 2).folded, 2);
    assert_eq!(due(&l, 49), Ok(false));
    assert_eq!(due(&l, 50), Ok(true));
}
