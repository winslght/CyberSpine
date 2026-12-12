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

fn reject(input: Fields<'_>, kind: Rejection) {
    assert_eq!(verdict(&validate(&input)), Verdict::Rejected(kind));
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
        let manifest = validate(&input).unwrap();
        assert_eq!(manifest.protocol_version(), 1);
        assert_eq!(manifest.role(), expected);
        assert_eq!(manifest.id(), CANARY);
        if name != "sensor" {
            assert_eq!(
                manifest
                    .stamp(DataClass::DeviceHealth, Sensitivity::Public)
                    .err(),
                Some(WrongIngressSource)
            );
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
        assert!(validate(&good).is_ok());
    }
}

#[test]
fn sensor_cannot_substitute_class() {
    let sensor = validate(&fields("sensor", &["ingress"])).unwrap();
    assert_eq!(
        sensor
            .stamp(DataClass::ActivitySummary, Sensitivity::Restricted)
            .err(),
        Some(WrongIngressSource)
    );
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
            let sensor = validate(&input).unwrap();
            assert_eq!(sensor.declared_floor(), declared);
            for (_, label) in levels {
                let stamp = sensor.stamp(class, label).unwrap();
                assert_eq!(stamp.extension_id(), CANARY);
                assert_eq!(stamp.trust_tier(), TrustTier::ThirdParty);
                assert_eq!(stamp.data_class(), class);
                assert_eq!(stamp.floor(), declared.max(min).max(label));
            }
        }
    }
}

#[test]
fn audit_projection_never_echoes_input() {
    let good = fields("sensor", &["ingress"]);
    let mut unknown = good.clone();
    unknown.push((CANARY, Text(CANARY)));
    for input in [good, unknown, fields("sensor", &[CANARY])] {
        let result = validate(&input);
        assert!(!format!("{:?}", verdict(&result)).contains(CANARY));
    }
}
