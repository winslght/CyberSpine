use super::{
    JudgementBlock, JudgementOutcome as Outcome, JudgementRound, JudgementSummary, LocalVerdict,
};

impl JudgementRound {
    pub fn explanation(&self, time: &str) -> String {
        let assessment = self.assessment_text();
        let suggestion = self
            .suggestion_text()
            .map_or_else(String::new, |text| format!("{text}。"));
        format!(
            "{time} · 看到：{}。{assessment}{suggestion}",
            self.observed_text()
        )
    }

    pub fn observed_text(&self) -> String {
        let mut seen = Vec::new();
        if let Some(observations) = &self.observations {
            if let Some(app) = &observations.app {
                seen.push(format!("前台：{app}"));
            }
            if let Some(connected) = observations.wifi_connected {
                seen.push(
                    if connected {
                        "Wi-Fi 已连接"
                    } else {
                        "Wi-Fi 未连接"
                    }
                    .into(),
                );
            }
            if let Some(on_battery) = observations.on_battery {
                seen.push(
                    if on_battery {
                        "电池供电"
                    } else {
                        "已接电源"
                    }
                    .into(),
                );
            }
        }
        if seen.is_empty() {
            "只记下了应用切换".into()
        } else {
            seen.join("，")
        }
    }

    pub fn assessment_text(&self) -> String {
        let decision = self.decision_outcome.unwrap_or(self.outcome);
        let blocked = match self.block {
            Some(JudgementBlock::QuietHours) => "当前时段设置为免打扰",
            Some(JudgementBlock::Session) => "当时无法确认桌面已解锁",
            Some(JudgementBlock::Approval) => "本轮缺少有效授权，或授权时的情况已变化",
            Some(JudgementBlock::Cooldown) => "上次拒绝后，暂时不再询问",
            Some(JudgementBlock::Context) => "当时的情况不满足继续判断的条件",
            None => reason(decision),
        };
        let local = match self.local {
            LocalVerdict::Pending => "尚未完成".into(),
            LocalVerdict::NotRun => format!("未开始，{blocked}"),
            LocalVerdict::Failed => format!("未能完成，{}", reason(decision)),
            LocalVerdict::Quiet => "不用打扰，这次切换没有产生需要确认的建议".into(),
            LocalVerdict::Escalate => "建议交给云端再判断一次".into(),
        };
        let cloud = match (self.local, self.top_called) {
            (_, Some(true)) => "已询问，本地判断建议再核对一次".into(),
            (LocalVerdict::Quiet, Some(false)) => "未询问，本地判断已足够".into(),
            (LocalVerdict::Escalate, Some(false)) => format!("未询问，{}", reason(decision)),
            (LocalVerdict::NotRun, Some(false)) => "未询问，这轮判断没有开始".into(),
            (LocalVerdict::Failed, Some(false)) => "未询问，本地判断未完成".into(),
            (_, Some(false)) => "未询问".into(),
            (_, None) => "暂无调用结果，这轮可能仍在进行或已中断".into(),
        };
        let cloud_failure = if self.top_called == Some(true)
            && matches!(
                decision,
                Outcome::ContextBlocked
                    | Outcome::NotConfigured
                    | Outcome::TimedOut
                    | Outcome::Offline
                    | Outcome::ProviderUnavailable
                    | Outcome::InvalidAdvice
            ) {
            format!("，{}", reason(decision))
        } else {
            String::new()
        };
        let final_status = match (self.outcome, decision) {
            (Outcome::Superseded, _) => "这轮已取消。",
            (_, Outcome::NoActionAdvised) => "云端判断未建议打开工作区。",
            _ => "",
        };
        format!("本地判断：{local}。云端判断：{cloud}{cloud_failure}。{final_status}")
    }

    pub fn suggestion_text(&self) -> Option<&'static str> {
        let decision = self.decision_outcome.unwrap_or(self.outcome);
        match self.outcome {
            Outcome::CardPending => Some("待确认建议：打开工作区"),
            Outcome::CardUnavailable => Some("建议确认是否打开工作区，暂时无法显示确认项"),
            Outcome::Superseded if decision == Outcome::ReviewAdvised => {
                Some("曾建议确认是否打开工作区，这轮已取消")
            }
            _ if decision == Outcome::ReviewAdvised => {
                Some("曾建议确认是否打开工作区，确认项未发出")
            }
            _ => None,
        }
    }
}

impl JudgementSummary {
    pub fn sentence(self) -> &'static str {
        match self.outcome {
            Outcome::Quiet => "本地判断不用打扰，未询问云端大脑。",
            Outcome::CardPending => "云端大脑建议打开工作区，等待确认。",
            Outcome::NoActionAdvised => "云端大脑看过，没有建议打开工作区。",
            Outcome::ReviewAdvised => "云端大脑建议确认是否打开工作区。",
            Outcome::CardUnavailable => "云端大脑建议打开工作区，暂时无法显示确认项。",
            Outcome::Offline => "网络不可用，这轮判断未完成。",
            Outcome::Interrupted => "这轮判断暂无结果。",
            Outcome::Superseded => "这轮判断已取消。",
            _ if self.local == LocalVerdict::Failed => "本地判断未完成，未询问云端大脑。",
            _ if self.top_called == Some(true) => "已询问云端大脑，暂时没有可用建议。",
            _ => "当时的情况不允许继续判断。",
        }
    }
}

fn reason(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::ContextBlocked => "当时的情况不满足继续判断的条件",
        Outcome::NotConfigured => "判断服务还没配置",
        Outcome::TimedOut => "判断服务响应超时",
        Outcome::Offline => "网络不可用",
        Outcome::ProviderUnavailable => "判断服务暂不可用",
        Outcome::InvalidAdvice => "返回的建议无法使用",
        Outcome::Superseded => "请求已取消",
        _ => "没有记录下具体原因",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_history_renders_missing_evidence_as_missing() {
        let row: JudgementRound = serde_json::from_str(
            r#"{"id":"1","at_ms":0,"local":"quiet","top_called":false,"outcome":"quiet"}"#,
        )
        .unwrap();
        assert_eq!(row.observations, None);
        let line = row.explanation("08:00");
        assert!(line.contains("只记下了应用切换"));
        assert!(line.contains("不用打扰"));
        assert!(line.contains("云端判断：未询问"));
    }
}
