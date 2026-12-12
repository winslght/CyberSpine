use super::*;

fn sample() -> [Fact; 7] {
    [
        Fact::Version(Component::App, 1, 2, 3),
        Fact::Platform(Platform::WindowsArm64),
        Fact::Health(Component::Store, Health::TemporarilyUnavailable),
        Fact::Count(Component::Ipc, Counter::Retries, u64::MAX),
        Fact::LastError(Component::Store, ErrorKind::PermissionDenied),
        Fact::ConfigSchema(7),
        Fact::Privacy(PrivacyControl::Sensing, Setting::Disabled),
    ]
}

fn collect(facts: impl IntoIterator<Item = Fact>) -> Diagnostics {
    let mut report = Diagnostics::default();
    for fact in facts {
        report.insert(fact).unwrap();
    }
    report
}

#[test]
fn canonical_snapshot_in_both_orders() {
    let expected = "diagnostics=1
config_schema=7
count.ipc.retries=18446744073709551615
health.store=temporarily_unavailable
last_error.store=permission_denied
platform=windows_arm64
privacy.sensing=disabled
version.app=1.2.3
omitted=0
";
    assert_eq!(collect(sample()).export().unwrap(), expected);
    assert_eq!(
        collect(sample().into_iter().rev()).export().unwrap(),
        expected
    );
}

#[test]
fn empty_has_no_inferred_observations() {
    assert_eq!(
        Diagnostics::default().export().unwrap(),
        "diagnostics=1\nomitted=0\n"
    );
}

#[test]
fn duplicates_never_overwrite() {
    let mut report = collect(sample());
    let before = report.export().unwrap();
    for fact in sample().into_iter().chain([
        Fact::ConfigSchema(8),
        Fact::Count(Component::Ipc, Counter::Retries, 0),
        Fact::Health(Component::Store, Health::Healthy),
    ]) {
        assert_eq!(report.insert(fact), Err(Error::DuplicateKey));
    }
    assert_eq!(report.export().unwrap(), before);
}

#[test]
fn maximum_schema_fits_without_loss() {
    let mut report = collect([
        Fact::ConfigSchema(u32::MAX),
        Fact::Platform(
            *Platform::ALL
                .iter()
                .max_by_key(|p| p.token().len())
                .unwrap(),
        ),
    ]);
    for &c in Component::ALL {
        report
            .insert(Fact::Version(c, u16::MAX, u16::MAX, u16::MAX))
            .unwrap();
        report
            .insert(Fact::Health(
                c,
                *Health::ALL.iter().max_by_key(|h| h.token().len()).unwrap(),
            ))
            .unwrap();
        report
            .insert(Fact::LastError(
                c,
                *ErrorKind::ALL
                    .iter()
                    .max_by_key(|e| e.token().len())
                    .unwrap(),
            ))
            .unwrap();
        for &k in Counter::ALL {
            report.insert(Fact::Count(c, k, u64::MAX)).unwrap();
        }
    }
    for &p in PrivacyControl::ALL {
        report
            .insert(Fact::Privacy(
                p,
                *Setting::ALL.iter().max_by_key(|s| s.token().len()).unwrap(),
            ))
            .unwrap();
    }
    let doc = report.export_with_limit(usize::MAX).unwrap();
    assert!(doc.len() <= MAX_BYTES);
    assert!(doc.ends_with("omitted=0\n"));
    assert_eq!(doc.lines().count(), report.fields.len() + 2);
}

#[test]
fn every_budget_keeps_complete_prefix_and_exact_loss() {
    let report = collect(sample());
    let full = report.export().unwrap();
    for limit in 0..=full.len() + FOOTER_RESERVE {
        let result = report.export_with_limit(limit);
        if limit < HEADER.len() + FOOTER_RESERVE {
            assert_eq!(result, Err(Error::BudgetTooSmall));
            continue;
        }
        let doc = result.unwrap();
        assert!(doc.len() <= limit);
        let (prefix, loss) = doc.rsplit_once("omitted=").unwrap();
        assert!(full.starts_with(prefix));
        assert_eq!(
            loss,
            format!("{}\n", sample().len() + 1 - prefix.lines().count())
        );
    }
}

#[test]
fn canaries_in_every_key_and_value_fail_closed() {
    // Bypass the public types to simulate corruption before the final scan.
    let clean = collect(sample()).export().unwrap();
    for canary in [
        "canary",
        "password=CANARY",
        "Bearer secret",
        "sk_live_canary",
        "user@example.org",
        r"C:\Users\canary",
        "/home/canary",
        "秘密",
        "\u{202e}",
        "\0",
        "\r",
        "\t",
        "\nplatform=other",
        &"a".repeat(1024),
    ] {
        assert!(!clean.contains(canary));
        for fact in sample() {
            let (key, value) = fact.fields();
            for (k, v) in [
                (canary.to_owned(), value.clone()),
                (key.clone(), canary.to_owned()),
                (format!("{key}{canary}"), value.clone()),
                (key.clone(), format!("{value}{canary}")),
            ] {
                let report = Diagnostics {
                    fields: BTreeMap::from([(k, v)]),
                };
                assert_eq!(report.export(), Err(Error::SelfCheckFailed));
            }
        }
        for line in clean.lines() {
            assert!(!self_check(
                &clean.replacen(line, &format!("{line}{canary}"), 1),
                sample().len()
            ));
        }
    }
}

#[test]
fn reject_noncanonical_or_forged_records() {
    for line in [
        "count.ipc.retries=18446744073709551616",
        "count.ipc.retries=01",
        "count.ipc.retries=-1",
        "config_schema=4294967296",
        "version.app=1.2.65536",
        "version.app=1.2",
        "health.canary=healthy",
        "count.ipc.canary=1",
        "privacy.canary=disabled",
        "platform=other=other",
        "platform=other\r",
    ] {
        assert!(!self_check(&format!("{HEADER}{line}\nomitted=0\n"), 1));
    }
    for body in [
        "platform=other\nplatform=other",
        "platform=other\nconfig_schema=1",
    ] {
        assert!(!self_check(&format!("{HEADER}{body}\nomitted=0\n"), 2));
    }
    assert!(!self_check("diagnostics=1\nomitted=1\n", 0));
    assert!(!self_check("diagnostics=1\nomitted=0", 0));
}
