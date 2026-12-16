use cyberspine_agent::resident::Clock;
use cyberspine_ipc::today::{TodayActivityProvider, history::valid_app, summary_duration};
use cyberspine_topbrain::dialogue::codex::AppUsageQuery;
use jiff::{Timestamp, civil::DateTime, tz::offset};
use std::ops::Range;

use super::beijing_day_start;

const NO_RECORDS: &str = "这段时间没有该应用的前台使用记录。";
const UNAVAILABLE: &str = "暂时查不到活动记录。";

pub(super) fn beijing_datetime(unix_ms: i64) -> Option<DateTime> {
    Some(offset(8).to_datetime(Timestamp::from_millisecond(unix_ms).ok()?))
}

fn parse_beijing_datetime(text: &str) -> Option<i64> {
    // Accept whole minutes or seconds with no implicit offset or date rollover.
    if !matches!(text.len(), 16 | 19)
        || !text.bytes().enumerate().all(|(index, byte)| match index {
            4 | 7 => byte == b'-',
            10 => byte == b'T',
            13 | 16 => byte == b':',
            _ => byte.is_ascii_digit(),
        })
        || (text.len() == 19 && &text[17..] > "59")
    {
        return None;
    }
    let local = text.parse::<DateTime>().ok()?;
    Some(offset(8).to_timestamp(local).ok()?.as_millisecond())
}

fn requested_range(query: &AppUsageQuery, now: Clock) -> Option<Range<i64>> {
    match &query.range {
        Some((start, end)) => {
            let start = parse_beijing_datetime(start)?;
            let end = parse_beijing_datetime(end)?;
            (start < end).then_some(start..end)
        }
        None => {
            let start = i64::try_from(beijing_day_start(now)?.unix_minute() * 60_000).ok()?;
            Some(start..now.unix_ms)
        }
    }
}

pub(super) fn query(
    query: &AppUsageQuery,
    overview: &dyn TodayActivityProvider,
    now: Clock,
) -> String {
    let app = query.app.trim();
    if !valid_app(app) || app.eq_ignore_ascii_case(".exe") {
        return "请提供应用名，例如 Chrome 或 chrome.exe。".into();
    }
    let Some(requested) = requested_range(query, now) else {
        return "起止时间无效。请同时提供两个北京时间，格式为 YYYY-MM-DDTHH:MM:SS，结束要晚于开始。".into();
    };
    let (Some(start), Some(end)) = (
        beijing_datetime(requested.start),
        beijing_datetime(requested.end),
    ) else {
        return UNAVAILABLE.into();
    };
    let heading = format!("{app} · 北京时间 {start} 至 {end}（含起点，不含终点）");
    let end = requested.end.min(now.unix_ms);
    if requested.start >= end {
        let status = if query.range.is_none() {
            NO_RECORDS
        } else {
            "查询的时段尚未发生。"
        };
        return format!("{heading}。{status}");
    }
    let Some(usage) = overview.recorded_app_usage(app, requested.start..end) else {
        return format!("{heading}。{UNAVAILABLE}");
    };
    if usage.retained_from_ms >= end {
        return format!("{heading}。该时段已超出活动记录保留范围，查不到记录。");
    }
    let observed_start = requested.start.max(usage.retained_from_ms);
    let mut text = if observed_start != requested.start || end != requested.end {
        let (Some(from), Some(until)) = (beijing_datetime(observed_start), beijing_datetime(end))
        else {
            return UNAVAILABLE.into();
        };
        format!("{heading}。实际查询范围为北京时间 {from} 至 {until}。")
    } else {
        format!("{heading}。")
    };
    if usage.segments == 0 {
        text.push_str(NO_RECORDS);
    } else {
        let duration = if usage.duration_ms < 1_000 {
            "不到 1 秒".into()
        } else {
            summary_duration(usage.duration_ms)
        };
        text.push_str(&format!(
            "记录到的前台用时 {duration}（{} 毫秒），共 {} 段。",
            usage.duration_ms, usage.segments,
        ));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use cyberspine_ipc::today::{RecordedAppUsage, TodayActivity};

    const DAY: i64 = 144_000_000;

    struct Usage(Option<(u64, usize)>);

    impl TodayActivityProvider for Usage {
        fn today_activity(&self) -> Option<TodayActivity> {
            unreachable!()
        }

        fn recorded_app_usage(&self, app: &str, range: Range<i64>) -> Option<RecordedAppUsage> {
            assert_eq!(app, "Chrome");
            assert!(range.end <= DAY + 90_000);
            let (duration_ms, segments) = self.0?;
            Some(RecordedAppUsage {
                retained_from_ms: DAY,
                duration_ms,
                segments,
            })
        }
    }

    fn now() -> Clock {
        Clock {
            unix_ms: DAY + 90_000,
            offset_minutes_east: -300,
        }
    }

    #[test]
    fn resolves_beijing_ranges_and_rejects_invalid_dates_and_offsets() {
        let mut args = AppUsageQuery {
            app: "Chrome".into(),
            range: None,
        };
        assert_eq!(requested_range(&args, now()), Some(DAY..DAY + 90_000));
        args.range = Some(("1970-01-02T23:59".into(), "1970-01-03T00:02:00".into()));
        assert_eq!(
            requested_range(&args, now()),
            Some(DAY - 60_000..DAY + 120_000)
        );
        for text in [
            "2026-02-29T12:00",
            "2026-12-16T12:00Z",
            "2026-12-16T12:00+08:00",
            "2026-12-16T24:00",
            "2026-12-16T12:00:60",
        ] {
            assert_eq!(parse_beijing_datetime(text), None, "{text}");
        }
        args.range = Some(("1970-01-03T00:02".into(), "1970-01-03T00:01".into()));
        assert_eq!(requested_range(&args, now()), None);
    }

    #[test]
    fn distinguishes_records_from_empty_unavailable_and_partial_retention() {
        let mut args = AppUsageQuery {
            app: "Chrome".into(),
            range: None,
        };
        let answer = query(&args, &Usage(Some((75_000, 2))), now());
        assert!(answer.contains("1970-01-03T00:00:00 至 1970-01-03T00:01:30"));
        assert!(answer.contains("1分15秒（75000 毫秒），共 2 段"));
        assert!(query(&args, &Usage(Some((0, 0))), now()).contains(NO_RECORDS));
        assert!(query(&args, &Usage(None), now()).contains(UNAVAILABLE));

        args.range = Some(("1970-01-02T23:59".into(), "1970-01-03T00:02".into()));
        let answer = query(&args, &Usage(Some((75_000, 2))), now());
        assert!(
            answer.contains("实际查询范围为北京时间 1970-01-03T00:00:00 至 1970-01-03T00:01:30")
        );
        args.range = Some(("1970-01-02T23:59".into(), "1970-01-03T00:00".into()));
        assert!(query(&args, &Usage(Some((0, 0))), now()).contains("超出活动记录保留范围"));
    }
}
