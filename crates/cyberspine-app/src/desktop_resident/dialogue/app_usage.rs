use cyberspine_agent::resident::Clock;
use cyberspine_ipc::today::{RecordedAppUsage, TodayActivityProvider, history::valid_app};
use cyberspine_topbrain::dialogue::{codex::AppUsageQuery, deepseek_chat::UsageStatistics};
use jiff::{Timestamp, civil::DateTime, tz::offset};
use std::ops::Range;

use super::beijing_day_start;

const UNAVAILABLE: &str = "暂时查不到用时。本机活动记录当前不可读。";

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

pub(super) enum Intent {
    Query(AppUsageQuery),
    Clarify,
}

/// Recognize common duration questions before any model can answer them.
/// Other phrasing can reach the Codex tool, which also uses this renderer.
pub(super) fn intent(text: &str, now: Clock) -> Option<Intent> {
    let text = text.trim_end_matches(['？', '?', '。', '！', '!']).trim();
    let lower = text.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("how long did i use ") {
        let app = &text[text.len() - rest.len()..];
        let (app, day) = if rest.ends_with(" yesterday") {
            (&app[..app.len() - " yesterday".len()], -1)
        } else {
            let end = app.len()
                - if rest.ends_with(" today") {
                    " today".len()
                } else {
                    0
                };
            (&app[..end], 0)
        };
        return Some(for_day(app, day, now));
    }
    if ["how long", "how much time", "usage time", "screen time"]
        .into_iter()
        .any(|word| lower.contains(word))
        && ["use", "usage", "screen", "computer", "app"]
            .into_iter()
            .any(|word| lower.contains(word))
    {
        return Some(Intent::Clarify);
    }
    let duration = [
        "多久",
        "多长时间",
        "多少分钟",
        "多少小时",
        "多少秒",
        "时长",
        "用时",
        "使用时间",
    ]
    .into_iter()
    .any(|word| text.contains(word));
    if !duration {
        return None;
    }
    let text = text.trim_start_matches(['那', '请', '问', '我']).trim();
    let text = ["帮我查一下", "查一下", "帮我查", "查查", "查"]
        .into_iter()
        .find_map(|prefix| text.strip_prefix(prefix))
        .unwrap_or(text)
        .trim();
    let local_day = text.contains("今天") || text.contains("昨天");
    let (text, day) = if let Some(rest) = text.strip_prefix("今天") {
        (rest, 0)
    } else if let Some(rest) = text.strip_prefix("昨天") {
        (rest, -1)
    } else {
        (text, 0)
    };
    let text = text.trim().strip_prefix("用 ").unwrap_or(text.trim());
    for suffix in [
        "用了多长时间",
        "用了多少分钟",
        "用了多少小时",
        "用了多少秒",
        "一共用了多久",
        "总共用了多久",
        "使用了多久",
        "使用多久",
        "用了多久",
        "用多久",
        "的使用时长",
        "使用时长",
        "的前台用时",
        "用时",
    ] {
        if let Some(app) = text.strip_suffix(suffix) {
            let app = app.trim();
            let (app, day) = if let Some(app) = app.strip_suffix("今天") {
                (app, 0)
            } else if let Some(app) = app.strip_suffix("昨天") {
                (app, -1)
            } else {
                (app, day)
            };
            return Some(for_day(app, day, now));
        }
    }
    // Duration with an explicit local context, but no unambiguous app and day.
    (local_day
        || [
            "电脑",
            "应用",
            "前台",
            "记录",
            "屏幕",
            "浏览器",
            "用了",
            "使用",
            "今天",
            "昨天",
        ]
        .into_iter()
        .any(|word| text.contains(word)))
    .then_some(Intent::Clarify)
}

fn for_day(app: &str, day: i64, now: Clock) -> Intent {
    let app = app.trim().trim_matches(['「', '」', '“', '”', '`']).trim();
    if !valid_app(app)
        || app.eq_ignore_ascii_case(".exe")
        || app.chars().any(char::is_whitespace)
        || [
            "今天", "昨天", "下午", "上午", "早上", "晚上", "昨晚", "本周", "上周", "上个", "分钟",
            "小时", "多久", "电脑", "应用", "和", "、", "，", "到", "从", "：", "统计", "一共",
            "总共", "最近", "前天", "上月", "本月",
        ]
        .into_iter()
        .any(|word| app.contains(word))
    {
        return Intent::Clarify;
    }
    let range = if day == 0 {
        None
    } else {
        const DAY_MS: i64 = 86_400_000;
        let Some(midnight) =
            beijing_day_start(now).and_then(|time| i64::try_from(time.unix_minute() * 60_000).ok())
        else {
            return Intent::Clarify;
        };
        let (Some(start), Some(end)) = (
            beijing_datetime(midnight - DAY_MS),
            beijing_datetime(midnight),
        ) else {
            return Intent::Clarify;
        };
        Some((start.to_string(), end.to_string()))
    };
    Intent::Query(AppUsageQuery {
        app: app.to_owned(),
        range,
    })
}

pub(super) struct Result {
    app: String,
    requested: Option<Range<i64>>,
    checked_until_ms: i64,
    outcome: Outcome,
}

enum Outcome {
    Recorded(RecordedAppUsage),
    InvalidApp,
    InvalidRange,
    Future,
    Unavailable,
}

pub(super) fn query(
    query: &AppUsageQuery,
    overview: &dyn TodayActivityProvider,
    now: Clock,
) -> Result {
    let app = query.app.trim();
    let requested = requested_range(query, now);
    let outcome = if !valid_app(app) || app.eq_ignore_ascii_case(".exe") {
        Outcome::InvalidApp
    } else if let Some(range) = &requested {
        let end = range.end.min(now.unix_ms);
        if range.start >= end && query.range.is_some() {
            Outcome::Future
        } else {
            overview
                .recorded_app_usage(app, range.start..end)
                .map_or(Outcome::Unavailable, Outcome::Recorded)
        }
    } else {
        Outcome::InvalidRange
    };
    Result {
        app: if matches!(outcome, Outcome::InvalidApp) {
            "未识别".into()
        } else {
            app.into()
        },
        requested,
        checked_until_ms: now.unix_ms,
        outcome,
    }
}

impl Result {
    pub(super) fn render(&self) -> Rendered {
        let date = self
            .requested
            .as_ref()
            .map_or_else(|| "起止时间无效".into(), format_range);
        let mut coverage = "未查询".to_owned();
        let mut completeness = "无法判断";
        let mut duration_ms = None;
        let mut duration = "无可报告时长".to_owned();
        let (status, answer) = match (&self.outcome, &self.requested) {
            (Outcome::Recorded(usage), Some(range)) => {
                let end = range.end.min(self.checked_until_ms);
                let complete = end == range.end
                    && usage.coverage_ms.is_some()
                    && usage.covered_ms == range.start.abs_diff(end);
                coverage = "所问时段无覆盖".into();
                completeness = "没有可用记录";
                if let Some(span) = &usage.coverage_ms {
                    coverage = format!(
                        "首末 {}（累计覆盖 {}）",
                        format_range(span),
                        display_duration(usage.covered_ms)
                    );
                    completeness = if complete {
                        "覆盖所问时段"
                    } else {
                        "部分，含未覆盖时段"
                    };
                }
                if usage.segments > 0 {
                    duration_ms = Some(usage.duration_ms);
                    let display = display_duration(usage.duration_ms);
                    duration = format!(
                        "{display}（{} 毫秒，{} 段）",
                        usage.duration_ms, usage.segments
                    );
                    let qualifier = if complete {
                        ""
                    } else {
                        "记录覆盖不完整。"
                    };
                    (
                        "found",
                        format!("{} 记录到的前台用时为 {display}。{qualifier}", self.app),
                    )
                } else if end <= usage.retained_from_ms {
                    (
                        "outside_retention",
                        "这段时间已超出本机记录保留范围，查不到用时。".into(),
                    )
                } else if usage.first_retained_span_ms.is_none() {
                    (
                        "no_history",
                        "本机保留范围内还没有任何活动记录，查不到用时。".into(),
                    )
                } else if let Some(first) = usage
                    .first_retained_span_ms
                    .filter(|&first| first > range.start)
                {
                    let first = display_time(first);
                    let answer = if usage.coverage_ms.is_some() {
                        format!(
                            "本机保留的活动记录从 {first} 才开始，覆盖到的部分没查到 {} 的前台用时。",
                            self.app
                        )
                    } else {
                        format!("本机保留的活动记录从 {first} 才开始，所问时段没有可用记录。")
                    };
                    completeness = "所问时段开头缺少记录";
                    ("late_start", answer)
                } else if usage.coverage_ms.is_none() {
                    (
                        "uncovered",
                        "本机有活动记录，但所问时段没有可用记录，查不到用时。".into(),
                    )
                } else if !complete {
                    (
                        "interrupted",
                        format!(
                            "所问时段的记录不完整。已覆盖的部分没有查到 {} 的前台用时。",
                            self.app
                        ),
                    )
                } else {
                    (
                        "app_absent",
                        format!("已记录的时段里没有 {} 的前台使用记录。", self.app),
                    )
                }
            }
            (Outcome::InvalidApp, _) => (
                "invalid_app",
                "没能查询。请提供应用名，例如 Chrome 或 chrome.exe。".into(),
            ),
            (Outcome::InvalidRange, _) => (
                "invalid_range",
                "没能查询。请提供有效的北京时间起止，结束时间须晚于开始时间。".into(),
            ),
            (Outcome::Future, _) => ("future", "查询的时段尚未发生，查不到用时。".into()),
            _ => ("unavailable", UNAVAILABLE.into()),
        };
        let succeeded = matches!(&self.outcome, Outcome::Recorded(_));
        let tool_status = if succeeded { "成功" } else { "失败" };
        let evidence = format!(
            "工具调用 {tool_status}\n对象 {}\n日期（北京） {date}\n时长 {duration}\n记录覆盖 {coverage}\n完整性 {completeness}",
            self.app
        );
        Rendered {
            status,
            succeeded,
            answer,
            evidence,
            statistics: match (&self.outcome, &self.requested) {
                (Outcome::Recorded(usage), Some(_)) => Some(UsageStatistics {
                    object: self.app.clone(),
                    beijing_date: date,
                    duration_ms,
                    coverage: usage.coverage_ms.as_ref().map(format_range),
                    completeness,
                }),
                _ => None,
            },
        }
    }
}

fn display_duration(ms: u64) -> String {
    // Match the Today page's precision, including fractional seconds.
    let seconds = ms / 1_000;
    let fraction = ms % 1_000;
    let tail = if fraction == 0 {
        format!("{}秒", seconds % 60)
    } else {
        format!("{}.{fraction:03}秒", seconds % 60)
    };
    match seconds {
        0..60 => tail,
        60..3600 => format!("{}分{tail}", seconds / 60),
        _ => format!("{}小时{}分{tail}", seconds / 3600, seconds / 60 % 60),
    }
}

fn display_time(ms: i64) -> String {
    beijing_datetime(ms).map_or_else(|| "未知".into(), |time| time.to_string())
}

fn format_range(range: &Range<i64>) -> String {
    format!(
        "{} ～ {}",
        display_time(range.start),
        display_time(range.end)
    )
}

pub(super) struct Rendered {
    pub status: &'static str,
    pub succeeded: bool,
    pub answer: String,
    pub evidence: String,
    pub statistics: Option<UsageStatistics>,
}

impl Rendered {
    pub fn unavailable(answer: &str, status: &'static str) -> Self {
        let tool_status = if status == "not_called" {
            "未调用"
        } else {
            "失败"
        };
        Self {
            status,
            succeeded: false,
            statistics: None,
            answer: answer.into(),
            evidence: format!(
                "工具调用 {tool_status}\n对象 未确认\n日期 未确认\n时长 无可报告时长\n记录覆盖 未查询\n完整性 无法判断"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cyberspine_ipc::today::{RecordedAppUsage, TodayActivity};

    const DAY: i64 = 144_000_000;

    struct Usage(Option<RecordedAppUsage>);

    impl TodayActivityProvider for Usage {
        fn today_activity(&self) -> Option<TodayActivity> {
            unreachable!()
        }

        fn recorded_app_usage(&self, app: &str, range: Range<i64>) -> Option<RecordedAppUsage> {
            assert_eq!(app, "Chrome");
            assert!(range.end <= DAY + 90_000);
            let usage = self.0.as_ref()?;
            Some(RecordedAppUsage {
                retained_from_ms: usage.retained_from_ms,
                first_retained_span_ms: usage.first_retained_span_ms,
                coverage_ms: usage.coverage_ms.clone(),
                covered_ms: usage.covered_ms,
                duration_ms: usage.duration_ms,
                segments: usage.segments,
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
        let render = |args: &AppUsageQuery, data| query(args, &Usage(data), now()).render();
        let sample = |first, coverage: Option<Range<i64>>, duration_ms, segments| {
            let covered_ms = coverage
                .as_ref()
                .map_or(0, |span| span.end.abs_diff(span.start));
            Some(RecordedAppUsage {
                retained_from_ms: DAY,
                first_retained_span_ms: first,
                coverage_ms: coverage,
                covered_ms,
                duration_ms,
                segments,
            })
        };
        let recorded = || sample(Some(DAY), Some(DAY..DAY + 90_000), 75_000, 2);
        let result = render(&args, recorded());
        assert_eq!(result.status, "found");
        assert_eq!(result.answer, "Chrome 记录到的前台用时为 1分15秒。");
        let evidence = result.evidence;
        for field in [
            "工具调用 成功",
            "对象 Chrome",
            "日期（北京） 1970-01-03T00:00:00 ～ 1970-01-03T00:01:30",
            "时长 1分15秒（75000 毫秒，2 段）",
            "记录覆盖 首末 1970-01-03T00:00:00 ～ 1970-01-03T00:01:30",
            "完整性 覆盖所问时段",
        ] {
            assert!(evidence.contains(field), "{evidence}");
        }

        let mut interrupted = sample(Some(DAY), Some(DAY..DAY + 90_000), 0, 0).unwrap();
        interrupted.covered_ms = 60_000;
        for (data, status, answer, tool_status) in [
            (
                sample(None, None, 0, 0),
                "no_history",
                "本机保留范围内还没有任何活动记录，查不到用时。",
                "成功",
            ),
            (
                sample(Some(DAY + 60_000), Some(DAY + 60_000..DAY + 90_000), 0, 0),
                "late_start",
                "本机保留的活动记录从 1970-01-03T00:01:00 才开始，覆盖到的部分没查到 Chrome 的前台用时。",
                "成功",
            ),
            (
                Some(interrupted),
                "interrupted",
                "所问时段的记录不完整。已覆盖的部分没有查到 Chrome 的前台用时。",
                "成功",
            ),
            (
                sample(Some(DAY), Some(DAY..DAY + 90_000), 0, 0),
                "app_absent",
                "已记录的时段里没有 Chrome 的前台使用记录。",
                "成功",
            ),
            (None, "unavailable", UNAVAILABLE, "失败"),
        ] {
            let result = render(&args, data);
            assert_eq!(result.status, status);
            assert_eq!(result.answer, answer);
            assert!(
                result
                    .evidence
                    .starts_with(&format!("工具调用 {tool_status}"))
            );
            assert!(result.evidence.contains("无可报告时长"));
            assert!(
                result
                    .statistics
                    .as_ref()
                    .and_then(|s| s.duration_ms)
                    .is_none()
            );
            if status == "interrupted" {
                assert!(result.evidence.contains("累计覆盖 1分0秒"));
                assert!(result.evidence.contains("完整性 部分"));
            }
        }

        args.range = Some(("1970-01-02T23:59".into(), "1970-01-03T00:02".into()));
        let result = render(&args, recorded());
        assert!(result.answer.contains("记录覆盖不完整"));
        assert!(result.evidence.contains("完整性 部分"));
        args.range = Some(("1970-01-02T23:59".into(), "1970-01-03T00:00".into()));
        assert_eq!(
            render(&args, sample(Some(DAY), None, 0, 0)).status,
            "outside_retention"
        );
    }

    #[test]
    fn recognizes_common_usage_questions_and_preserves_date() {
        for (text, yesterday) in [
            ("今天 Chrome 用了多久？", false),
            ("那今天 Firefox 用了多久", false),
            ("Chrome 昨天用了多少分钟", true),
            ("How long did I use Chrome yesterday?", true),
        ] {
            let Some(Intent::Query(query)) = intent(text, now()) else {
                panic!("{text}")
            };
            let range = requested_range(&query, now()).unwrap();
            let expected = if yesterday {
                DAY - 86_400_000..DAY
            } else {
                DAY..now().unix_ms
            };
            assert_eq!(range, expected);
        }
        assert!(matches!(
            intent("今天电脑使用时间是多少", now()),
            Some(Intent::Clarify)
        ));
        assert!(intent("你等了多久？", now()).is_none());
    }
}
