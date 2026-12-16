use super::{ActivitySegment, AppTotal, Clock, MAX_SEGMENTS, Recorder, Timeline, clock, day_start};
use cyberspine_ipc::today::history::{
    HistoryBounds, HistoryQuery, HistoryReply, HistoryScope, HistorySnapshot, MAX_SUMMARY_APPS,
    valid_app,
};
use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
};

const DAY_MS: i64 = 86_400_000;

impl Timeline {
    pub(in crate::desktop_resident) fn activity_history(
        &self,
        query: &HistoryQuery,
    ) -> Option<HistoryReply> {
        self.0.try_lock().ok()?.history(clock()?, query)
    }
}

impl Recorder {
    fn history(&self, now: Clock, query: &HistoryQuery) -> Option<HistoryReply> {
        if self.failed || !query.valid() {
            return None;
        }
        let today = day_start(now)?;
        let day = match query {
            HistoryQuery::Summary { day_start_ms } => day_start_ms.unwrap_or(today),
            HistoryQuery::Page { day_start_ms, .. } => *day_start_ms,
        };
        let bounds = HistoryBounds {
            day_start_ms: day,
            // This is the recorder's last successfully applied deletion boundary.
            retained_from_day_start_ms: self.day,
        };
        if day < bounds.retained_from_day_start_ms {
            return Some(HistoryReply::OutsideRetention { bounds });
        }
        if day > today {
            return None;
        }
        let end = now.unix_ms.min(day.checked_add(DAY_MS)?);
        let previous = match query {
            HistoryQuery::Page { snapshot, .. } => snapshot.as_ref(),
            HistoryQuery::Summary { .. } => None,
        };
        // Freeze today at the last confirmed sample of an open span. Its
        // next checkpoint must not invalidate a page merely by catching up.
        let confirmed_end = self
            .active
            .as_ref()
            .map_or(end, |run| end.min(run.last.at.max(day)));
        let as_of_ms = previous.map_or(confirmed_end, |snapshot| snapshot.as_of_ms);
        if as_of_ms > end {
            return Some(HistoryReply::Changed { bounds });
        }

        let mut digest = DefaultHasher::new();
        (day, as_of_ms).hash(&mut digest);
        let (mut count, mut prior_end) = (0, None);
        let mut summary = Totals::default();
        let (mut total, mut segments) = (0, Vec::new());

        self.visit_range(day, as_of_ms, |segment| {
            count += 1;
            if count > MAX_SEGMENTS || !segment.app.as_deref().is_none_or(valid_app) {
                return Err(rusqlite::Error::InvalidQuery);
            }
            (&segment.app, segment.start_ms, segment.duration_ms).hash(&mut digest);
            let gap = prior_end
                .filter(|&prior| prior < segment.start_ms)
                .map(|prior| ActivitySegment {
                    app: None,
                    start_ms: prior,
                    duration_ms: segment.start_ms.abs_diff(prior),
                });
            prior_end = Some(segment.end_ms());
            match query {
                HistoryQuery::Summary { .. } => summary.add(&segment, gap.as_ref()),
                HistoryQuery::Page {
                    app,
                    scope,
                    offset,
                    limit,
                    ..
                } => {
                    let selected = match scope {
                        HistoryScope::Unassigned => gap,
                        HistoryScope::Locked => segment.app.is_none().then_some(segment),
                        HistoryScope::Active if segment.app.is_none() => None,
                        HistoryScope::Recorded | HistoryScope::Active => {
                            (app.is_none() || *app == segment.app).then_some(segment)
                        }
                    };
                    if let Some(segment) = selected {
                        if (*offset..*offset + *limit).contains(&total) {
                            segments.push(segment);
                        }
                        total += 1;
                    }
                }
            }
            Ok(())
        })
        .ok()?;
        let snapshot = HistorySnapshot {
            as_of_ms,
            revision: format!("{:016x}", digest.finish()),
        };
        if previous.is_some_and(|previous| *previous != snapshot) {
            return Some(HistoryReply::Changed { bounds });
        }
        if count == 0 {
            return Some(HistoryReply::NoRecords { bounds });
        }
        match query {
            HistoryQuery::Summary { .. } => Some(summary.finish(bounds, snapshot, count)),
            HistoryQuery::Page { offset, .. } => Some(HistoryReply::Page {
                bounds,
                snapshot,
                has_more: offset + segments.len() < total,
                segments,
                offset: *offset,
                total,
            }),
        }
    }
}

#[derive(Default)]
struct Totals {
    active_ms: u64,
    locked_ms: u64,
    unassigned_ms: u64,
    stretch_ms: u64,
    longest_active_ms: u64,
    apps: HashMap<String, u64>,
}

impl Totals {
    fn add(&mut self, segment: &ActivitySegment, gap: Option<&ActivitySegment>) {
        if let Some(gap) = gap {
            self.unassigned_ms += gap.duration_ms;
            self.stretch_ms = 0;
        }
        if let Some(app) = &segment.app {
            self.active_ms += segment.duration_ms;
            self.stretch_ms += segment.duration_ms;
            self.longest_active_ms = self.longest_active_ms.max(self.stretch_ms);
            *self.apps.entry(app.clone()).or_default() += segment.duration_ms;
        } else {
            self.locked_ms += segment.duration_ms;
            self.stretch_ms = 0;
        }
    }

    fn finish(
        self,
        bounds: HistoryBounds,
        snapshot: HistorySnapshot,
        count: usize,
    ) -> HistoryReply {
        let mut apps: Vec<_> = self
            .apps
            .into_iter()
            .map(|(app, duration_ms)| AppTotal { app, duration_ms })
            .collect();
        apps.sort_unstable_by(|left, right| {
            right
                .duration_ms
                .cmp(&left.duration_ms)
                .then_with(|| left.app.cmp(&right.app))
        });
        let more_apps = apps.len() > MAX_SUMMARY_APPS;
        apps.truncate(MAX_SUMMARY_APPS);
        HistoryReply::Summary {
            bounds,
            snapshot,
            recorded_segments: count,
            active_ms: self.active_ms,
            locked_ms: self.locked_ms,
            unassigned_ms: self.unassigned_ms,
            longest_active_ms: (self.active_ms > 0).then_some(self.longest_active_ms),
            apps,
            more_apps,
        }
    }
}

#[cfg(test)]
mod tests;
