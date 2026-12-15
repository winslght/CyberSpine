use super::{Clock, RETAINED, day_start, has_table};
use crate::desktop_resident::today::FILE_NAME;
use rusqlite::{Connection, OpenFlags, params};
use std::{fmt::Write as _, fs, io, path::Path, time::Duration};

const RESULTS: [&str; 4] = [
    "值得再看，同一个应用连续在前台至少 15 秒",
    "先安静，15 秒内又看到另一个应用在前台",
    "先安静，15 秒内记录到了锁屏",
    "无法判断，连续记录不足或记录时间冲突",
];

#[cfg(windows)]
pub(crate) fn run(args: &[String]) -> std::process::ExitCode {
    use std::{io::Write as _, process::ExitCode};

    if !args.is_empty() {
        eprintln!("用法：cyberspine --foreground-judgements");
        return ExitCode::from(2);
    }
    let result = (|| {
        let now = crate::desktop_resident::clock().ok_or(io::Error::other("clock"))?;
        let root = match crate::launcher::existing_activity_dir() {
            Ok(root) => root,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return Ok("找不到本机活动记录。".into());
            }
            Err(err) => return Err(err),
        };
        read(&root, now)
    })();
    match result {
        Ok(report) if writeln!(io::stdout().lock(), "{report}").is_ok() => ExitCode::SUCCESS,
        _ => {
            eprintln!("暂时无法读取或输出判断试记。");
            ExitCode::FAILURE
        }
    }
}

pub(super) fn read(root: &Path, now: Clock) -> io::Result<String> {
    let path = root.join(FILE_NAME);
    match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.is_file() => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Ok("找不到本机活动记录。".into());
        }
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "activity database",
            ));
        }
    }
    read_db(&path, now).map_err(io::Error::other)
}

fn read_db(path: &Path, now: Clock) -> rusqlite::Result<String> {
    let day = day_start(now).ok_or(rusqlite::Error::InvalidQuery)?;
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.busy_timeout(Duration::from_millis(100))?;
    if !has_table(&db)? {
        return Ok(
            "本机还没有前台变化的判断试记。可用 --launch --record-foreground-judgement 开启。"
                .into(),
        );
    }
    let mut query = db.prepare(
        "SELECT at_ms, trigger, result FROM foreground_reviews
         WHERE at_ms >= ?1 AND at_ms <= ?2 ORDER BY at_ms DESC LIMIT ?3",
    )?;
    let mut rows = query.query(params![day, now.unix_ms, RETAINED])?;
    let mut counts = [0; RESULTS.len()];
    let mut recent = String::new();
    let mut total = 0;
    while let Some(row) = rows.next()? {
        let at: i64 = row.get(0)?;
        let trigger = match row.get::<_, i64>(1)? {
            1 => "后台看到新的前台记录",
            2 => "恢复活动后重看此前积累的变化",
            _ => return Err(rusqlite::Error::InvalidQuery),
        };
        let result = usize::try_from(row.get::<_, i64>(2)?)
            .ok()
            .and_then(|code| code.checked_sub(1))
            .filter(|&index| index < RESULTS.len())
            .ok_or(rusqlite::Error::InvalidQuery)?;
        counts[result] += 1;
        total += 1;
        if total <= 20 {
            let seconds = (at - day) / 1_000;
            writeln!(
                recent,
                "  {:02}:{:02}:{:02}  {trigger} → {}",
                seconds / 3_600,
                seconds / 60 % 60,
                seconds % 60,
                RESULTS[result],
            )
            .expect("writing to a String cannot fail");
        }
    }
    if total == 0 {
        return Ok("今天还没有已完成的判断试记。开启后切换应用，约 20 秒后再查看。".into());
    }
    let mut report = format!("前台变化的判断试记（今天，北京时间，保留的样本共 {total} 条）\n");
    for (reason, count) in RESULTS.iter().zip(counts).filter(|(_, count)| *count > 0) {
        writeln!(report, "  {count} 条  {reason}").expect("writing to a String cannot fail");
    }
    write!(
        report,
        "\n最近记录（最多 20 条）\n{recent}\n每次只跟踪一次重看，等这次完成后才记下一次。前台停留本身无法说明你需不需要帮助。试记只保存在本机。"
    )
    .expect("writing to a String cannot fail");
    Ok(report)
}
