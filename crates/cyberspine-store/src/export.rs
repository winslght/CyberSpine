use super::{PrivacyLevel, Store, StoreError, TimestampMs};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SummaryCategory {
    Event,
    PrivateMarker,
    Current,
    Audit,
}

/// Inclusive extrema. Current references overlap events. Audit has no privacy label.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SummaryRow {
    pub category: SummaryCategory,
    pub label: Option<PrivacyLevel>,
    pub count: i64,
    pub first_ms: TimestampMs,
    pub last_ms: TimestampMs,
}

impl Store {
    /// One snapshot of nonempty groups. No free-form text crosses this boundary.
    pub fn export_summary(&self) -> Result<Vec<SummaryRow>, StoreError> {
        let tx = self.connection.unchecked_transaction()?;
        Self::check_retention_metadata(&tx)?;
        let mut summary = Vec::new();
        {
            let mut stmt = tx.prepare(
                "SELECT category, privacy, count(*), min(t), max(t) FROM (
                    SELECT marker AS category, privacy, observed_at_ms AS t FROM retained_records
                    UNION ALL
                    SELECT 2, e.privacy, e.observed_at_ms FROM current_state s JOIN events e ON e.id=s.event_id
                    UNION ALL
                    SELECT 3, NULL, created_at_ms FROM audit
                ) GROUP BY category, privacy ORDER BY category, privacy"
            )?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let category = match row.get::<_, i64>(0)? {
                    0 => SummaryCategory::Event,
                    1 => SummaryCategory::PrivateMarker,
                    2 => SummaryCategory::Current,
                    3 => SummaryCategory::Audit,
                    _ => return Err(StoreError::Invalid("invalid summary category".into())),
                };
                let label = match row.get::<_, Option<String>>(1)?.as_deref() {
                    Some("public") => Some(PrivacyLevel::Public),
                    Some("internal") => Some(PrivacyLevel::Internal),
                    Some("sensitive") => Some(PrivacyLevel::Sensitive),
                    Some("restricted") => Some(PrivacyLevel::Restricted),
                    None if category == SummaryCategory::Audit => None,
                    _ => return Err(StoreError::Invalid("invalid summary label".into())),
                };
                summary.push(SummaryRow {
                    category,
                    label,
                    count: row.get(2)?,
                    first_ms: row.get(3)?,
                    last_ms: row.get(4)?,
                });
            }
        }
        tx.commit()?;
        Ok(summary)
    }
}
