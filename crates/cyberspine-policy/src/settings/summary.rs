//! A complete settings review built from the same canonical bytes as the
//! resident consent proof. Never render unvalidated import text.

use super::Settings;
use sha2::{Digest, Sha256};
use std::fmt::Write;

/// Immutable projection. Both outputs are constructed together so the caller
/// cannot pair one snapshot's display with another snapshot's digest.
pub struct SettingsSummary {
    text: String,
    digest: [u8; 32],
}

impl SettingsSummary {
    pub fn new(settings: &Settings) -> Self {
        let export = settings.export();
        let digest = Sha256::digest(export.as_bytes()).into();
        let mut text = String::new();
        // Include every row, even when the schema gains a new field.
        for line in export.lines() {
            let (key, value) = line.split_once('=').expect("canonical settings row");
            let label = key.replace('_', " ");
            match key {
                "schema_version" => {
                    let basis = match value {
                        "1" => "UTC",
                        "3" => "local time",
                        _ => "unknown",
                    };
                    writeln!(text, "Settings version {value} (quiet hours in {basis})").unwrap();
                }
                "quiet_start_minute" | "quiet_end_minute" => {
                    let minute: u32 = value.parse().expect("validated minute");
                    let endpoint = if key == "quiet_start_minute" {
                        "start"
                    } else {
                        "end"
                    };
                    writeln!(
                        text,
                        "Quiet hours {endpoint} at {:02}:{:02}",
                        minute / 60,
                        minute % 60
                    )
                    .unwrap();
                }
                _ => {
                    let display = match value {
                        "true" => "enabled",
                        "false" => "disabled",
                        _ => value,
                    };
                    writeln!(text, "{label} = {display}").unwrap();
                }
            }
        }
        Self { text, digest }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn digest(&self) -> [u8; 32] {
        self.digest
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Consent;

    fn project(input: &str) -> SettingsSummary {
        let settings = Settings::default()
            .import(input, Consent::Explicit)
            .unwrap();
        let summary = SettingsSummary::new(&settings);
        let expected: [u8; 32] = Sha256::digest(settings.export().as_bytes()).into();
        assert_eq!(summary.digest(), expected);
        summary
    }

    #[test]
    fn canonical_order_and_values_determine_the_display() {
        let export = Settings::default().export();
        let reordered = export
            .lines()
            .rev()
            .collect::<Vec<_>>()
            .join("\r\n")
            .replace("timeout_ms=2000", "timeout_ms=02000");
        let a = project(&export);
        let b = project(&reordered);
        assert_eq!(a.digest(), b.digest());
        assert_eq!(a.text(), b.text());
        assert!(a.text().contains("quiet hours in local time"));
        assert!(a.text().contains("Quiet hours start at 22:00"));
        assert!(a.text().contains("Quiet hours end at 07:00"));
    }

    #[test]
    fn every_canonical_field_changes_its_visible_row_and_proof_digest() {
        // Leave room to widen the token limit as well.
        let export = Settings::default()
            .export()
            .replace("per_call=64", "per_call=32");
        let baseline = project(&export);
        assert_eq!(baseline.text().lines().count(), export.lines().count());
        for (index, row) in export.lines().enumerate() {
            let (key, value) = row.split_once('=').unwrap();
            let replacement = match (key, value) {
                (_, "false") => "true",
                ("schema_version", _) => "1",
                ("quiet_start_minute", _) => "1321",
                ("quiet_end_minute", _) => "419",
                ("inferences_per_minute", _) => "1",
                ("generated_tokens_per_call", _) => "33",
                ("timeout_ms", _) => "2001",
                _ => panic!("add mutation for {key}"),
            };
            let mut modified = export.replacen(row, &format!("{key}={replacement}"), 1);
            if key == "schema_version" {
                modified = modified.replace("unlock_suggestion=false\n", "");
            }
            let changed = project(&modified);
            assert_ne!(baseline.digest(), changed.digest(), "{key}");
            assert_ne!(
                baseline.text().lines().nth(index),
                changed.text().lines().nth(index),
                "{key}"
            );
        }
    }
}
