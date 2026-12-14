//! Whole-field disclosure checks. Allow does not authorize a recipient or a send.
#![forbid(unsafe_code)]

pub const MAX_TEXT_BYTES: usize = 1024;
pub const MAX_KIND_BYTES: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum Verdict {
    Allow,
    Block(Reason),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Empty,
    TooLong,
    Control,
    InvalidKind,
    Sensitive,
    Credential,
    Address,
    Path,
}

/// Borrows the caller's Sensitive values for one disclosure scope. Deliberately
/// has no Debug or serialization implementation. An empty entry matches all.
pub struct DisclosureGate<'a> {
    sensitive: &'a [&'a str],
}

impl<'a> DisclosureGate<'a> {
    pub fn new(sensitive: &'a [&'a str]) -> Self {
        Self { sensitive }
    }

    pub fn check_text(&self, text: &str) -> Verdict {
        if text.len() > MAX_TEXT_BYTES {
            return Verdict::Block(Reason::TooLong);
        }
        if text.chars().any(forbidden_control) {
            return Verdict::Block(Reason::Control);
        }
        if text.trim().is_empty() {
            return Verdict::Block(Reason::Empty);
        }
        self.check_content(text)
    }

    pub fn check_kind(&self, kind: &str) -> Verdict {
        if kind.len() > MAX_KIND_BYTES {
            return Verdict::Block(Reason::TooLong);
        }
        if kind.is_empty() {
            return Verdict::Block(Reason::Empty);
        }
        let bytes = kind.as_bytes();
        if !bytes[0].is_ascii_alphanumeric()
            || !bytes[bytes.len() - 1].is_ascii_alphanumeric()
            || !bytes.iter().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
            })
        {
            return Verdict::Block(Reason::InvalidKind);
        }
        self.check_content(kind)
    }

    fn check_content(&self, value: &str) -> Verdict {
        if self.sensitive.iter().any(|needle| value.contains(needle)) {
            return Verdict::Block(Reason::Sensitive);
        }
        if looks_like_credential(value) {
            return Verdict::Block(Reason::Credential);
        }
        // Conservative supersets also catch single-label domains, UNC paths,
        // and paths adjacent to punctuation or unsegmented Chinese prose.
        if value.contains('@') {
            return Verdict::Block(Reason::Address);
        }
        if value.contains(['/', '\\']) {
            return Verdict::Block(Reason::Path);
        }
        Verdict::Allow
    }
}

fn forbidden_control(c: char) -> bool {
    c.is_control()
        || matches!(c,
        '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

fn looks_like_credential(value: &str) -> bool {
    const MARKERS: &[&str] = &[
        "sk_live_",
        "sk_test_",
        "rk_live_",
        "hf_",
        "npm_",
        "pypi-",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "glpat-",
        "xoxb-",
        "xoxp-",
        "xoxa-",
        "xoxr-",
        "xoxs-",
        "aiza",
        "akia",
        "bearer ",
        "-----begin private key",
    ];
    let folded = value.to_ascii_lowercase();
    // Short markers embedded in words also occur in "disk-space" and "Asia".
    let short_prefix = ["sk-", "asia"].iter().any(|prefix| {
        folded.match_indices(prefix).any(|(start, _)| {
            let suffix = &folded[start + prefix.len()..];
            let standalone = !folded[..start].ends_with(|c: char| c.is_ascii_alphanumeric());
            (standalone
                && (*prefix == "sk-" || suffix.starts_with(|c: char| c.is_ascii_alphanumeric())))
                || suffix
                    .bytes()
                    .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                    .count()
                    >= 16
        })
    });
    short_prefix
        || MARKERS.iter().any(|marker| folded.contains(marker))
        || value
            .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_' | '+' | '/'))
            .any(diverse_run)
}

fn diverse_run(run: &str) -> bool {
    if run.len() < 32 {
        return false;
    }
    // The run alphabet is ASCII, so a bit per byte suffices.
    let distinct = run
        .bytes()
        .fold(0u128, |bits, b| bits | (1u128 << b))
        .count_ones();
    distinct >= 12 || (distinct >= 8 && run.bytes().all(|b| b.is_ascii_hexdigit()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    TopBrain,
    Mcp,
    Ipc,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Text,
    Kind,
}

/// Trusted resident boundary. Implement with a reviewed keyed digest and
/// protected key. Never return plaintext or log input. No production default.
pub trait KeyedHash {
    fn digest(&self, input: &[u8]) -> [u8; 32];
}

#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub struct AuditRecord {
    pub timestamp_ms: u64,
    pub channel: Channel,
    pub field: Field,
    pub verdict: Verdict,
    pub length_bytes: usize,
    pub digest: [u8; 32],
}

impl DisclosureGate<'_> {
    /// Compute verdict and metadata together so they refer to the same field.
    pub fn check_with_audit(
        &self,
        timestamp_ms: u64,
        channel: Channel,
        field: Field,
        value: &str,
        hash: &impl KeyedHash,
    ) -> AuditRecord {
        let verdict = match field {
            Field::Text => self.check_text(value),
            Field::Kind => self.check_kind(value),
        };
        AuditRecord {
            timestamp_ms,
            channel,
            field,
            verdict,
            length_bytes: value.len(),
            digest: hash.digest(value.as_bytes()),
        }
    }
}

/// Session-owned values. Cloning shares storage without copying the strings.
#[derive(Clone, Default)]
pub struct TaintSet(std::sync::Arc<[String]>);

thread_local! {
    // TopBrain::plan is synchronous and its request has no policy slot.
    static SCOPES: std::cell::RefCell<Vec<TaintSet>> = const { std::cell::RefCell::new(Vec::new()) };
}

impl TaintSet {
    pub fn new(values: Vec<String>) -> Self {
        Self(values.into())
    }

    /// True when an entry is empty after taint normalization (raw empty,
    /// whitespace-only, or only zero-width/BiDi characters): the explicit
    /// lockdown state. Callers must fail admission before
    /// snapshot/inference, not after.
    pub fn is_lockdown(&self) -> bool {
        self.0
            .iter()
            .any(|needle| normalize_taint(needle).is_empty())
    }

    /// Substring taint check for long text (answers) that `check_text`
    /// would reject on length alone. An empty entry matches everything.
    /// Matching is normalized (case-folded, zero-width/BiDi stripped,
    /// whitespace collapsed) so trivial respellings cannot evade it.
    /// This is defense-in-depth only; paraphrase defense is pre-inference
    /// exclusion plus taint-epoch invalidation in the resident.
    pub fn contains_taint(&self, text: &str) -> bool {
        if self.is_lockdown() {
            return true;
        }
        let folded = normalize_taint(text);
        self.0
            .iter()
            .any(|needle| folded.contains(&normalize_taint(needle)))
    }

    pub fn with_gate<R>(&self, check: impl FnOnce(&DisclosureGate<'_>) -> R) -> R {
        let values: Vec<_> = self.0.iter().map(String::as_str).collect();
        check(&DisclosureGate::new(&values))
    }

    /// Bind additional checks for the synchronous provider call, including
    /// adapter-owned fields. Nested calls cannot replace an outer scope.
    pub fn during_plan<R>(&self, plan: impl FnOnce() -> R) -> R {
        struct Restore;
        impl Drop for Restore {
            fn drop(&mut self) {
                SCOPES.with_borrow_mut(|stack| {
                    stack.pop();
                });
            }
        }
        SCOPES.with_borrow_mut(|stack| stack.push(self.clone()));
        let _restore = Restore;
        plan()
    }

    pub fn allows_plan(check: impl Fn(&DisclosureGate<'_>) -> bool) -> bool {
        Self::try_plan(|gate| check(gate).then_some(()).ok_or(())).is_ok()
    }

    /// Return the first refusal across all active scopes, in stack order.
    /// Even without a session scope, apply the default content rules.
    pub fn try_plan<E>(check: impl Fn(&DisclosureGate<'_>) -> Result<(), E>) -> Result<(), E> {
        SCOPES.with_borrow(|stack| {
            if stack.is_empty() {
                check(&DisclosureGate::new(&[]))
            } else {
                stack.iter().try_for_each(|scope| scope.with_gate(&check))
            }
        })
    }
}

/// Bind a projection to the policy under which it was built, without
/// extending the lifetime of any sensitive values.
pub struct PlanScope(Vec<std::sync::Weak<[String]>>);

impl PlanScope {
    pub fn current() -> Self {
        SCOPES.with_borrow(|stack| {
            Self(
                stack
                    .iter()
                    .map(|set| std::sync::Arc::downgrade(&set.0))
                    .collect(),
            )
        })
    }

    pub fn is_current(&self) -> bool {
        SCOPES.with_borrow(|stack| {
            self.0.len() == stack.len()
                && self
                    .0
                    .iter()
                    .zip(stack)
                    .all(|(saved, set)| saved.ptr_eq(&std::sync::Arc::downgrade(&set.0)))
        })
    }
}

fn normalize_taint(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for ch in text.chars() {
        if matches!(
            ch,
            '\u{00ad}'
                | '\u{034f}'
                | '\u{061c}'
                | '\u{200b}'..='\u{200f}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{feff}'
                | '\u{e0000}'..='\u{e007f}'
        ) {
            continue;
        }
        // Fold fullwidth ASCII so respelling cannot evade substring match.
        let ch = match ch {
            '\u{ff01}'..='\u{ff5e}' => char::from_u32(ch as u32 - 0xfee0).unwrap_or(ch),
            _ => ch,
        };
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.extend(ch.to_lowercase());
    }
    out
}

#[cfg(test)]
mod tests;
