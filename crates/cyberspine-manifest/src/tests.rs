use super::*;
use Rejection::*;
use Value::*;

const CANARY: &str = "manifest-canary-789";
type Fields<'a> = Vec<(&'a str, Value<'a>)>;

fn fields<'a>(role: &'a str, caps: &'a [&'a str]) -> Fields<'a> {
    let mut input = vec![
        ("protocol_version", Version(1)),
        ("id", Text(CANARY)),
        ("role", Text(role)),
        ("declared_floor", Text("internal")),
        ("capabilities", Capabilities(caps)),
    ];
    if role == "sensor" {
        input.push(("data_class", Text("device_health")));
    }
    input
}

fn present<'a>(principal: &'a str, fields: &'a [(&'a str, Value<'a>)]) -> Presentation<'a> {
    Presentation { principal, fields }
}

fn refused<T>(result: Result<T, Refused>) {
    let error = result.err().expect("expected refusal");
    assert_eq!(error.floor(), Sensitivity::Restricted);
    assert_eq!(format!("{error:?}"), "Refused");
}

fn reject(input: Fields<'_>, kind: Rejection) {
    let current = present("a", &input);
    assert_eq!(parse(current).err(), Some(kind));
    refused(validate(current));
}

#[test]
fn only_matching_single_operations_are_accepted() {
    let roles = [
        ("sensor", Role::Sensor(DataClass::DeviceHealth), "ingress"),
        ("audited_reader", Role::AuditedReader, "scoped_read"),
        ("sealed_limb", Role::SealedLimb, "sealed_dispatch"),
    ];
    for (name, expected, allowed) in roles {
        let caps = [allowed];
        let input = fields(name, &caps);
        let manifest = validate(present("a", &input)).unwrap();
        assert_eq!(manifest.protocol_version(), 1);
        assert_eq!(manifest.role(), expected);
        assert_eq!(manifest.id(), CANARY);
        if name != "sensor" {
            refused(Grants::new(&[manifest]).stamp(
                &manifest,
                present("a", &input),
                DataClass::DeviceHealth,
                Sensitivity::Public,
            ));
        }
        reject(fields(name, &[]), RoleCapabilityMismatch);
        for cap in [
            "ingress",
            "scoped_read",
            "sealed_dispatch",
            "ambient_read",
            "unsealed_egress",
            "raw_credential_access",
        ] {
            if cap != allowed {
                reject(fields(name, &[cap]), RoleCapabilityMismatch);
                reject(fields(name, &[allowed, cap]), RoleCapabilityMismatch);
            }
        }
    }
}

#[test]
fn dangerous_pair_in_either_order() {
    for pair in [
        ["ambient_read", "unsealed_egress"],
        ["unsealed_egress", "ambient_read"],
    ] {
        reject(fields("sensor", &pair), AmbientReadWithEgress);
    }
}

#[test]
fn version_and_schema_fail_closed() {
    let sensor = fields("sensor", &["ingress"]);
    for version in [0, 2, u32::MAX] {
        let mut bad = sensor.clone();
        bad[0].1 = Version(version);
        reject(bad, UnsupportedVersion);
    }
    for index in 0..sensor.len() {
        let mut bad = sensor.clone();
        bad.remove(index);
        reject(bad, MissingField);
        let mut bad = sensor.clone();
        bad.push(sensor[index]);
        reject(bad, DuplicateField);
        let mut bad = sensor.clone();
        bad[index].1 = Capabilities(&[]);
        if index == 4 {
            bad[index].1 = Text("ingress");
        }
        reject(bad, InvalidValue);
    }
    let mut bad = sensor.clone();
    bad.push(("role", Text("sealed_limb")));
    reject(bad, DuplicateField);
    let mut bad = sensor.clone();
    bad.push(("trust_tier", Text("trusted")));
    reject(bad, UnknownField);
    for index in [2, 3, 5] {
        let mut bad = sensor.clone();
        bad[index].1 = Text(CANARY);
        reject(bad, InvalidValue);
    }
    let mut reader = fields("audited_reader", &["scoped_read"]);
    reader.push(sensor[5]);
    reject(reader, InvalidValue);
}

#[test]
fn capability_count_duplicates_and_unknown_names() {
    for name in [CANARY, "memory_write", "compaction_write"] {
        reject(fields("sensor", &["ingress", name]), UnknownCapability);
    }
    reject(
        fields("sensor", &["ingress"; MAX_CAPABILITIES]),
        DuplicateCapability,
    );
    reject(
        fields("sensor", &["ingress"; MAX_CAPABILITIES + 1]),
        TooManyCapabilities,
    );
}

#[test]
fn id_bounds() {
    for id in ["", " ", "x/y", &"x".repeat(MAX_ID_BYTES + 1)] {
        let mut bad = fields("sensor", &["ingress"]);
        bad[1].1 = Text(id);
        reject(bad, InvalidId);
    }
    for size in [1, MAX_ID_BYTES] {
        let id = "x".repeat(size);
        let mut good = fields("sensor", &["ingress"]);
        good[1].1 = Text(&id);
        assert!(validate(present("a", &good)).is_ok());
    }
}

#[test]
fn sensor_cannot_substitute_class() {
    let input = fields("sensor", &["ingress"]);
    let current = present("a", &input);
    let sensor = validate(current).unwrap();
    refused(Grants::new(&[sensor]).stamp(
        &sensor,
        current,
        DataClass::ActivitySummary,
        Sensitivity::Restricted,
    ));
}

#[test]
fn every_class_declaration_and_label_combination() {
    use Sensitivity::*;
    let levels = [
        ("public", Public),
        ("internal", Internal),
        ("sensitive", Sensitive),
        ("restricted", Restricted),
    ];
    for (name, class, min) in [
        ("device_health", DataClass::DeviceHealth, Internal),
        ("activity_summary", DataClass::ActivitySummary, Sensitive),
    ] {
        for (floor, declared) in levels {
            let mut input = fields("sensor", &["ingress"]);
            input[3].1 = Text(floor);
            input[5].1 = Text(name);
            if declared < min {
                reject(input, FloorTooLow);
                continue;
            }
            let sensor = validate(present("a", &input)).unwrap();
            assert_eq!(sensor.declared_floor(), declared);
            for (_, label) in levels {
                let active = [sensor];
                let stamp = Grants::new(&active)
                    .stamp(&sensor, present("a", &input), class, label)
                    .unwrap();
                assert_eq!(stamp.extension_id(), CANARY);
                assert_eq!(stamp.trust_tier(), TrustTier::ThirdParty);
                assert_eq!(stamp.data_class(), class);
                assert_eq!(stamp.floor(), declared.max(min).max(label));
            }
        }
    }
}

#[test]
fn binding_separates_fields_types_and_list_elements() {
    let digest = |fields: &[(&str, Value<'_>)]| binding(present("a", fields));
    assert_ne!(digest(&[("a|b", Text("c"))]), digest(&[("a", Text("b|c"))]));
    assert_ne!(digest(&[("ab", Text("c"))]), digest(&[("a", Text("bc"))]));
    assert_ne!(
        digest(&[("x", Capabilities(&["a|b", "c"]))]),
        digest(&[("x", Capabilities(&["a", "b|c"]))])
    );
    assert_ne!(
        digest(&[("x", Text("abcd"))]),
        digest(&[("x", Version(u32::from_be_bytes(*b"abcd")))])
    );
    assert_ne!(
        digest(&[("x", Text("a"))]),
        digest(&[("x", Capabilities(&["a"]))])
    );
}

#[test]
fn every_presentation_is_checked_against_the_original_grant() {
    use Sensitivity::*;
    let original = fields("sensor", &["ingress"]);
    let current = present("a", &original);
    let grant = validate(current).unwrap();
    let active = [grant];
    let table = Grants::new(&active);
    let replay = |candidate: Presentation<'_>| {
        assert_ne!(binding(candidate), grant.digest);
        refused(table.stamp(&grant, candidate, DataClass::DeviceHealth, Restricted));
    };
    for principal in ["", "bad/id", "b"] {
        replay(present(principal, &original));
    }
    for (index, value) in [
        (0, Version(2)),
        (1, Text("other")),
        (2, Text("unknown")),
        (3, Text("restricted")),
        (4, Capabilities(&["scoped_read"])),
        (5, Text("activity_summary")),
    ] {
        let mut changed = original.clone();
        changed[index].1 = value;
        replay(present("a", &changed));
    }
    let mut reordered = original.clone();
    reordered.reverse();
    replay(present("a", &reordered));
    replay(present("a", &fields("sealed_limb", &["sealed_dispatch"])));
    refused(Grants::new(&[]).stamp(&grant, current, DataClass::DeviceHealth, Restricted));
}

#[test]
fn role_intersection_is_order_independent_and_uses_strictest_declaration() {
    use Sensitivity::*;
    let source = fields("sensor", &["ingress"]);
    let current = present("p", &source);
    let sensor = validate(current).unwrap();
    let mut alias = source.clone();
    alias[1].1 = Text("alias");
    alias[3].1 = Text("restricted");
    let strict = validate(present("p", &alias)).unwrap();
    let reader = fields("audited_reader", &["scoped_read"]);
    let read = validate(present("p", &reader)).unwrap();
    for active in [[sensor, strict], [strict, sensor]] {
        let envelope = Grants::new(&active)
            .stamp(&sensor, current, DataClass::DeviceHealth, Public)
            .unwrap();
        assert_eq!(envelope.floor(), Restricted);
    }
    for active in [[sensor, read], [read, sensor]] {
        refused(Grants::new(&active).stamp(&sensor, current, DataClass::DeviceHealth, Restricted));
    }
}

#[test]
fn relays_preserve_maximum_and_refuse_role_changes_even_after_rotation() {
    use Capability::*;
    use Sensitivity::*;
    let source = fields("sensor", &["ingress"]);
    let mut reader = fields("audited_reader", &["scoped_read"]);
    reader[1].1 = Text("another-id");
    reader[3].1 = Text("sensitive");
    let limb = fields("sealed_limb", &["sealed_dispatch"]);
    let s = present("origin", &source);
    let r = present("a", &reader);
    let l = present("b", &limb);
    let [sensor, read, seal] = [s, r, l].map(|p| validate(p).unwrap());
    let active = [sensor, read, seal];
    let table = Grants::new(&active);
    let initial = table
        .stamp(&sensor, s, DataClass::DeviceHealth, Public)
        .unwrap();
    let first = table.relay(&read, r, ScopedRead, &initial, Public).unwrap();
    assert_eq!(first.floor(), Sensitive);
    let second = table
        .relay(&seal, l, SealedDispatch, &first, Restricted)
        .unwrap();
    let back = table.relay(&read, r, ScopedRead, &second, Public).unwrap();
    assert_eq!(back.floor(), Restricted);
    assert_eq!(back.extension_id(), CANARY);
    assert_eq!(back.data_class(), DataClass::DeviceHealth);
    refused(table.relay(&read, r, SealedDispatch, &back, Public));
    refused(table.relay(&read, l, ScopedRead, &back, Public));
    refused(table.relay(&sensor, s, Ingress, &back, Public));

    for (actor, fields, op) in [
        ("origin", &reader, ScopedRead),
        ("origin", &limb, SealedDispatch),
        ("a", &limb, SealedDispatch),
        ("b", &reader, ScopedRead),
    ] {
        let changed = present(actor, fields);
        let grant = validate(changed).unwrap();
        refused(Grants::new(&[grant]).relay(&grant, changed, op, &back, Public));
        refused(
            Grants::new(&[sensor, read, seal, grant]).relay(&grant, changed, op, &initial, Public),
        );
    }
}

#[test]
fn relay_floor_includes_every_input_and_refusals_never_reveal_it() {
    use Capability::*;
    use Sensitivity::*;
    let source = fields("sensor", &["ingress"]);
    let s = present("sensor", &source);
    let sensor = validate(s).unwrap();
    for (name, declared) in [
        ("public", Public),
        ("internal", Internal),
        ("sensitive", Sensitive),
        ("restricted", Restricted),
    ] {
        let mut reader = fields("audited_reader", &["scoped_read"]);
        reader[3].1 = Text(name);
        let r = present("reader", &reader);
        let read = validate(r).unwrap();
        let active = [sensor, read];
        let table = Grants::new(&active);
        for incoming in [Internal, Sensitive, Restricted] {
            let input = table
                .stamp(&sensor, s, DataClass::DeviceHealth, incoming)
                .unwrap();
            for label in [Public, Internal, Sensitive, Restricted] {
                let out = table.relay(&read, r, ScopedRead, &input, label).unwrap();
                assert_eq!(out.floor(), incoming.max(declared).max(label));
                refused(table.relay(&read, r, SealedDispatch, &input, label));
                refused(table.relay(&read, s, ScopedRead, &input, label));
            }
        }
    }
}
