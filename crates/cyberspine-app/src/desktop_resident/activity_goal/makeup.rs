//! One-shot local agent command. The normal resident remains the sole collector.

use super::{Clock, Evidence, Goal, MINUTE_MS, beijing_day_start, time_of_day};
use crate::desktop_resident::today::FILE_NAME;
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    time::Duration,
};

const DAY_MS: i64 = 24 * 60 * MINUTE_MS;
const REVIEW_TIME: Duration = Duration::from_secs(60);

const AUDIT_SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS makeup_calendar_audit (
        id TEXT PRIMARY KEY,
        minute INTEGER NOT NULL,
        decision TEXT NOT NULL CHECK(decision IN ('approved', 'declined')),
        outcome TEXT,
        CHECK(
            (decision = 'declined' AND outcome IS NULL) OR
            (decision = 'approved' AND outcome IS NOT NULL AND outcome IN ('pending', 'saved', 'failed'))
        )
    );";

pub(in crate::desktop_resident) fn prune(db: &Connection, day: i64) -> rusqlite::Result<()> {
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema
         WHERE type = 'table' AND name = 'makeup_calendar_audit')",
        [],
        |row| row.get::<_, bool>(0),
    )? {
        db.execute(
            "DELETE FROM makeup_calendar_audit WHERE minute < ?1",
            [(day - 2 * DAY_MS) / MINUTE_MS],
        )?;
    }
    Ok(())
}

struct Proposal {
    path: PathBuf,
    id: String,
    calendar: String,
    shown_at: i64,
    start: i64,
    end: i64,
    day: i64,
}

impl Proposal {
    fn new(
        db: &Connection,
        root: &Path,
        now: Clock,
        day: i64,
        start: i64,
        shortfall: i64,
    ) -> rusqlite::Result<Option<Self>> {
        let end = start + ((shortfall + 999) / 1_000) * 1_000;
        if start <= now.unix_ms || end > day + DAY_MS {
            return Ok(None);
        }
        let (id, stamp, from, until): (String, String, String, String) = db.query_row(
            "SELECT lower(hex(randomblob(16))),
                    strftime('%Y%m%dT%H%M%SZ', ?1, 'unixepoch'),
                    strftime('%Y%m%dT%H%M%SZ', ?2, 'unixepoch'),
                    strftime('%Y%m%dT%H%M%SZ', ?3, 'unixepoch')",
            [now.unix_ms / 1_000, start / 1_000, end / 1_000],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
        let calendar = format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//CyberSpine//Makeup Calendar//ZH\r\n\
             BEGIN:VEVENT\r\nUID:{id}@cyberspine.local\r\nDTSTAMP:{stamp}\r\nDTSTART:{from}\r\n\
             DTEND:{until}\r\nSUMMARY:补回目标用时\r\nCLASS:PRIVATE\r\nTRANSP:OPAQUE\r\n\
             END:VEVENT\r\nEND:VCALENDAR\r\n",
        );
        Ok(Some(Self {
            path: root.join(format!("makeup-{id}.ics")),
            id,
            calendar,
            shown_at: now.unix_ms,
            start,
            end,
            day,
        }))
    }

    fn show(&self, out: &mut impl Write) -> io::Result<()> {
        fn display(ms: i64) -> String {
            let seconds = ms / 1_000;
            format!(
                "{:02}:{:02}:{:02}",
                seconds / 3_600,
                seconds / 60 % 60,
                seconds % 60
            )
        }
        writeln!(
            out,
            "待确认的建议：保存今天 {}–{}（北京时间）的「补回目标用时」日历事件。\n文件：{}\n请输入「保存」确认，其他输入取消。请在 60 秒内确认。",
            display(self.start - self.day),
            display(self.end - self.day),
            self.path.display(),
        )?;
        out.flush()
    }

    fn expired(&self, now: Clock) -> bool {
        now.unix_ms < self.shown_at
            || now.unix_ms >= self.start
            || now.unix_ms - self.shown_at >= REVIEW_TIME.as_millis() as i64
    }

    fn publish(&self) -> io::Result<()> {
        // Stage a complete file in the same directory, then publish without
        // replacing a destination that may already exist.
        let staging = self.path.with_extension("part");
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staging)?;
        let result = file
            .write_all(self.calendar.as_bytes())
            .and_then(|()| file.sync_all());
        drop(file);
        let result = result.and_then(|()| fs::hard_link(&staging, &self.path));
        let _ = fs::remove_file(staging);
        result
    }
}

fn open_activity(root: &Path) -> io::Result<Connection> {
    let path = root.join(FILE_NAME);
    if !fs::symlink_metadata(&path)?.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(io::Error::other)?;
    db.busy_timeout(Duration::from_millis(100))
        .map_err(io::Error::other)?;
    Ok(db)
}

fn cooling_down(db: &Connection, now: Clock) -> rusqlite::Result<bool> {
    // Store only minute buckets. This waits through the following minute.
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM makeup_calendar_audit
         WHERE decision = 'declined' AND minute >= ?1)",
        [now.unix_ms / MINUTE_MS - 1],
        |row| row.get(0),
    )
}

#[derive(PartialEq, Eq, Debug)]
enum ResultCode {
    Saved,
    Declined,
    NoProposal,
    Failed,
}

fn plan(
    root: &Path,
    args: &[String],
    now: Clock,
    out: &mut impl Write,
    confirm: impl FnOnce() -> io::Result<bool>,
    current: impl Fn() -> Option<Clock>,
) -> io::Result<ResultCode> {
    let [from, until, target, starts, apps @ ..] = args else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    let goal = Goal::from_window(from, until, target, apps, now)
        .map_err(|()| io::ErrorKind::InvalidInput)?;
    let day = beijing_day_start(now)
        .and_then(|day| i64::try_from(day.unix_minute()).ok())
        .ok_or(io::ErrorKind::InvalidInput)?
        * MINUTE_MS;
    let start = day + time_of_day(starts).ok_or(io::ErrorKind::InvalidInput)?;
    if start <= now.unix_ms {
        return Err(io::ErrorKind::InvalidInput.into());
    }

    let mut db = match open_activity(root) {
        Ok(db) => db,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            writeln!(out, "找不到本机活动记录。")?;
            return Ok(ResultCode::NoProposal);
        }
        Err(err) => return Err(err),
    };
    let evidence = goal.read(&db).map_err(io::Error::other)?;
    let Evidence::Recorded(recorded) = evidence else {
        let reason = match evidence {
            Evidence::Empty => super::EMPTY,
            _ => "这段时间的活动记录有冲突，无法判断。",
        };
        writeln!(out, "{reason}")?;
        return Ok(ResultCode::NoProposal);
    };
    let shortfall = goal.target_ms - recorded.selected_ms() - recorded.missing_ms;
    writeln!(out, "{}", goal.report_for(&recorded))?;
    if shortfall <= 0 {
        return Ok(ResultCode::NoProposal);
    }
    writeln!(
        out,
        "按能确认的差额安排补时，向上取整到秒为 {}。",
        super::duration(shortfall + 999)
    )?;
    let Some(proposal) =
        Proposal::new(&db, root, now, day, start, shortfall).map_err(io::Error::other)?
    else {
        writeln!(out, "从指定时刻开始补时会跨到明天，请选今天更早的空档。")?;
        return Ok(ResultCode::NoProposal);
    };
    db.execute_batch(AUDIT_SCHEMA).map_err(io::Error::other)?;
    if cooling_down(&db, now).map_err(io::Error::other)? {
        writeln!(out, "刚取消过保存，请稍后再试。")?;
        return Ok(ResultCode::NoProposal);
    }

    let shown = std::time::Instant::now();
    proposal.show(out)?;
    let approved = confirm()?;
    let Some(now) =
        current().filter(|now| shown.elapsed() < REVIEW_TIME && !proposal.expired(*now))
    else {
        writeln!(out, "这次确认已过期，请重新核对。")?;
        return Ok(ResultCode::NoProposal);
    };
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(io::Error::other)?;
    if approved {
        if cooling_down(&tx, now).map_err(io::Error::other)? {
            writeln!(out, "刚取消过保存，请稍后再试。")?;
            return Ok(ResultCode::NoProposal);
        }
        if goal.read(&tx).map_err(io::Error::other)? != Evidence::Recorded(recorded) {
            writeln!(out, "活动记录已更新，请重新核对后确认。")?;
            return Ok(ResultCode::NoProposal);
        }
    }
    let (decision, outcome) = if approved {
        ("approved", Some("pending"))
    } else {
        ("declined", None)
    };
    tx.execute(
        "INSERT INTO makeup_calendar_audit (id, minute, decision, outcome) VALUES (?1, ?2, ?3, ?4)",
        params![proposal.id, now.unix_ms / MINUTE_MS, decision, outcome],
    )
    .map_err(io::Error::other)?;
    tx.commit().map_err(io::Error::other)?;
    if !approved {
        writeln!(out, "已取消保存。")?;
        return Ok(ResultCode::Declined);
    }

    let saved = shown.elapsed() < REVIEW_TIME
        && current().is_some_and(|now| !proposal.expired(now))
        && proposal.publish().is_ok();
    let result = if saved { "saved" } else { "failed" };
    let audit = db.execute(
        "UPDATE makeup_calendar_audit SET outcome = ?1 WHERE id = ?2 AND outcome = 'pending'",
        params![result, proposal.id],
    );
    if saved {
        writeln!(
            out,
            "已保存日历文件。可在日历应用中手动导入。\n{}",
            proposal.path.display()
        )?;
    } else {
        writeln!(out, "未能保存日历文件。")?;
    }
    if !matches!(audit, Ok(1)) {
        writeln!(out, "暂时无法登记本次保存结果。")?;
        return Ok(ResultCode::Failed);
    }
    Ok(if saved {
        ResultCode::Saved
    } else {
        ResultCode::Failed
    })
}

#[cfg(windows)]
pub(crate) fn run(args: &[String]) -> std::process::ExitCode {
    use std::{
        io::{BufRead, IsTerminal, Read},
        process::ExitCode,
    };

    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        eprintln!("请在 Windows 终端中运行带命令行输出的 CyberSpine。");
        return ExitCode::from(2);
    }
    let Some(now) = super::clock() else {
        eprintln!("无法读取当前时间。");
        return ExitCode::FAILURE;
    };
    let root = match crate::launcher::existing_activity_dir() {
        Ok(root) => root,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            println!("找不到本机活动记录。");
            return ExitCode::SUCCESS;
        }
        Err(_) => {
            eprintln!("暂时无法打开本机活动记录。");
            return ExitCode::FAILURE;
        }
    };
    let mut out = io::stdout().lock();
    let confirm = || {
        let mut answer = String::new();
        io::stdin().lock().take(32).read_line(&mut answer)?;
        Ok(answer.ends_with('\n') && answer.trim() == "保存")
    };
    match plan(&root, args, now, &mut out, confirm, super::clock) {
        Ok(ResultCode::Failed) => ExitCode::FAILURE,
        Ok(_) => ExitCode::SUCCESS,
        Err(err) if err.kind() == io::ErrorKind::InvalidInput => {
            eprintln!(
                "用法：cyberspine --agent --makeup-calendar 开始 结束 目标分钟 补时开始 应用名..."
            );
            eprintln!("核对时段必须已结束，补时须从今天未来的时刻开始。时间用北京时间 HH:MM。");
            ExitCode::from(2)
        }
        Err(_) => {
            eprintln!("暂时无法读取活动记录或完成保存。");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop_resident::{
        tests::Scratch,
        today::{Reading, Timeline},
    };
    use cyberspine_ipc::ControlRevision;

    // 08:00 Beijing time on 1970-01-02.
    fn at(seconds: i64) -> Clock {
        Clock {
            unix_ms: 86_400_000 + seconds * 1_000,
            offset_minutes_east: 0,
        }
    }

    fn record(root: &Path, until: i64) {
        let timeline = Timeline::open(root, at(0)).unwrap();
        let revision = ControlRevision::new_instance().unwrap();
        for sec in 0..=until {
            let app = if sec < 60 { "Reader.exe" } else { "Other.exe" };
            timeline.observe(at(sec), sec * 1_000, revision, Some(Reading::App(app)));
        }
    }

    fn args() -> [String; 5] {
        ["08:00", "08:02", "2", "09:15", "Reader.exe"].map(str::to_owned)
    }

    fn audit(root: &Path) -> (String, Option<String>) {
        open_activity(root)
            .unwrap()
            .query_row(
                "SELECT decision, outcome FROM makeup_calendar_audit",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap()
    }

    fn calendars(root: &Path) -> Vec<PathBuf> {
        fs::read_dir(root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "ics"))
            .collect()
    }

    #[test]
    fn saves_the_approved_interval_from_recorded_time_and_writes_a_receipt() {
        let scratch = Scratch::new();
        record(&scratch.0, 130);
        let mut out = Vec::new();
        let result = plan(
            &scratch.0,
            &args(),
            at(130),
            &mut out,
            || {
                assert!(calendars(&scratch.0).is_empty());
                Ok(true)
            },
            || Some(at(135)),
        )
        .unwrap();
        assert_eq!(result, ResultCode::Saved);
        let output = String::from_utf8(out).unwrap();
        assert!(output.contains("指定应用合计 1 分 0 秒"));
        assert!(output.contains("09:15:00–09:16:00"));
        let paths = calendars(&scratch.0);
        assert_eq!(paths.len(), 1);
        assert!(output.contains(&paths[0].display().to_string()));
        let calendar = fs::read_to_string(&paths[0]).unwrap();
        assert!(calendar.contains("DTSTART:19700102T011500Z\r\nDTEND:19700102T011600Z\r\n"));
        assert!(calendar.ends_with("END:VEVENT\r\nEND:VCALENDAR\r\n"));
        assert!(!calendar.contains("Reader.exe"));
        assert!(!calendar.contains("VALARM"));
        assert_eq!(audit(&scratch.0), ("approved".into(), Some("saved".into())));
    }

    #[test]
    fn missing_time_and_an_expired_confirmation_cannot_save_a_file() {
        let scratch = Scratch::new();
        record(&scratch.0, 60);
        assert_eq!(
            plan(
                &scratch.0,
                &args(),
                at(130),
                &mut Vec::new(),
                || panic!("missing time could cover the entire shortfall"),
                || None
            )
            .unwrap(),
            ResultCode::NoProposal
        );
        let scratch = Scratch::new();
        record(&scratch.0, 130);
        assert_eq!(
            plan(
                &scratch.0,
                &args(),
                at(130),
                &mut Vec::new(),
                || Ok(true),
                || Some(at(190))
            )
            .unwrap(),
            ResultCode::NoProposal
        );
        assert!(calendars(&scratch.0).is_empty());
    }

    #[test]
    fn declining_keeps_the_file_absent_and_cools_down_the_next_request() {
        let scratch = Scratch::new();
        record(&scratch.0, 130);
        assert_eq!(
            plan(
                &scratch.0,
                &args(),
                at(130),
                &mut Vec::new(),
                || Ok(false),
                || Some(at(131))
            )
            .unwrap(),
            ResultCode::Declined
        );
        assert!(calendars(&scratch.0).is_empty());
        assert_eq!(audit(&scratch.0), ("declined".into(), None));
        assert_eq!(
            plan(
                &scratch.0,
                &args(),
                at(145),
                &mut Vec::new(),
                || panic!("decline should cool down the next request"),
                || None
            )
            .unwrap(),
            ResultCode::NoProposal
        );
    }

    #[test]
    fn revised_evidence_requires_a_fresh_confirmation() {
        let scratch = Scratch::new();
        record(&scratch.0, 130);
        let mut out = Vec::new();
        assert_eq!(
            plan(
                &scratch.0,
                &args(),
                at(130),
                &mut out,
                || {
                    open_activity(&scratch.0)
                        .unwrap()
                        .execute(
                            "UPDATE segments SET end_ms = end_ms - 1000 WHERE app = 'Reader.exe'",
                            [],
                        )
                        .unwrap();
                    Ok(true)
                },
                || Some(at(131)),
            )
            .unwrap(),
            ResultCode::NoProposal
        );
        assert!(String::from_utf8(out).unwrap().contains("活动记录已更新"));
        assert!(calendars(&scratch.0).is_empty());
    }

    #[test]
    fn publishing_preserves_an_existing_destination() {
        let scratch = Scratch::new();
        let db = Connection::open_in_memory().unwrap();
        let day = at(0).unix_ms - 8 * 60 * MINUTE_MS;
        let proposal = Proposal::new(&db, &scratch.0, at(0), day, at(60).unix_ms, MINUTE_MS)
            .unwrap()
            .unwrap();
        fs::write(&proposal.path, b"existing event").unwrap();
        assert_eq!(
            proposal.publish().unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(&proposal.path).unwrap(), b"existing event");
        assert!(!proposal.path.with_extension("part").exists());
    }
}
