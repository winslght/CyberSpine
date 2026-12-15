//! Read-only presentation of the managed resident's existing diagnostic lines.

use std::io::{self, Read, Seek, SeekFrom};

mod display;

const MAX_LINES: usize = 500;
const MAX_BYTES: u64 = 512 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    Seen,
    Judgement,
    Execution,
    Error,
}

impl Filter {
    pub const OPTIONS: [Self; 5] = [
        Self::All,
        Self::Seen,
        Self::Judgement,
        Self::Execution,
        Self::Error,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Seen => "看到",
            Self::Judgement => "判断",
            Self::Execution => "执行",
            Self::Error => "错误",
        }
    }

    fn matches(self, line: &str) -> bool {
        let starts = |prefix| line.starts_with(prefix);
        let field = |value| line.split_ascii_whitespace().any(|word| word == value);
        match self {
            Self::All => true,
            Self::Seen => [
                "Desktop facts admitted: ",
                "transition=network ",
                "transition=power ",
                "screen_uia ",
            ]
            .into_iter()
            .any(starts),
            Self::Judgement => [
                "Desktop wake ",
                "Desktop judgement ",
                "Desktop judgement: ",
                "Desktop dispatcher ",
                "本地判断：",
                "本地判断暂时无法核对活动记录。",
                "解锁后建议",
                "这次解锁没有生成建议",
                "已有一条待确认的打开建议，这次解锁",
                "解锁后无法核对",
                "解锁后暂时无法准备",
            ]
            .into_iter()
            .any(starts),
            Self::Execution => ["action=action_executed ", "action=action_failed "]
                .into_iter()
                .any(starts),
            Self::Error => {
                [
                    "Cannot ",
                    "活动记录出错。",
                    "DeepSeek 密钥（环境变量 DEEPSEEK_API_KEY）：格式无效",
                    "本地判断暂时无法核对活动记录。",
                    "解锁后无法核对登记的工作目录。",
                    "解锁后暂时无法准备打开建议。",
                    "Local agent already running",
                    "Desktop resident stopped after a local error",
                    "Desktop resident did not receive the tray startup signal",
                    "Desktop resident exited with ",
                    "screen_uia unavailable ",
                    "screen_uia Unavailable ",
                    "screen_uia TemporarilyUnavailable ",
                    "action=action_failed ",
                    "Desktop judgement: cannot ",
                ]
                .into_iter()
                .any(starts)
                    || (starts("action=action_executed ") && field("receipt=unavailable"))
                    || (starts("Desktop dispatcher ")
                        && line
                            .split_ascii_whitespace()
                            .any(|word| word.starts_with("error=")))
                    || (starts("Desktop judgement round=") && judgement_error(line))
                    || (starts("本地判断：")
                        && (line.ends_with("无法核对已登记的工作目录，暂时无法打开。")
                            || line.ends_with("暂时无法提出打开建议。")))
            }
        }
    }
}

fn judgement_outcome(line: &str) -> Option<&str> {
    line.split_once("outcome: ")
        .and_then(|(_, rest)| rest.split_once(','))
        .map(|(value, _)| value)
}

fn judgement_error(line: &str) -> bool {
    line.ends_with(": history unavailable")
        || line.ends_with(", history: unavailable")
        || matches!(
            judgement_outcome(line),
            Some("TimedOut" | "ProviderUnavailable" | "InvalidAdvice" | "CardUnavailable")
        )
}

#[derive(Debug)]
pub enum RuntimeLog {
    Missing,
    Unavailable,
    Tail { lines: Vec<String>, limited: bool },
}

impl RuntimeLog {
    pub fn read<R: Read + Seek>(open: impl FnOnce() -> io::Result<R>) -> Self {
        match open() {
            Ok(reader) => Self::tail(reader).unwrap_or(Self::Unavailable),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Self::Missing,
            Err(_) => Self::Unavailable,
        }
    }

    fn tail(mut reader: impl Read + Seek) -> io::Result<Self> {
        let end = reader.seek(SeekFrom::End(0))?;
        let start = end.saturating_sub(MAX_BYTES);
        // Include the preceding byte to tell a whole line from a cut-off one.
        let offset = start.saturating_sub(1);
        reader.seek(SeekFrom::Start(offset))?;
        let expected = (end - offset) as usize;
        let mut bytes = vec![0; expected];
        reader.read_exact(&mut bytes)?;
        let body = if start == 0 {
            bytes.as_slice()
        } else {
            bytes
                .iter()
                .position(|&byte| byte == b'\n')
                .map_or(&[][..], |index| &bytes[index + 1..])
        };
        let mut kept = body
            .strip_suffix(b"\n")
            .unwrap_or(body)
            .rsplit(|&byte| byte == b'\n')
            .take(MAX_LINES + 1);
        let mut lines = Vec::new();
        if !body.is_empty() {
            for line in kept.by_ref().take(MAX_LINES) {
                let line = std::str::from_utf8(line.strip_suffix(b"\r").unwrap_or(line))
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
                lines.push(line.to_owned());
            }
        }
        let limited = start != 0 || (!body.is_empty() && kept.next().is_some());
        Ok(Self::Tail { lines, limited })
    }

    pub fn limited(&self) -> bool {
        matches!(self, Self::Tail { limited: true, .. })
    }

    pub fn lines(&self, filter: Filter) -> impl Iterator<Item = &str> {
        let lines = match self {
            Self::Tail { lines, .. } => lines.as_slice(),
            _ => &[],
        };
        lines
            .iter()
            .map(String::as_str)
            .filter(move |line| filter.matches(line))
    }

    pub fn empty_message(&self, filter: Filter) -> Option<&'static str> {
        match self {
            Self::Missing => Some("后台日志还未生成。"),
            Self::Unavailable => Some("读不到日志，请刷新重试。"),
            Self::Tail {
                lines,
                limited: false,
            } if lines.is_empty() => Some("后台日志还没有记录。"),
            Self::Tail { lines, .. } if lines.is_empty() => Some("读取范围内没有完整的日志行。"),
            Self::Tail { .. } if self.lines(filter).next().is_none() => {
                Some("最近读到的日志里没有这类记录。")
            }
            Self::Tail { .. } => None,
        }
    }

    /// The on-disk log can contain older private details. Return only known
    /// public text, while applying exactly the same filters as the raw log.
    pub fn display_lines(&self, filter: Filter) -> impl Iterator<Item = &'static str> {
        self.lines(filter).filter_map(display::line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn filters_use_existing_keys_and_all_keeps_unknown_lines_in_order() {
        let lines = [
            "Desktop facts admitted: 2",
            "Desktop judgement round=10 at_ms=42",
            "action=action_executed kind=open_workspace receipt=recorded",
            "action=action_failed kind=open_workspace",
            "Desktop dispatcher source=cloud-unavailable reason=example error=Timeout",
            "Cannot open desktop activity history",
            "活动记录出错。北京时间 08:00:01 发现后台故障，活动停止记录。",
            "活动记录出错。等待补存的记录已满，丢失了一段活动记录。",
            "New diagnostic without a recognized key",
        ];
        let log = RuntimeLog::read(|| Ok(Cursor::new(lines.join("\r\n"))));
        assert_eq!(
            log.lines(Filter::All).collect::<Vec<_>>(),
            lines.iter().rev().copied().collect::<Vec<_>>()
        );
        assert_eq!(log.lines(Filter::Seen).collect::<Vec<_>>(), [lines[0]]);
        assert_eq!(
            log.lines(Filter::Judgement).collect::<Vec<_>>(),
            [lines[4], lines[1]]
        );
        assert_eq!(
            log.lines(Filter::Execution).collect::<Vec<_>>(),
            [lines[3], lines[2]]
        );
        assert_eq!(
            log.lines(Filter::Error).collect::<Vec<_>>(),
            [lines[7], lines[6], lines[5], lines[4], lines[3]]
        );
    }

    #[test]
    fn current_resident_messages_share_the_same_filter_rules() {
        let cases = [
            (
                "活动记录出错。北京时间 08:00:01 发现后台故障，活动停止记录。",
                &[Filter::Error][..],
            ),
            (
                "活动记录出错。等待补存的记录已满，丢失了一段活动记录。",
                &[Filter::Error][..],
            ),
            (
                "DeepSeek 密钥（环境变量 DEEPSEEK_API_KEY）：格式无效，不能用于请求。",
                &[Filter::Error][..],
            ),
            (
                "DeepSeek 密钥（环境变量 DEEPSEEK_API_KEY）：未配置（未设置或为空）。",
                &[][..],
            ),
            (
                "DeepSeek 密钥（环境变量 DEEPSEEK_API_KEY）：已配置，格式通过（启动时只查格式）。",
                &[][..],
            ),
            (
                "本地判断暂时无法核对活动记录。",
                &[Filter::Judgement, Filter::Error][..],
            ),
            (
                "本地判断：已登记的应用持续在前台，短暂切走后又回到前台至少 15 秒。",
                &[Filter::Judgement][..],
            ),
            (
                "本地判断：已登记的应用持续在前台，短暂切走后又回到前台至少 15 秒。无法核对已登记的工作目录，暂时无法打开。",
                &[Filter::Judgement, Filter::Error][..],
            ),
            (
                "本地判断：已登记的应用持续在前台，短暂切走后又回到前台至少 15 秒。暂时无法提出打开建议。",
                &[Filter::Judgement, Filter::Error][..],
            ),
            (
                "解锁后建议打开此前的工作目录，因为为该目录登记的应用在锁屏前连续位于前台至少 1 分钟。",
                &[Filter::Judgement][..],
            ),
            (
                "这次解锁没有生成建议，因为没有找到已登记应用在锁屏前连续位于前台至少一分钟的记录。",
                &[Filter::Judgement][..],
            ),
            (
                "已有一条待确认的打开建议，这次解锁没有再生成建议。",
                &[Filter::Judgement][..],
            ),
            (
                "解锁后无法核对登记的工作目录。",
                &[Filter::Judgement, Filter::Error][..],
            ),
            (
                "解锁后暂时无法准备打开建议。",
                &[Filter::Judgement, Filter::Error][..],
            ),
            (
                "screen_uia observed at_ms=1 app_known=true title_present=true",
                &[Filter::Seen][..],
            ),
            (
                "screen_uia Unavailable reason=ledger_unavailable",
                &[Filter::Seen, Filter::Error][..],
            ),
            (
                "screen_uia TemporarilyUnavailable reason=session_locked",
                &[Filter::Seen, Filter::Error][..],
            ),
            (
                "screen_uia unavailable reason=ledger_unavailable",
                &[Filter::Seen, Filter::Error][..],
            ),
            (
                "Desktop judgement round=1 at_ms=1 outcome: ContextBlocked, history: recorded",
                &[Filter::Judgement][..],
            ),
            (
                "Desktop judgement round=1 at_ms=1 outcome: ContextBlocked, history: unavailable",
                &[Filter::Judgement, Filter::Error][..],
            ),
            (
                "Desktop judgement round=1 at_ms=1 outcome: TimedOut, history: recorded",
                &[Filter::Judgement, Filter::Error][..],
            ),
        ];
        for (line, expected) in cases {
            let log = RuntimeLog::read(|| Ok(Cursor::new(line)));
            assert!(log.display_lines(Filter::All).next().is_some(), "{line}");
            for filter in Filter::OPTIONS.into_iter().filter(|f| *f != Filter::All) {
                assert_eq!(
                    log.lines(filter).next().is_some(),
                    expected.contains(&filter),
                    "{line}"
                );
                assert_eq!(
                    log.display_lines(filter).next().is_some(),
                    expected.contains(&filter),
                    "{line}"
                );
            }
        }
    }

    #[test]
    fn log_summaries_do_not_copy_private_parts_or_unknown_lines() {
        let old_log = concat!(
            "本地判断：private.exe 先连续在前台 47 分钟，切去另一个应用 23 秒。\n",
            "解锁后建议打开此前的工作目录，private.exe 在前台 47 分钟。\n",
            "活动记录出错。等待补存的记录已满，丢失了一段活动记录（北京时间 08:00 至 09:00）。\n",
            "screen_uia observed at_ms=1 private title\n",
            "Cannot open C:\\private\\folder\n",
            "Unrecognized line with private text\n",
        );
        let log = RuntimeLog::read(|| Ok(Cursor::new(old_log)));
        assert_eq!(
            log.display_lines(Filter::All).collect::<Vec<_>>(),
            [
                "后台报告了一个错误。",
                "检测到了屏幕控件状态。",
                "等待补存的记录已满，丢失了一段活动记录。",
                "解锁后建议打开此前的工作目录，请查看待确认事项。",
                "记录了一次回到登记应用后的判断。",
            ]
        );
    }

    #[test]
    fn tail_bounds_bytes_and_lines_and_does_not_decode_a_split_leading_line() {
        let mut input = "界".repeat(MAX_BYTES as usize / 3);
        input.push('\n');
        for line in 0..MAX_LINES + 3 {
            input.push_str(&format!("line {line}\n"));
        }
        let log = RuntimeLog::read(|| Ok(Cursor::new(input)));
        assert!(log.limited());
        let lines: Vec<_> = log.lines(Filter::All).collect();
        assert_eq!(lines.len(), MAX_LINES);
        assert_eq!(lines[0], "line 502");
        assert_eq!(lines[MAX_LINES - 1], "line 3");

        let long_line = format!("{}\nlast", "界".repeat(MAX_BYTES as usize));
        let log = RuntimeLog::read(|| Ok(Cursor::new(long_line)));
        assert_eq!(log.lines(Filter::All).collect::<Vec<_>>(), ["last"]);
        assert!(log.limited());
    }

    #[test]
    fn missing_empty_unreadable_and_no_filter_match_are_distinct() {
        let failed =
            |kind: io::ErrorKind| RuntimeLog::read(|| Err::<Cursor<Vec<u8>>, _>(kind.into()));
        assert_eq!(
            failed(io::ErrorKind::NotFound).empty_message(Filter::All),
            Some("后台日志还未生成。")
        );
        assert_eq!(
            failed(io::ErrorKind::PermissionDenied).empty_message(Filter::All),
            Some("读不到日志，请刷新重试。")
        );
        let empty = RuntimeLog::read(|| Ok(Cursor::new("")));
        assert_eq!(
            empty.empty_message(Filter::All),
            Some("后台日志还没有记录。")
        );
        let log = RuntimeLog::read(|| Ok(Cursor::new("unknown")));
        assert_eq!(
            log.empty_message(Filter::Error),
            Some("最近读到的日志里没有这类记录。")
        );
        assert_eq!(log.empty_message(Filter::All), None);
    }
}
