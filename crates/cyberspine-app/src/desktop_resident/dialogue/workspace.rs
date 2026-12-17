use super::*;
use cyberspine_agent::resident::SourceId;
use cyberspine_app::workspace_review::{DialogueOffer, DialogueOutcome};
use std::sync::mpsc::RecvTimeoutError;

const CHECK_INTERVAL: Duration = Duration::from_millis(250);

pub(super) struct WorkspaceTurn<'a> {
    pub host: &'a Mutex<Host>,
    pub observe: &'a TurnObservation<'a>,
    pub clock: &'a (dyn Fn() -> Option<Clock> + Send + Sync),
    pub tracker: &'a Mutex<SessionTracker>,
    pub inner: &'a Mutex<DialogueInner>,
    pub reviews: Option<&'a Mutex<WorkspaceReviews>>,
    pub ticket: &'a AskTicket,
    pub cancel: &'a Cancellation,
    pub generation: u64,
    pub resident_start: Instant,
}

impl WorkspaceTurn<'_> {
    pub fn open(&self) -> Result<String, ChatError> {
        let (tx, rx) = mpsc::channel();
        let Some(reviews) = self.reviews else {
            return Ok("工作区确认暂不可用，没有打开文件夹。".into());
        };
        // The session observer asks the desktop message pump for a sample.
        // Take it before resident locks, which the pump's thread also uses.
        let (now, session) = self.sample().ok_or(ChatError::Cancelled)?;
        let offer = {
            let host = self.host.lock().map_err(|_| ChatError::Unavailable)?;
            let mut reviews = reviews.lock().map_err(|_| ChatError::Unavailable)?;
            if !self.is_live(&host, now, session) {
                return Err(ChatError::Cancelled);
            }
            reviews
                .offer_dialogue(
                    now.unix_ms,
                    elapsed_ms(self.resident_start),
                    self.cancel.clone(),
                    tx,
                )
                .map_err(|_| ChatError::Unavailable)?
        };
        let (id, label, until) = match offer {
            DialogueOffer::Pending { id, label, until } => (id, label, until),
            DialogueOffer::Unregistered => return Ok("没有登记的工作区，没有打开文件夹。".into()),
            DialogueOffer::Ambiguous => {
                return Ok("登记了多个工作区，无法确定要打开哪一个。没有打开文件夹。".into());
            }
            DialogueOffer::WorkspaceUnavailable => {
                return Ok("登记的工作区暂时无法核对，没有打开文件夹。".into());
            }
            DialogueOffer::Busy => return Ok(
                "暂时无法提交新的确认，请先处理「待确认」里的建议，或稍后再试。没有打开文件夹。"
                    .into(),
            ),
        };
        self.event(now.unix_ms, "tool_proposed", format!(
            "这轮对话请求打开工作区。为了让你直接进到登记的文件夹，我准备在资源管理器打开「{label}」。请到「待确认」批准。"
        ));

        let outcome = loop {
            match rx.recv_timeout(
                until
                    .saturating_duration_since(Instant::now())
                    .min(CHECK_INTERVAL),
            ) {
                Ok(outcome) => break outcome,
                Err(RecvTimeoutError::Disconnected) => return Err(ChatError::Unavailable),
                Err(RecvTimeoutError::Timeout) => {}
            }
            let sampled = self.sample();
            let host = self.host.lock().map_err(|_| ChatError::Unavailable)?;
            let mut reviews = reviews.lock().map_err(|_| ChatError::Unavailable)?;
            if let Some((live, _)) =
                sampled.filter(|&(clock, session)| self.is_live(&host, clock, session))
            {
                let _ = reviews.expire(live.unix_ms);
            } else {
                let end = (self.clock)().unwrap_or(now);
                reviews.cancel_dialogue(id, end.unix_ms);
            }
        };

        let (at, line, reply) = match outcome {
            DialogueOutcome::ExecutionReceipt(receipt) if receipt.result.is_ok() => (
                receipt.at_ms,
                format!("已批准，已在资源管理器打开「{label}」。"),
                "已提交待确认。用户已批准，已收到执行成功回执，工作区已打开。",
            ),
            DialogueOutcome::ExecutionReceipt(receipt) => (
                receipt.at_ms,
                format!("已批准，未能打开「{label}」。"),
                "已提交待确认。用户已批准，执行回执显示打开失败。",
            ),
            DialogueOutcome::ReceiptUnavailable(at) => (
                at,
                format!("已批准，暂时拿不到「{label}」的执行回执。"),
                "已提交待确认。用户已批准，回执暂不可用，无法确认是否打开。",
            ),
            DialogueOutcome::Declined {
                at_ms,
                rejected: true,
            } => (
                at_ms,
                format!("已拒绝，没有打开「{label}」。"),
                "已提交待确认。用户已拒绝，没有打开工作区。",
            ),
            DialogueOutcome::Declined {
                at_ms,
                rejected: false,
            } => (
                at_ms,
                format!("已忽略，没有打开「{label}」。"),
                "已提交待确认。用户已忽略，没有打开工作区。",
            ),
            DialogueOutcome::TimedOut(at) => (
                at,
                format!("确认已超时，没有打开「{label}」。"),
                "已提交待确认。确认超时，没有打开工作区。",
            ),
            DialogueOutcome::Cancelled => return Err(ChatError::Cancelled),
        };
        self.event(at, "tool_receipt", line);

        // The workspace's local display name is only for the UI. Send the model
        // a receipt summary with no name, path, or fresh sensing data.
        let (now, session) = self.sample().ok_or(ChatError::Cancelled)?;
        let host = self.host.lock().map_err(|_| ChatError::Unavailable)?;
        if !self.is_live(&host, now, session) {
            return Err(ChatError::Cancelled);
        }
        Ok(reply.into())
    }

    fn sample(&self) -> Option<(Clock, SessionContext)> {
        sample_session_context(self.observe, self.tracker)
    }

    fn is_live(&self, host: &Host, now: Clock, session: SessionContext) -> bool {
        !self.cancel.is_cancelled()
            && now.valid_offset()
            && host.policy().recovery().is_none()
            && host.policy().may_collect(SourceId::ForegroundApp)
            && host
                .policy()
                .high_water_ms()
                .is_none_or(|ms| now.unix_ms >= ms)
            && host.recheck_ask(now, session, self.ticket)
    }

    fn event(&self, at_ms: i64, kind: &str, text: String) {
        if let Ok(mut state) = self.inner.lock()
            && state.generation == self.generation
        {
            let id = state.alloc_id();
            state.push_message(DialogueMessage {
                id,
                at_ms,
                role: DialogueRole::SystemNotice,
                kind: Some(kind.into()),
                text,
                backend: Some(DialogueBackendKind::Codex),
                codex_source: None,
                context_used: false,
            });
        }
    }
}
