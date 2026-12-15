//! On-demand check against the resident's saved foreground and lock spans.

use super::{Clock, clock, weekly_counts::beijing_day_start};
use rusqlite::{Connection, OpenFlags, params};
use std::{
    fmt::Write as _,
    fs,
    io::{self, Write},
    path::Path,
    process::ExitCode,
    time::Duration,
};

#[cfg(any(windows, test))]
pub(crate) mod makeup;

const MINUTE_MS: i64 = 60_000;
const EMPTY: &str = "这段时间没有已保存的活动记录，无法判断。";

pub(crate) fn run(args: &[String]) -> ExitCode {
    let Some(now) = clock() else {
        eprintln!("无法读取当前时间。");
        return ExitCode::FAILURE;
    };
    let Ok((path, goal)) = Goal::parse(args, now) else {
        eprintln!(
            "用法：cyberspine --activity-goal 活动数据库 开始时间 结束时间 目标分钟 应用名..."
        );
        eprintln!(
            "请输入今天已过去的时段（北京时间 HH:MM），时段内的正整数目标分钟，以及应用文件名。"
        );
        return ExitCode::from(2);
    };
    let result = match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => goal.read_report(path).ok(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Some("找不到本机活动记录。".into())
        }
        _ => None,
    };
    let Some(report) = result else {
        eprintln!("暂时无法读取活动记录。");
        return ExitCode::FAILURE;
    };
    if writeln!(io::stdout().lock(), "{report}").is_err() {
        eprintln!("无法输出核对结果。");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

struct Goal<'a> {
    start_ms: i64,
    end_ms: i64,
    target_ms: i64,
    hours: (&'a str, &'a str),
    apps: Vec<&'a str>,
}

impl<'a> Goal<'a> {
    fn parse(args: &'a [String], now: Clock) -> Result<(&'a Path, Self), ()> {
        let [db, from, until, target, app_names @ ..] = args else {
            return Err(());
        };
        Ok((
            Path::new(db),
            Self::from_window(from, until, target, app_names, now)?,
        ))
    }

    fn from_window(
        from: &'a str,
        until: &'a str,
        target: &str,
        app_names: &'a [String],
        now: Clock,
    ) -> Result<Self, ()> {
        let (first, rest) = app_names.split_first().ok_or(())?;
        let mut selected = vec![first.as_str()];
        for app in rest {
            if !selected.iter().any(|name| name.eq_ignore_ascii_case(app)) {
                selected.push(app);
            }
        }
        if selected.iter().any(|name| {
            name.trim().is_empty()
                || name.contains(['/', '\\', ':'])
                || name.chars().any(char::is_control)
        }) {
            return Err(());
        }

        let day = i64::try_from(beijing_day_start(now).ok_or(())?.unix_minute()).map_err(|_| ())?
            * MINUTE_MS;
        let start_ms = day.checked_add(time_of_day(from).ok_or(())?).ok_or(())?;
        let end_ms = day.checked_add(time_of_day(until).ok_or(())?).ok_or(())?;
        let target_ms = target
            .parse::<i64>()
            .map_err(|_| ())?
            .checked_mul(MINUTE_MS)
            .ok_or(())?;
        if end_ms > now.unix_ms || target_ms <= 0 || target_ms > end_ms - start_ms {
            return Err(());
        }
        Ok(Self {
            start_ms,
            end_ms,
            target_ms,
            hours: (from, until),
            apps: selected,
        })
    }

    fn read_report(&self, path: &Path) -> rusqlite::Result<String> {
        let db = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.busy_timeout(Duration::from_millis(100))?;
        Ok(match self.read(&db)? {
            Evidence::Conflict => "这段时间的活动记录有冲突，无法判断。".into(),
            Evidence::Empty => EMPTY.into(),
            Evidence::Recorded(recorded) => self.report_for(&recorded),
        })
    }

    fn read(&self, db: &Connection) -> rusqlite::Result<Evidence> {
        let mut query = db.prepare(
            "SELECT app, start_ms, end_ms FROM segments
             WHERE end_ms > ?1 AND start_ms < ?2 ORDER BY start_ms, end_ms",
        )?;
        let mut rows = query.query(params![self.start_ms, self.end_ms])?;
        let mut recorded = Recorded {
            by_app: vec![0; self.apps.len()],
            other_ms: 0,
            locked_ms: 0,
            missing_ms: self.end_ms - self.start_ms,
        };
        let mut previous_end = self.start_ms;
        while let Some(row) = rows.next()? {
            let start = row.get::<_, i64>(1)?.max(self.start_ms);
            let end = row.get::<_, i64>(2)?.min(self.end_ms);
            // Conflicting wall-clock coverage cannot establish how long an app
            // was in front. Refuse the conclusion instead of picking a winner.
            if start < previous_end || end <= start {
                return Ok(Evidence::Conflict);
            }
            let elapsed = end - start;
            previous_end = end;
            recorded.missing_ms -= elapsed;
            match row.get::<_, Option<String>>(0)? {
                None => recorded.locked_ms += elapsed,
                Some(app) => match self
                    .apps
                    .iter()
                    .position(|name| name.eq_ignore_ascii_case(&app))
                {
                    Some(index) => recorded.by_app[index] += elapsed,
                    None => recorded.other_ms += elapsed,
                },
            }
        }
        if previous_end == self.start_ms {
            return Ok(Evidence::Empty);
        }
        Ok(Evidence::Recorded(recorded))
    }

    fn report_for(&self, recorded: &Recorded) -> String {
        let (from, until) = self.hours;
        let counted_ms = recorded.selected_ms();
        let target = self.target_ms / MINUTE_MS;
        let decision = if counted_ms >= self.target_ms {
            "已达到目标。已记录的指定应用前台时间足够。"
        } else if counted_ms + recorded.missing_ms >= self.target_ms {
            "无法确认是否达到目标。缺少记录的时间可能改变结论。"
        } else {
            "未达到目标。即使把缺少记录的时间全部算给指定应用，也达不到目标。"
        };
        let mut report = format!(
            "应用用时核对（今天 {from}–{until}，北京时间）\n             {decision}\n             目标 {target} 分钟，指定应用合计 {}。",
            duration(counted_ms),
        );
        for (app, &elapsed) in self.apps.iter().zip(&recorded.by_app) {
            write!(report, "\n  {}  {}", app.escape_debug(), duration(elapsed))
                .expect("writing to a String cannot fail");
        }
        write!(
            report,
            "\n其他应用前台 {}，已记录锁屏 {}，缺少记录 {}。\n             前台时间只能说明哪个应用在屏幕最前面。显示时长按秒向下取整。",
            duration(recorded.other_ms),
            duration(recorded.locked_ms),
            duration(recorded.missing_ms),
        )
        .expect("writing to a String cannot fail");
        report
    }
}

#[derive(PartialEq, Eq)]
enum Evidence {
    Empty,
    Conflict,
    Recorded(Recorded),
}

#[derive(PartialEq, Eq)]
struct Recorded {
    by_app: Vec<i64>,
    other_ms: i64,
    locked_ms: i64,
    missing_ms: i64,
}

impl Recorded {
    fn selected_ms(&self) -> i64 {
        self.by_app.iter().sum()
    }
}

fn time_of_day(input: &str) -> Option<i64> {
    let (hours, minutes) = input.split_once(':')?;
    if hours.len() != 2
        || minutes.len() != 2
        || !hours
            .bytes()
            .chain(minutes.bytes())
            .all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let hours = hours.parse::<i64>().ok()?;
    let minutes = minutes.parse::<i64>().ok()?;
    (hours < 24 && minutes < 60).then_some((hours * 60 + minutes) * MINUTE_MS)
}

fn duration(ms: i64) -> String {
    let seconds = ms / 1_000;
    format!("{} 分 {} 秒", seconds / 60, seconds % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop_resident::{
        tests::Scratch,
        today::{Reading, Timeline},
    };
    use cyberspine_ipc::ControlRevision;

    // 08:00 Beijing time on the second UTC day.
    const BASE: i64 = 86_400_000;

    fn at(ms: i64) -> Clock {
        Clock {
            unix_ms: BASE + ms,
            offset_minutes_east: -480,
        }
    }

    #[test]
    fn checks_real_recorder_rows_and_explains_when_coverage_changes_the_result() {
        let scratch = Scratch::new();
        let activity = Timeline::open(&scratch.0, at(0)).unwrap();
        let revision = ControlRevision::new_instance().unwrap();
        for sec in 0..=250 {
            let reading = match sec {
                0..=90 => Some(Reading::App("Reader.EXE")),
                91..=150 => Some(Reading::App("notes.exe")),
                151..=179 => Some(Reading::App("Unrelated.exe")),
                180..=209 => None,
                210..=239 => Some(Reading::Locked),
                _ => Some(Reading::App("Unrelated.exe")),
            };
            let ms = sec * 1_000;
            activity.observe(at(ms), ms, revision, reading);
        }

        let path = scratch.0.join("activity.db");
        let original = fs::read(&path).unwrap();
        let mut args = [
            "activity.db",
            "08:01",
            "08:04",
            "1",
            "reader.exe",
            "READER.EXE",
            "notes.exe",
        ]
        .map(str::to_owned);
        let (_, goal) = Goal::parse(&args, at(250_000)).unwrap();
        let report = goal.read_report(&path).unwrap();
        assert!(report.contains("已达到目标"));
        assert!(report.contains("指定应用合计 1 分 31 秒"));
        assert!(report.contains("reader.exe  0 分 31 秒"));
        assert!(report.contains("notes.exe  1 分 0 秒"));
        assert!(
            report.contains("其他应用前台 0 分 28 秒，已记录锁屏 0 分 30 秒，缺少记录 0 分 31 秒")
        );
        assert!(!report.contains("Unrelated.exe"));
        assert!(!report.contains("READER.EXE"));

        args[3] = "2".into();
        let (_, goal) = Goal::parse(&args, at(250_000)).unwrap();
        assert!(
            goal.read_report(&path)
                .unwrap()
                .contains("缺少记录的时间可能改变结论")
        );
        args[3] = "3".into();
        let (_, goal) = Goal::parse(&args, at(250_000)).unwrap();
        assert!(goal.read_report(&path).unwrap().contains("未达到目标"));

        args[1] = "07:58".into();
        args[2] = "07:59".into();
        args[3] = "1".into();
        let (_, goal) = Goal::parse(&args, at(250_000)).unwrap();
        assert_eq!(goal.read_report(&path).unwrap(), EMPTY);
        assert_eq!(fs::read(&path).unwrap(), original);
    }

    #[test]
    fn clock_reversal_rows_cannot_confirm_a_goal() {
        let scratch = Scratch::new();
        let activity = Timeline::open(&scratch.0, at(0)).unwrap();
        let revision = ControlRevision::new_instance().unwrap();
        for (tick, wall) in (0..=60).chain(30..=90).enumerate() {
            let reading = if tick < 61 {
                Reading::App("Reader.exe")
            } else {
                Reading::Locked
            };
            activity.observe(
                at(wall * 1_000),
                tick as i64 * 1_000,
                revision,
                Some(reading),
            );
        }
        let args = ["activity.db", "08:00", "08:01", "1", "Reader.exe"].map(str::to_owned);
        let (_, goal) = Goal::parse(&args, at(90_000)).unwrap();
        assert_eq!(
            goal.read_report(&scratch.0.join("activity.db")).unwrap(),
            "这段时间的活动记录有冲突，无法判断。",
        );
    }
}
