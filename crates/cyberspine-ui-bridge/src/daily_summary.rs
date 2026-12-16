use cyberspine_ipc::today::{
    ActivitySegment,
    summary::{DailySummary, Evidence, Row, SummaryState},
};
use serde::Serialize;

const EVIDENCE_LIMIT: usize = 24;
const ROWS: [Row; 4] = [Row::Focus, Row::Active, Row::Interruptions, Row::Away];

// Reuse the resident's timeline and indexes, so even overlapping interruption
// groups never duplicate records in the payload.
#[derive(Serialize)]
pub(crate) struct CompleteReply {
    version: u32,
    kind: Option<&'static str>,
    summary: Option<DailySummary>,
}

impl CompleteReply {
    pub(crate) fn new(summary: Option<DailySummary>) -> Self {
        Self {
            version: 2,
            kind: summary.as_ref().map(|summary| match summary.state() {
                SummaryState::Empty => "empty",
                SummaryState::Short => "short",
                SummaryState::Ready => match summary.suggestion() {
                    Some((_, Row::Focus)) => "same_app",
                    Some(_) => "longest",
                    None => "ready",
                },
            }),
            summary,
        }
    }
}

#[cfg(windows)]
pub(crate) struct Reply {
    summary: Option<DailySummary>,
    capacity: usize,
}

#[cfg(windows)]
impl Reply {
    pub(crate) fn new(summary: Option<DailySummary>, capacity: usize) -> Self {
        Self { summary, capacity }
    }
}

#[cfg(windows)]
impl Serialize for Reply {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        Projection::new(self.summary.as_ref(), self.capacity)
            .map_err(serde::ser::Error::custom)?
            .serialize(serializer)
    }
}

#[derive(Serialize)]
struct Projection<'a> {
    version: u32,
    summary: Option<Snapshot<'a>>,
}

#[derive(Serialize)]
struct Snapshot<'a> {
    captured_at_ms: i64,
    state: &'static str,
    active_ms: u64,
    away_ms: u64,
    conclusion: Option<&'static str>,
    focus: EvidenceList<'a>,
    active: EvidenceList<'a>,
    interruptions: EvidenceList<'a>,
    away: EvidenceList<'a>,
}

#[derive(Serialize)]
struct EvidenceList<'a> {
    total: usize,
    groups: Vec<&'a [ActivitySegment]>,
}

impl<'a> Projection<'a> {
    fn new(summary: Option<&'a DailySummary>, max_bytes: usize) -> serde_json::Result<Self> {
        let mut reply = Self {
            version: 1,
            summary: summary.map(Snapshot::header),
        };
        let mut remaining = max_bytes.saturating_sub(serde_json::to_vec(&reply)?.len());
        if let (Some(source), Some(snapshot)) = (summary, &mut reply.summary) {
            let mut rows: Vec<_> = ROWS
                .into_iter()
                .zip(snapshot.lists_mut())
                .map(|(row, list)| {
                    // Activity, locks and interruptions are already newest first.
                    (Some(source.evidence(row).take(EVIDENCE_LIMIT)), list)
                })
                .collect();

            // Keep each list a prefix of the source order. Round robin gives each
            // conclusion a chance to retain evidence when the day is busy.
            for _ in 0..EVIDENCE_LIMIT {
                for (pending, list) in &mut rows {
                    let Some(item) = pending.as_mut().and_then(Iterator::next) else {
                        continue;
                    };
                    let group = match item {
                        Evidence::Segment(segment) => std::slice::from_ref(segment),
                        Evidence::Interruption(segments) => segments,
                    };
                    // The empty array brackets are included in the header size.
                    let bytes =
                        serde_json::to_vec(group)?.len() + usize::from(!list.groups.is_empty());
                    if bytes <= remaining {
                        remaining -= bytes;
                        list.groups.push(group);
                    } else {
                        *pending = None;
                    }
                }
            }
        }
        Ok(reply)
    }
}

impl<'a> Snapshot<'a> {
    fn header(summary: &DailySummary) -> Self {
        let [focus, active, interruptions, away] = ROWS.map(|row| EvidenceList {
            total: summary.evidence(row).count(),
            groups: Vec::new(),
        });
        Self {
            captured_at_ms: summary.captured_at_ms(),
            state: match summary.state() {
                SummaryState::Empty => "empty",
                SummaryState::Short => "short",
                SummaryState::Ready => "ready",
            },
            active_ms: summary.active_ms(),
            away_ms: summary.away_ms(),
            conclusion: summary.suggestion().map(|(_, row)| match row {
                Row::Focus => "same_app",
                _ => "longest",
            }),
            focus,
            active,
            interruptions,
            away,
        }
    }

    fn lists_mut(&mut self) -> [&mut EvidenceList<'a>; 4] {
        [
            &mut self.focus,
            &mut self.active,
            &mut self.interruptions,
            &mut self.away,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const MAX_BYTES: usize = 64 * 1024;
    const MINUTE: i64 = 60_000;
    const START: i64 = 57_600_000; // Beijing midnight.

    fn span(app: Option<&str>, start_minute: i64, duration_minutes: i64) -> ActivitySegment {
        ActivitySegment {
            app: app.map(str::to_owned),
            start_ms: START + start_minute * MINUTE,
            duration_ms: (duration_minutes * MINUTE) as u64,
        }
    }

    fn encode(summary: Option<&DailySummary>, capacity: usize) -> serde_json::Result<Vec<u8>> {
        serde_json::to_vec(&Projection::new(summary, capacity)?)
    }

    fn read(summary: &DailySummary, capacity: usize) -> Value {
        let bytes = encode(Some(summary), capacity).unwrap();
        assert!(bytes.len() <= capacity);
        let reply: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(reply["version"], 1);
        reply["summary"].clone()
    }

    #[test]
    fn unavailable_empty_short_and_ready_are_distinct() {
        let reply: Value = serde_json::from_slice(&encode(None, MAX_BYTES).unwrap()).unwrap();
        assert_eq!(reply, json!({"version": 1, "summary": null}));

        let empty = DailySummary::from_segments(START, vec![]);
        let lock_only = DailySummary::from_segments(START + MINUTE, vec![span(None, 0, 1)]);
        let short = read(&lock_only, MAX_BYTES);
        assert_eq!(read(&empty, MAX_BYTES)["state"], "empty");
        assert_eq!(short["state"], "short");
        assert_eq!(short["active_ms"], 0);
        assert_eq!(short["away_ms"], MINUTE);
        assert_eq!(short["away"]["total"], 1);
        assert_eq!(short["away"]["groups"], json!([[span(None, 0, 1)]]));

        let ready = DailySummary::from_segments(
            START + 71 * MINUTE,
            vec![
                span(Some("Editor.exe"), 0, 30),
                span(None, 30, 2),
                span(None, 32, 1),
                span(Some("Browser.exe"), 33, 38),
            ],
        );
        let dto = read(&ready, MAX_BYTES);
        assert_eq!(dto["state"], "ready");
        assert_eq!(dto["captured_at_ms"], START + 71 * MINUTE);
        assert_eq!(dto["active_ms"], ready.active_ms());
        assert_eq!(dto["away_ms"], ready.away_ms());
        assert_eq!(dto["conclusion"], "longest");
        for (name, row) in [
            ("focus", Row::Focus),
            ("active", Row::Active),
            ("interruptions", Row::Interruptions),
            ("away", Row::Away),
        ] {
            let expected: Vec<_> = ready
                .evidence(row)
                .map(|item| match item {
                    Evidence::Segment(segment) => std::slice::from_ref(segment),
                    Evidence::Interruption(segments) => segments,
                })
                .collect();
            assert_eq!(
                dto[name],
                json!({"total": expected.len(), "groups": expected})
            );
        }
    }

    #[test]
    fn caps_each_row_at_24_newest_groups_without_changing_full_totals() {
        let app = "Editor.exe";
        let make_segments = || {
            (0..30)
                .flat_map(|i| [span(Some(app), i * 3, 2), span(None, i * 3 + 2, 1)])
                .collect::<Vec<_>>()
        };
        let segments = make_segments();
        let summary = DailySummary::from_segments(START + 90 * MINUTE, make_segments());
        let dto = read(&summary, MAX_BYTES);
        assert_eq!(dto["active_ms"], 60 * MINUTE);
        assert_eq!(dto["away_ms"], 30 * MINUTE);
        for (name, total, last) in [("active", 30, 58), ("away", 30, 59)] {
            let list = &dto[name];
            assert_eq!(list["total"], total);
            let expected: Vec<_> = (0..24).map(|i| [&segments[last - i * 2]]).collect();
            assert_eq!(list["groups"], json!(expected));
        }
        let list = &dto["interruptions"];
        assert_eq!(list["total"], 29);
        let expected: Vec<_> = (0..24)
            .map(|i| &segments[56 - i * 2..=58 - i * 2])
            .collect();
        assert_eq!(list["groups"], json!(expected));
    }

    #[test]
    fn escaped_utf8_fits_byte_budget_and_never_splits_an_interruption() {
        let app = "长\\\"\t名".repeat(120);
        let segments: Vec<_> = (0..24)
            .flat_map(|i| [span(Some(&app), i * 3, 2), span(None, i * 3 + 2, 1)])
            .collect();
        let summary = DailySummary::from_segments(START + 72 * MINUTE, segments);
        let wide = read(&summary, MAX_BYTES);
        let groups = wide["interruptions"]["groups"].as_array().unwrap();
        assert!(groups.len() < 23 && !groups.is_empty());
        for (group, expected) in groups.iter().zip(summary.evidence(Row::Interruptions)) {
            let Evidence::Interruption(segments) = expected else {
                panic!()
            };
            assert_eq!(*group, json!(segments));
        }
        let header_bytes = encode(Some(&summary), 0).unwrap().len();
        let first_active = summary.evidence(Row::Active).next().unwrap();
        let Evidence::Segment(segment) = first_active else {
            panic!()
        };
        let first_bytes = serde_json::to_vec(&[segment]).unwrap().len();
        let without = read(&summary, header_bytes + first_bytes - 1);
        let with = read(&summary, header_bytes + first_bytes);
        assert_eq!(without["active"]["groups"], json!([]));
        assert_eq!(with["active"]["groups"], json!([[segment]]));
        for dto in [wide, without, with] {
            assert_eq!(dto["active_ms"], 48 * MINUTE);
            assert_eq!(dto["interruptions"]["total"], 23);
        }
    }

    #[test]
    fn complete_reply_keeps_all_records_past_both_preview_limits() {
        const CYCLES: i64 = 48;
        let app = "长\\\"\t名".repeat(120);
        let segments: Vec<_> = (0..CYCLES)
            .flat_map(|i| [span(Some(&app), i * 3, 2), span(None, i * 3 + 2, 1)])
            .collect();
        let expected_segments = json!(segments);
        let summary = DailySummary::from_segments(START + CYCLES * 3 * MINUTE, segments);
        let preview = read(&summary, MAX_BYTES);
        assert!(preview["interruptions"]["groups"].as_array().unwrap().len() < 24);
        assert_eq!(preview["away"]["groups"].as_array().unwrap().len(), 24);

        let bytes = serde_json::to_vec(&CompleteReply::new(Some(summary))).unwrap();
        assert!(bytes.len() > MAX_BYTES);
        assert!(bytes.len() <= cyberspine_ipc::today::summary::MAX_REPLY);
        let reply: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(reply["version"], 2);
        assert_eq!(reply["kind"], "ready");
        let full = &reply["summary"];
        assert_eq!(full["active_ms"], CYCLES * 2 * MINUTE);
        assert_eq!(full["away_ms"], CYCLES * MINUTE);
        assert_eq!(full["segments"], expected_segments);
        assert_eq!(
            full["interruptions"],
            json!(
                (0..CYCLES - 1)
                    .map(|i| [2 * i, 2 * i + 2])
                    .collect::<Vec<_>>()
            )
        );
        // The bridge can forward any summary that fits the existing IPC frame.
        let ipc = json!({"version": 1, "result": {"daily_activity_summary": full}});
        assert!(bytes.len() <= serde_json::to_vec(&ipc).unwrap().len());
    }

    #[test]
    fn same_app_conclusion_points_to_all_three_ranked_spans() {
        let summary = DailySummary::from_segments(
            START + 85 * MINUTE,
            vec![
                span(Some("Editor.exe"), 0, 25),
                span(Some("Editor.exe"), 26, 31),
                span(Some("Editor.exe"), 58, 27),
            ],
        );
        let dto = read(&summary, MAX_BYTES);
        assert_eq!(dto["conclusion"], "same_app");
        assert_eq!(
            dto["focus"]["groups"],
            json!([
                [span(Some("Editor.exe"), 26, 31)],
                [span(Some("Editor.exe"), 58, 27)],
                [span(Some("Editor.exe"), 0, 25)],
            ])
        );
        let full = serde_json::to_value(CompleteReply::new(Some(summary))).unwrap();
        assert_eq!(full["kind"], "same_app");
        assert_eq!(full["summary"]["focus"], json!([1, 2, 0]));
    }
}
