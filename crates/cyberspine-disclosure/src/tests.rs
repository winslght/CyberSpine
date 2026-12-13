use super::*;
use Reason::*;
use Verdict::*;

const GATE: DisclosureGate<'static> = DisclosureGate { sensitive: &[] };

#[test]
fn ordinary_questions() {
    for question in [
        "Why is CPU usage at 93% while the PC is idle?",
        "Is the disk-space warning still active?",
        "Did the task-runner start when the system woke up?",
        "Is the time zone set to East Asia?",
        "Is Wi-Fi connected? Is the battery charging?",
        "为什么电脑空闲时 CPU 占用率仍然很高？",
        "系统刚才是锁定了，还是暂时无法读取状态？",
    ] {
        assert_eq!(GATE.check_text(question), Allow);
    }
}

#[test]
fn byte_limits_include_the_endpoint() {
    for blank in ["", " ", "　"] {
        assert_eq!(GATE.check_text(blank), Block(Empty));
    }
    let text = "问".repeat(341) + "?";
    assert_eq!(GATE.check_text(&text), Allow);
    assert_eq!(GATE.check_text(&(text + "?")), Block(TooLong));
    assert_eq!(GATE.check_kind(""), Block(Empty));
    assert_eq!(GATE.check_kind(&"a".repeat(128)), Allow);
    assert_eq!(GATE.check_kind(&"a".repeat(129)), Block(TooLong));
}

#[test]
fn ascii_slug_only() {
    for valid in ["a", "1", "cpu.load_1-min", "disk-space", "a..b", "0_-1"] {
        assert_eq!(GATE.check_kind(valid), Allow);
    }
    for invalid in [
        ".cpu",
        "cpu.",
        "_cpu",
        "cpu_",
        "-cpu",
        "cpu-",
        ".",
        "CPU",
        "cpu load",
        " cpu",
        "cpu\n",
        "c:disk",
        "a/b",
        "a@b",
        "cрu",
        "温度",
        "a\u{202e}b",
    ] {
        assert_eq!(GATE.check_kind(invalid), Block(InvalidKind));
    }
}

#[test]
fn every_ascii_byte_in_each_slug_position() {
    for c in (0..=127u8).map(char::from) {
        let edge = ('a'..='z').chain('0'..='9').any(|allowed| allowed == c);
        let interior = edge || "._-".contains(c);
        assert_eq!(GATE.check_kind(&format!("{c}a")) == Allow, edge);
        assert_eq!(GATE.check_kind(&format!("a{c}")) == Allow, edge);
        assert_eq!(GATE.check_kind(&format!("a{c}a")) == Allow, interior);
    }
}

#[test]
fn controls_and_direction_changes() {
    for c in [
        '\0', '\r', '\n', '\t', '\u{7f}', '\u{85}', '\u{061c}', '\u{200b}', '\u{200f}', '\u{2028}',
        '\u{202a}', '\u{202d}', '\u{202e}', '\u{2066}', '\u{2069}', '\u{feff}',
    ] {
        assert_eq!(GATE.check_text(&format!("load{c}?")), Block(Control));
    }
}

#[test]
fn absolute_paths_anywhere() {
    for text in [
        r"检查C:\Users\example",
        "drive=d:/data",
        r"\\host\share",
        r"\\?\C:\data",
        r"\rooted",
        "read '/etc/example'?",
        "/tmp",
        "/",
        "位置：/家/文档",
    ] {
        assert_eq!(GATE.check_text(text), Block(Path));
    }
}

#[test]
fn address_shapes() {
    for text in [
        "a+b@example.invalid",
        "联系我@本机",
        "https://demo:example@host/",
        "ssh://demo@host",
        "//a:%40@localhost:80",
    ] {
        assert_eq!(GATE.check_text(text), Block(Address));
    }
}

#[test]
fn credential_markers_inside_prose_and_labels() {
    for text in [
        "值SK-demo",
        "key=ghp_demo",
        "github_pat_demo",
        "xoxb-demo",
        "hf_demo",
        "npm_demo",
        "pypi-demo",
        "AKIAdemo",
        "ASIAdemo",
        "Bearer example",
        "AIzaDemo",
        "sk_live_demo",
        "abcsk-0123456789012345",
        "-----BEGIN PRIVATE KEY-----",
    ] {
        assert_eq!(GATE.check_text(text), Block(Credential));
    }
    assert_eq!(GATE.check_kind("cpu.ghp_demo"), Block(Credential));
    assert_eq!(GATE.check_kind("sk-demo"), Block(Credential));
}

#[test]
fn run_length_and_diversity_boundaries() {
    let short = "abcdefghijkl".to_owned() + &"a".repeat(19);
    assert_eq!(GATE.check_text(&short), Allow);
    assert_eq!(GATE.check_kind(&(short + "a")), Block(Credential));
    assert_eq!(
        GATE.check_text(&("abcdefghijk".to_owned() + &"a".repeat(21))),
        Allow
    );
    assert_eq!(GATE.check_text(&"01234567".repeat(4)), Block(Credential));
    assert_eq!(GATE.check_text(&"01234560".repeat(4)), Allow);
    assert_eq!(
        GATE.check_text("值：abcdEFGH-12_34+/abcdEFGH-12_34+/=="),
        Block(Credential)
    );
}

#[test]
fn sensitive_values_match_exact_substrings_in_both_fields() {
    let gate = DisclosureGate::new(&["内部样例", "lab42"]);
    assert_eq!(gate.check_text("这是内部样例吗？"), Block(Sensitive));
    assert_eq!(gate.check_text("xlab42y"), Block(Sensitive));
    assert_eq!(gate.check_kind("xlab42y"), Block(Sensitive));
    assert_eq!(gate.check_text("Lab42"), Allow);
    assert_eq!(
        DisclosureGate::new(&[""]).check_kind("cpu"),
        Block(Sensitive)
    );
}

// Non-cryptographic test double. Checks the input and returns a fixed sentinel.
struct TestHash(&'static str);
impl KeyedHash for TestHash {
    fn digest(&self, input: &[u8]) -> [u8; 32] {
        assert_eq!(input, self.0.as_bytes());
        [7; 32]
    }
}

#[test]
fn audit_binds_verdict_to_input_without_echoing_it() {
    let gate = DisclosureGate::new(&["lab42"]);
    for (field, value, verdict) in [
        (Field::Text, "查看lab42吗？", Block(Sensitive)),
        (Field::Kind, "cpu.lab42", Block(Sensitive)),
        (Field::Kind, "CPU", Block(InvalidKind)),
        (Field::Text, "系统忙吗？", Allow),
    ] {
        let record = gate.check_with_audit(123, Channel::Mcp, field, value, &TestHash(value));
        assert_eq!(
            record,
            AuditRecord {
                timestamp_ms: 123,
                channel: Channel::Mcp,
                field,
                verdict,
                length_bytes: value.len(),
                digest: [7; 32],
            }
        );
        let debug = format!("{record:?}");
        assert!(!debug.contains("lab42"));
        assert!(!debug.contains(value));
    }
}

#[test]
fn nested_plan_scopes_only_tighten_and_restore_on_unwind() {
    let allowed = |text: &str| TaintSet::allows_plan(|gate| gate.check_text(text) == Allow);
    TaintSet::new(vec!["outer".into()]).during_plan(|| {
        let inner = TaintSet::new(vec!["inner".into()]);
        inner.during_plan(|| {
            assert!(!allowed("outer"));
            assert!(!allowed("inner"));
        });
        let result = std::panic::catch_unwind(|| {
            inner.during_plan(|| panic!("synthetic interruption"));
        });
        assert!(result.is_err());
        assert!(allowed("inner"));
        assert!(!allowed("outer"));
    });
    assert!(allowed("outer"));
}

#[test]
fn normalized_empty_needle_is_lockdown_and_respelling_is_taint() {
    // Only zero-width/BiDi/whitespace: raw non-empty, normalized empty.
    let lockdown = TaintSet::new(vec!["\u{200b} \u{200e}".into()]);
    assert!(lockdown.is_lockdown());
    assert!(lockdown.contains_taint("anything"));
    let taint = TaintSet::new(vec!["ProjectX".into()]);
    assert!(!taint.is_lockdown());
    // Soft hyphen, combining grapheme joiner, tag chars, fullwidth.
    for respelled in [
        "P\u{00ad}rojectX",
        "Pro\u{034f}jectX",
        "Project\u{e0041}X",
        "ＰｒｏｊｅｃｔＸ",
    ] {
        assert!(taint.contains_taint(respelled), "{respelled:?}");
    }
    assert!(!taint.contains_taint("unrelated answer"));
}
