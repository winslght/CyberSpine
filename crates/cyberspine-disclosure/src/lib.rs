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

#[cfg(test)]
mod tests;
