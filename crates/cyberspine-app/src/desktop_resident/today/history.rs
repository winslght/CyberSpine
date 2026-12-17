use super::{Clock, Recorder, Timeline, clock, day_start, gaps::Gap};
use cyberspine_ipc::today::{
    AppTotal, MAX_RECENT_SEGMENTS,
    history::{
        ActivityRange, GapCategory, GapReason, GapTotals, HistoryBounds, HistoryQuery,
        HistoryReply, HistoryScope, HistorySegment, HistorySnapshot, MAX_HISTORY_SEGMENTS,
        MAX_SUMMARY_APPS, valid_app,
    },
};
use std::{
    collections::{BTreeSet, HashMap},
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
        if !query.valid() {
            return None;
        }
        let today = day_start(now)?;
        let range = match query {
            HistoryQuery::Summary { day_start_ms } => day_range(day_start_ms.unwrap_or(today))?,
            HistoryQuery::Recent => day_range(today)?,
            HistoryQuery::Page { day_start_ms, .. } => day_range(*day_start_ms)?,
            HistoryQuery::Range { range, .. } => *range,
            HistoryQuery::Locate { at_ms, .. } => {
                day_range(ActivityRange::beijing_day_start(*at_ms)?)?
            }
        };
        let bounds = HistoryBounds {
            day_start_ms: ActivityRange::beijing_day_start(range.start_ms)?,
            retained_from_day_start_ms: self.retained_from_ms(),
        };
        if range.end_ms <= bounds.retained_from_day_start_ms {
            return Some(HistoryReply::OutsideRetention { bounds });
        }
        let start = range.start_ms.max(bounds.retained_from_day_start_ms);
        // Freeze the live end at the last observation so the next tick does
        // not rewrite an unobserved tail of the snapshot being paged.
        let cutoff = self
            .gaps
            .last_sample()
            .unwrap_or(now.unix_ms)
            .min(now.unix_ms);
        let end = range.end_ms.min(cutoff).max(start);
        let page = query.page();
        let previous = match query {
            HistoryQuery::Locate { snapshot, .. } => Some(snapshot),
            _ => page.and_then(|(_, _, _, _, snapshot)| snapshot),
        };
        let as_of_ms = previous.map_or(end, |snapshot| snapshot.as_of_ms);
        if as_of_ms > end {
            return Some(HistoryReply::Changed { bounds });
        }
        let Some(window) = range.clip(start, as_of_ms) else {
            return Some(HistoryReply::NoRecords { bounds });
        };

        let mut digest = DefaultHasher::new();
        (range, as_of_ms).hash(&mut digest);
        let mut segments = self.classified_segments(window).ok()?;
        if segments.len() > MAX_HISTORY_SEGMENTS {
            return None;
        }
        for segment in &segments {
            if !segment.app.as_deref().is_none_or(valid_app) {
                return None;
            }
            (
                &segment.app,
                segment.start_ms,
                segment.duration_ms,
                segment.gap_reason,
            )
                .hash(&mut digest);
        }
        let snapshot = HistorySnapshot {
            as_of_ms,
            revision: format!("{:016x}", digest.finish()),
        };
        if previous.is_some_and(|previous| *previous != snapshot) {
            return Some(HistoryReply::Changed { bounds });
        }
        let (offset, limit) = if let HistoryQuery::Locate { at_ms, limit, .. } = query {
            // Classified segments are disjoint and sorted. At a transition,
            // the segment starting at the requested instant owns the hit.
            let index = segments.partition_point(|segment| segment.end_ms() <= *at_ms);
            if segments
                .get(index)
                .is_none_or(|segment| segment.start_ms > *at_ms)
            {
                return Some(HistoryReply::NoRecords { bounds });
            }
            (index / limit * limit, *limit)
        } else if matches!(query, HistoryQuery::Recent) {
            (
                segments.len().saturating_sub(MAX_RECENT_SEGMENTS),
                MAX_RECENT_SEGMENTS,
            )
        } else if let Some((app, scope, offset, limit, _)) = page {
            segments.retain(|segment| matches_scope(segment, scope, app));
            (offset, limit)
        } else {
            let mut summary = Totals::default();
            for segment in &segments {
                summary.add(segment);
            }
            return Some(summary.finish(bounds, snapshot));
        };
        let total = segments.len();
        Some(HistoryReply::Page {
            bounds,
            snapshot,
            has_more: offset + limit < total,
            segments: segments.into_iter().skip(offset).take(limit).collect(),
            offset,
            total,
        })
    }

    fn classified_segments(&self, window: ActivityRange) -> rusqlite::Result<Vec<HistorySegment>> {
        // Every in-retention instant gets a row, even with no observations.
        let mut candidates = vec![(0, HistorySegment::gap(window, GapReason::MissingEvidence))];
        self.visit_range(window.start_ms, window.end_ms, |segment| {
            if candidates.len() > MAX_HISTORY_SEGMENTS {
                return Err(rusqlite::Error::InvalidQuery);
            }
            candidates.push((3, HistorySegment::from(segment)));
            Ok(())
        })?;
        let mut gaps = self.gaps.in_range(&self.db, window)?;
        for (run, _) in &self.closed {
            let start = run.saved.map_or(run.start, |(_, end)| end);
            if let Some(range) = window.clip(start, run.last.at) {
                gaps.push(Gap {
                    range,
                    reason: GapReason::WritePending,
                });
            }
        }
        candidates.extend(
            gaps.into_iter()
                .map(|gap| (gap.priority(), HistorySegment::gap(gap.range, gap.reason))),
        );
        if candidates.len() > 2 * MAX_HISTORY_SEGMENTS {
            return Err(rusqlite::Error::InvalidQuery);
        }

        // Stored app/lock rows take precedence over gap evidence. Sweep the
        // endpoints once so overlapping checkpoints count each ms only once.
        let mut edges = Vec::with_capacity(2 * candidates.len());
        for (index, (priority, segment)) in candidates.iter().enumerate() {
            edges.push((segment.start_ms, true, (*priority, index)));
            edges.push((segment.end_ms(), false, (*priority, index)));
        }
        edges.sort_unstable();
        let mut active = BTreeSet::new();
        let mut result: Vec<HistorySegment> = Vec::new();
        let mut previous_at = edges.first().map_or(window.start_ms, |edge| edge.0);
        let mut previous_source = None;
        for (at, entering, key) in edges {
            if let Some(range) = window.clip(previous_at, at) {
                let top: Option<&(u8, usize)> = active.last();
                let segment = match top {
                    Some(&(_, index)) => {
                        let source = &candidates[index].1;
                        HistorySegment {
                            app: source.app.clone(),
                            gap_reason: source.gap_reason,
                            start_ms: range.start_ms,
                            duration_ms: range.end_ms.abs_diff(range.start_ms),
                        }
                    }
                    None => HistorySegment::gap(range, GapReason::MissingEvidence),
                };
                if let Some(previous) = result.last_mut()
                    && previous.end_ms() == segment.start_ms
                    && previous.app == segment.app
                    && previous.gap_reason == segment.gap_reason
                    && (segment.app.is_none() || previous_source == top.copied())
                {
                    previous.duration_ms += segment.duration_ms;
                } else {
                    result.push(segment);
                }
                previous_source = top.copied();
            }
            if entering {
                active.insert(key);
            } else {
                active.remove(&key);
            }
            previous_at = at;
        }
        Ok(result)
    }
}

fn day_range(day: i64) -> Option<ActivityRange> {
    Some(ActivityRange {
        start_ms: day,
        end_ms: day.checked_add(DAY_MS)?,
    })
}

fn matches_scope(segment: &HistorySegment, scope: HistoryScope, app: Option<&str>) -> bool {
    let reason = segment.gap_reason;
    match scope {
        HistoryScope::Timeline => true,
        HistoryScope::Recorded => {
            (reason.is_none() || reason == Some(GapReason::Locked))
                && app.is_none_or(|app| segment.app.as_deref() == Some(app))
        }
        HistoryScope::Active => segment
            .app
            .as_deref()
            .is_some_and(|name| app.is_none_or(|app| app == name)),
        HistoryScope::Locked => reason == Some(GapReason::Locked),
        HistoryScope::Unassigned => reason.is_some_and(|reason| reason != GapReason::Locked),
        HistoryScope::NotRunning => {
            reason.is_some_and(|reason| reason.category() == GapCategory::NotRunning)
        }
        HistoryScope::Discarded => {
            reason.is_some_and(|reason| reason.category() == GapCategory::Discarded)
        }
        HistoryScope::CollectionError => {
            reason.is_some_and(|reason| reason.category() == GapCategory::CollectionError)
        }
        HistoryScope::Unknown => {
            reason.is_some_and(|reason| reason.category() == GapCategory::Unknown)
        }
    }
}

#[derive(Default)]
struct Totals {
    recorded_segments: usize,
    active_ms: u64,
    locked_ms: u64,
    unassigned_ms: u64,
    gaps: GapTotals,
    stretch_ms: u64,
    longest_active_ms: u64,
    apps: HashMap<String, u64>,
}

impl Totals {
    fn add(&mut self, segment: &HistorySegment) {
        if let Some(app) = &segment.app {
            self.recorded_segments += 1;
            self.active_ms += segment.duration_ms;
            self.stretch_ms += segment.duration_ms;
            self.longest_active_ms = self.longest_active_ms.max(self.stretch_ms);
            *self.apps.entry(app.clone()).or_default() += segment.duration_ms;
        } else if let Some(reason) = segment.gap_reason {
            self.gaps.add(reason, segment.duration_ms);
            if reason == GapReason::Locked {
                self.recorded_segments += 1;
                self.locked_ms += segment.duration_ms;
            } else {
                self.unassigned_ms += segment.duration_ms;
            }
            self.stretch_ms = 0;
        }
    }

    fn finish(self, bounds: HistoryBounds, snapshot: HistorySnapshot) -> HistoryReply {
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
            recorded_segments: self.recorded_segments,
            active_ms: self.active_ms,
            locked_ms: self.locked_ms,
            unassigned_ms: self.unassigned_ms,
            gaps: self.gaps,
            longest_active_ms: (self.active_ms > 0).then_some(self.longest_active_ms),
            apps,
            more_apps,
        }
    }
}

#[cfg(test)]
mod tests;
