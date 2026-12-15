//! Only fixed messages cross the WinUI boundary, including for recognized
//! historical lines whose suffixes may contain private activity details.

use super::{Filter, judgement_outcome};

pub(super) fn line(raw: &str) -> Option<&'static str> {
    let starts = |prefix| raw.starts_with(prefix);
    let message = match raw {
        "本地判断暂时无法核对活动记录。" => "本地判断暂时无法核对活动记录。",
        "解锁后无法核对登记的工作目录。" => "解锁后无法核对登记的工作目录。",
        "解锁后暂时无法准备打开建议。" => "解锁后暂时无法准备打开建议。",
        _ if starts("活动记录出错。等待补存的记录已满") => {
            "等待补存的记录已满，丢失了一段活动记录。"
        }
        _ if starts("活动记录出错。") => "活动记录出错，时间线可能缺少数据。",
        _ if starts("DeepSeek 密钥（环境变量 DEEPSEEK_API_KEY）：") => {
            if starts("DeepSeek 密钥（环境变量 DEEPSEEK_API_KEY）：格式无效") {
                "DeepSeek 密钥格式无效，不能发出请求。"
            } else if starts("DeepSeek 密钥（环境变量 DEEPSEEK_API_KEY）：未配置") {
                "DeepSeek 密钥未配置。"
            } else if starts("DeepSeek 密钥（环境变量 DEEPSEEK_API_KEY）：已配置，格式通过")
            {
                "DeepSeek 密钥格式通过，连接还未验证。"
            } else {
                return None;
            }
        }
        _ if starts("本地判断：") => {
            if raw.ends_with("当前状态不适合询问，未提出打开建议。") {
                "回到了登记的应用，当前状态不适合询问，未提出打开建议。"
            } else if raw.ends_with("待确认的建议：打开已登记的工作目录。") {
                "回到了登记的应用，打开工作目录的建议正在等待确认。"
            } else if raw.ends_with("已有待确认的建议，这次未再询问。") {
                "已有一条建议等待确认，回到登记的应用后未再询问。"
            } else if Filter::Error.matches(raw) {
                "回到了登记的应用，暂时无法准备打开建议。"
            } else {
                "记录了一次回到登记应用后的判断。"
            }
        }
        _ if starts("解锁后建议") => "解锁后建议打开此前的工作目录，请查看待确认事项。",
        _ if starts("这次解锁没有生成建议") => "解锁后没有找到符合条件的活动记录。",
        _ if starts("已有一条待确认的打开建议，这次解锁") => {
            "已有一条打开建议等待确认，这次解锁没有再生成建议。"
        }
        _ if starts("Desktop resident running.") => "后台已启动。",
        _ if starts("Local agent already running") => "后台已经在运行，这次启动已取消。",
        _ if starts("Desktop resident stopped after a local error") => "后台出错后停止运行。",
        _ if starts("Desktop resident did not receive the tray startup signal") => {
            "后台没有收到托盘的启动信号。"
        }
        _ if starts("Desktop resident exited with ") => "后台进程已退出。",
        _ if starts("Desktop judgement round=") => judgement(raw),
        _ if starts("Desktop facts admitted: ") => "后台收到了新的电脑活动信号。",
        _ if starts("transition=network ") => "网络连接状态发生变化。",
        _ if starts("transition=power ") => "供电状态发生变化。",
        _ if starts("screen_uia observed ") => "检测到了屏幕控件状态。",
        _ if starts("screen_uia ") && Filter::Error.matches(raw) => "暂时读不到屏幕控件状态。",
        _ if starts("action=action_failed ") => "打开工作目录失败。",
        _ if starts("action=action_executed ") => {
            if Filter::Error.matches(raw) {
                "工作目录已打开，但暂时存不了执行记录。"
            } else {
                "已打开工作目录。"
            }
        }
        _ if Filter::Judgement.matches(raw) => {
            if Filter::Error.matches(raw) {
                "判断过程中出错。"
            } else {
                "后台检查了是否需要继续判断。"
            }
        }
        _ if Filter::Error.matches(raw) => "后台报告了一个错误。",
        _ => return None,
    };
    Some(message)
}

fn judgement(raw: &str) -> &'static str {
    if raw.ends_with(": history unavailable") || raw.ends_with(", history: unavailable") {
        return "暂时读写不了判断记录。";
    }
    match judgement_outcome(raw) {
        Some("ContextBlocked") => "当时的情况不满足继续判断的条件。",
        Some("NotConfigured") => "判断服务还没配置。",
        Some("TimedOut") => "判断服务响应超时。",
        Some("Offline") => "网络不可用，这轮判断未完成。",
        Some("ProviderUnavailable") => "判断服务暂时不可用。",
        Some("InvalidAdvice") => "判断服务返回的建议无法使用。",
        Some("CardUnavailable") => "暂时无法显示待确认的建议。",
        Some("Quiet" | "NoActionAdvised") => "这次判断没有建议采取行动。",
        Some("ReviewAdvised" | "CardPending") => "这次判断建议打开工作目录。",
        Some("Interrupted" | "Superseded") => "这次判断已中断或取消。",
        _ => "后台记录了一次判断。",
    }
}
