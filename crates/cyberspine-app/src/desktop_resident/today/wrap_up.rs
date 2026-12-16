//! Records of long foreground runs with an observed end.

use rusqlite::Connection;

pub(super) const MIN_MS: i64 = 10 * 60 * 1_000;

#[derive(Clone, Copy)]
pub(super) enum EndReason {
    Switch,
    Lock,
}

impl EndReason {
    pub(super) fn code(self) -> &'static str {
        match self {
            Self::Switch => "switch",
            Self::Lock => "lock",
        }
    }
}

pub(super) fn has_end_reason(db: &Connection) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('segments') WHERE name = 'end_reason')",
        [],
        |row| row.get(0),
    )
}

#[cfg(any(windows, test))]
mod read {
    use super::{MIN_MS, has_end_reason};
    use crate::desktop_resident::today::{Clock, FILE_NAME, day_start};
    use rusqlite::{Connection, OpenFlags, params};
    use std::{fmt::Write as _, fs, io, path::Path, time::Duration};

    pub(super) const EMPTY: &str = "今天暂无符合条件的收尾记录。";
    pub(super) const NO_HISTORY: &str = "找不到本机活动记录。";
    pub(super) const OLD_HISTORY: &str = "活动记录尚未由新版常驻进程更新。";

    pub(super) fn today(root: &Path, now: Clock) -> io::Result<String> {
        let path = root.join(FILE_NAME);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_file() => {}
            Ok(_) => return Err(io::ErrorKind::InvalidData.into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(NO_HISTORY.into()),
            Err(error) => return Err(error),
        }
        read_day(&path, now).map_err(io::Error::other)
    }

    fn read_day(path: &Path, now: Clock) -> rusqlite::Result<String> {
        let day = day_start(now).ok_or(rusqlite::Error::InvalidQuery)?;
        let db = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.busy_timeout(Duration::from_millis(100))?;
        if !has_end_reason(&db)? {
            return Ok(OLD_HISTORY.into());
        }
        let mut query = db.prepare(
            "SELECT app, MAX(start_ms, ?1), end_ms, end_reason FROM segments
             WHERE end_ms > ?1 AND end_ms <= ?2 AND app IS NOT NULL
               AND end_reason IS NOT NULL AND end_ms - MAX(start_ms, ?1) >= ?3
             ORDER BY end_ms, rowid",
        )?;
        let mut rows = query.query(params![day, now.unix_ms, MIN_MS])?;
        let mut notes = String::new();
        while let Some(row) = rows.next()? {
            let app: String = row.get(0)?;
            let start: i64 = row.get(1)?;
            let end: i64 = row.get(2)?;
            let reason: String = row.get(3)?;
            let reason = match reason.as_str() {
                "switch" => "检测到前台应用切换",
                "lock" => "检测到电脑锁屏",
                _ => return Err(rusqlite::Error::InvalidQuery),
            };
            if notes.is_empty() {
                notes.push_str("今天的收尾记录（北京时间，连续前台记录满 10 分钟）\n");
            }
            let seconds = (end - start) / 1_000;
            writeln!(
                notes,
                "{}–{}  {}  {} 分 {:02} 秒  {}",
                time(start - day),
                time(end - day),
                app.escape_debug(),
                seconds / 60,
                seconds % 60,
                reason,
            )
            .expect("writing to a String cannot fail");
        }
        if notes.is_empty() {
            notes.push_str(EMPTY);
        }
        Ok(notes)
    }

    fn time(since_midnight_ms: i64) -> String {
        let seconds = since_midnight_ms / 1_000;
        format!(
            "{:02}:{:02}:{:02}",
            seconds / 3_600,
            seconds / 60 % 60,
            seconds % 60
        )
    }
}

#[cfg(windows)]
pub(crate) fn run(args: &[String]) -> std::process::ExitCode {
    use std::{io, process::ExitCode};

    if !args.is_empty() {
        eprintln!("用法：cyberspine --focus-wrap-up");
        return ExitCode::from(2);
    }
    let Some(now) = super::clock() else {
        eprintln!("无法读取当前时间。");
        return ExitCode::FAILURE;
    };
    let notes = match crate::launcher::existing_activity_dir() {
        Ok(root) => read::today(&root, now),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(read::NO_HISTORY.into()),
        Err(error) => Err(error),
    };
    match notes {
        Ok(notes) => {
            println!("{}", notes.trim_end());
            ExitCode::SUCCESS
        }
        Err(_) => {
            eprintln!("暂时无法读取收尾记录。");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{MIN_MS, read};
    use crate::desktop_resident::{
        tests::Scratch,
        today::{Clock, FILE_NAME, Reading, Recorder},
    };
    use cyberspine_ipc::ControlRevision;
    use rusqlite::Connection;

    fn at(ms: i64) -> Clock {
        Clock {
            unix_ms: 144_000_000 + ms,
            offset_minutes_east: 0,
        }
    }

    fn observe_app(
        recorder: &mut Recorder,
        revision: ControlRevision,
        from: i64,
        until: i64,
        app: &str,
    ) {
        for tick in (from..until).step_by(1_000) {
            recorder.observe(at(tick), tick, revision, Some(Reading::App(app)));
        }
    }

    #[test]
    fn publishes_only_after_a_confirmed_end_and_reads_after_restart() {
        let scratch = Scratch::new();
        let path = scratch.0.join(FILE_NAME);
        let revision = ControlRevision::new_instance().unwrap();
        let mut recorder = Recorder::open(&path, at(0)).unwrap();
        observe_app(&mut recorder, revision, 0, MIN_MS, "Editor.exe");
        assert_eq!(read::today(&scratch.0, at(MIN_MS)).unwrap(), read::EMPTY);

        observe_app(&mut recorder, revision, MIN_MS, 2 * MIN_MS, "Browser.exe");
        recorder.observe(at(2 * MIN_MS), 2 * MIN_MS, revision, Some(Reading::Locked));
        drop(recorder);
        let _reopened = Recorder::open(&path, at(2 * MIN_MS)).unwrap();
        let notes = read::today(&scratch.0, at(2 * MIN_MS)).unwrap();
        assert!(notes.contains("00:00:00–00:10:00  Editor.exe  10 分 00 秒  检测到前台应用切换"));
        assert!(notes.contains("00:10:00–00:20:00  Browser.exe  10 分 00 秒  检测到电脑锁屏"));
        assert_eq!(notes.lines().count(), 3);

        let next_day = at(86_400_000);
        assert_eq!(read::today(&scratch.0, next_day).unwrap(), read::EMPTY);
        let retained = Recorder::open(&path, next_day).unwrap();
        let rows: i64 = retained
            .db
            .query_row("SELECT COUNT(*) FROM segments", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 2);
        drop(retained);
        let expired = Recorder::open(&path, at(2 * 86_400_000)).unwrap();
        let rows: i64 = expired
            .db
            .query_row("SELECT COUNT(*) FROM segments", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 0);
    }

    #[test]
    fn short_runs_and_lost_continuity_do_not_create_wrap_ups() {
        let scratch = Scratch::new();
        let revision = ControlRevision::new_instance().unwrap();
        let path = scratch.0.join(FILE_NAME);
        let mut recorder = Recorder::open(&path, at(0)).unwrap();
        let mut start = 0;
        for (duration, new_revision, reading) in [
            (MIN_MS - 1_000, revision, Some(Reading::Locked)),
            (MIN_MS + 1_000, revision, None),
            (MIN_MS + 1_000, revision, Some(Reading::Idle)),
            (MIN_MS + 1_000, revision.next(), Some(Reading::Locked)),
        ] {
            let end = start + duration;
            observe_app(&mut recorder, revision, start, end, "Editor.exe");
            recorder.observe(at(end), end, new_revision, reading);
            start = end + 1_000;
        }
        let end = start + MIN_MS + 5_000;
        observe_app(
            &mut recorder,
            revision,
            start,
            start + MIN_MS + 1_000,
            "Editor.exe",
        );
        recorder.observe(at(end), end, revision, Some(Reading::Locked));
        drop(recorder);
        assert_eq!(read::today(&scratch.0, at(end)).unwrap(), read::EMPTY);
    }

    #[test]
    fn upgrades_the_existing_database_without_inventing_a_reason() {
        let scratch = Scratch::new();
        let path = scratch.0.join(FILE_NAME);
        let now = at(MIN_MS);
        assert_eq!(read::today(&scratch.0, now).unwrap(), read::NO_HISTORY);
        assert!(!path.exists());

        let legacy = Connection::open(&path).unwrap();
        legacy
            .execute_batch(
                "CREATE TABLE segments (app TEXT, start_ms INTEGER NOT NULL, end_ms INTEGER NOT NULL);
                 INSERT INTO segments VALUES ('Editor.exe', 144000000, 144600000);",
            )
            .unwrap();
        assert_eq!(read::today(&scratch.0, now).unwrap(), read::OLD_HISTORY);
        drop(legacy);

        let recorder = Recorder::open(&path, now).unwrap();
        assert_eq!(read::today(&scratch.0, now).unwrap(), read::EMPTY);
        let activity = recorder.today(now).unwrap();
        assert_eq!(activity.recent[0].duration_ms, MIN_MS as u64);
    }
}
