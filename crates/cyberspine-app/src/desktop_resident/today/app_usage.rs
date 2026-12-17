use super::{Recorder, Timeline};
use cyberspine_ipc::today::RecordedAppUsage;
use std::ops::Range;

impl Timeline {
    pub(in crate::desktop_resident) fn recorded_app_usage(
        &self,
        app: &str,
        range: Range<i64>,
    ) -> Option<RecordedAppUsage> {
        self.0.try_lock().ok()?.app_usage(app, range)
    }
}

impl Recorder {
    fn app_usage(&self, app: &str, range: Range<i64>) -> Option<RecordedAppUsage> {
        if self.failed || range.start > range.end {
            return None;
        }
        let mut usage = RecordedAppUsage {
            retained_from_ms: self.retained_from_ms(),
            first_retained_span_ms: None,
            coverage_ms: None,
            covered_ms: 0,
            duration_ms: 0,
            segments: 0,
        };
        let start = range.start.max(usage.retained_from_ms);
        let disk_first: Option<i64> = self
            .db
            .query_row(
                "SELECT MIN(start_ms) FROM segments WHERE end_ms > ?1 AND end_ms > start_ms",
                [usage.retained_from_ms],
                |row| row.get(0),
            )
            .ok()?;
        let live_first = self
            .active
            .as_ref()
            .filter(|run| run.keep() && run.last.at > usage.retained_from_ms)
            .map(|run| run.start);
        usage.first_retained_span_ms = disk_first
            .into_iter()
            .chain(live_first)
            .min()
            .map(|first| first.max(usage.retained_from_ms));

        if start < range.end {
            let app = without_exe(app);
            self.visit_range(start, range.end, |segment| {
                let end = segment.end_ms();
                usage.coverage_ms.get_or_insert(segment.start_ms..end).end = end;
                usage.covered_ms += segment.duration_ms;
                if segment
                    .app
                    .as_deref()
                    .is_some_and(|name| without_exe(name).eq_ignore_ascii_case(app))
                {
                    usage.duration_ms += segment.duration_ms;
                    usage.segments += 1;
                }
                Ok(())
            })
            .ok()?;
        }
        Some(usage)
    }
}

fn without_exe(app: &str) -> &str {
    let (name, ext) = app.rsplit_once('.').unwrap_or((app, ""));
    if ext.eq_ignore_ascii_case("exe") {
        name
    } else {
        app
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop_resident::{
        tests::Scratch,
        today::{Clock, FILE_NAME, Reading},
    };
    use cyberspine_ipc::ControlRevision;
    use rusqlite::params;

    fn at(ms: i64) -> Clock {
        Clock {
            unix_ms: 144_000_000 + ms,
            offset_minutes_east: 0,
        }
    }

    #[test]
    fn totals_clip_recorded_spans_and_count_the_confirmed_live_span_once() {
        let scratch = Scratch::new();
        let mut recorder = Recorder::open(&scratch.0.join(FILE_NAME), at(0)).unwrap();
        for (app, start, end) in [
            (Some("chrome.exe"), -2_000, 8_000),
            (Some("CHROME.EXE"), 7_000, 11_000),
            (Some("ChromeBeta.exe"), 11_000, 16_000),
            (None, 16_000, 19_000),
        ] {
            recorder
                .db
                .execute(
                    "INSERT INTO segments(app, start_ms, end_ms) VALUES (?1, ?2, ?3)",
                    params![app, at(start).unix_ms, at(end).unix_ms],
                )
                .unwrap();
        }
        let revision = ControlRevision::new_instance().unwrap();
        for ms in (20_000..=27_000).step_by(1_000) {
            recorder.observe(at(ms), ms, revision, Some(Reading::App("Chrome.exe")));
        }
        let usage = |app, start, end| recorder.app_usage(app, at(start).unix_ms..at(end).unix_ms);
        assert_eq!(
            usage("Chrome", 2_000, 28_000),
            Some(RecordedAppUsage {
                retained_from_ms: at(-86_400_000).unix_ms,
                first_retained_span_ms: Some(at(-2_000).unix_ms),
                coverage_ms: Some(at(2_000).unix_ms..at(27_000).unix_ms),
                covered_ms: 24_000,
                duration_ms: 16_000,
                segments: 3,
            })
        );
        assert_eq!(
            usage("chrome.EXE", 8_000, 9_000).unwrap().duration_ms,
            1_000
        );
        assert_eq!(usage("Chrome", 11_000, 20_000).unwrap().segments, 0);
        assert_eq!(usage("Chrome", -5_000, 0).unwrap().duration_ms, 2_000);
        assert_eq!(usage("Chrome", -5_000, 1_000).unwrap().duration_ms, 3_000);
        assert_eq!(usage("Missing", 0, 28_000).unwrap().segments, 0);
        recorder.failed = true;
        assert_eq!(
            recorder.app_usage("Chrome", at(0).unix_ms..at(1).unix_ms),
            None
        );
    }
}
