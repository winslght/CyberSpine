use super::*;
use cyberspine_agent::resident::AskScope;
use cyberspine_ipc::dialogue::{UsageShareReply as Reply, UsageShareRequest as Request};
use deepseek_chat::{UsageStatistics, usage_endpoint, usage_payload};
use serde::{Deserialize, Serialize};
use std::io;

const CONFIRMATION_TTL: Duration = Duration::from_secs(120);
const SETTINGS_ERROR: &str = "暂时无法更新本机统计发送授权。请检查设置目录后重试。";
const CHANGED: &str = "确认已失效。请重新打开统计发送面板。";
const UNAVAILABLE: &str = "当前无法发送统计。请确认桌面已解锁且记录正在运行。";

#[derive(Clone)]
pub(super) struct Sample {
    pub question: String,
    pub statistics: UsageStatistics,
    pub scope: AskScope,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Scope {
    service: String,
    account: [u8; 32],
    app: String,
    data_version: u8,
    max_beijing_days: u8,
    frequency: Frequency,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Frequency {
    OnRequest,
    Scheduled,
}

impl Scope {
    fn new(account: [u8; 32], app: &str) -> Self {
        let app = app.to_ascii_lowercase();
        Self {
            service: usage_endpoint(),
            account,
            app: app.strip_suffix(".exe").unwrap_or(&app).to_owned(),
            data_version: 1,
            max_beijing_days: 1,
            frequency: Frequency::OnRequest,
        }
    }

    fn account_label(&self) -> String {
        format!(
            "API 密钥标识 {:08x}",
            u32::from_be_bytes(self.account[..4].try_into().unwrap())
        )
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    scope: Scope,
    granted_at_ms: i64,
}

impl Grant {
    fn allows(&self, scope: &Scope) -> bool {
        self.scope == *scope && scope.frequency == Frequency::OnRequest
    }

    fn describe(&self) -> String {
        let when = app_usage::beijing_datetime(self.granted_at_ms)
            .map_or_else(|| "未知".into(), |date| date.to_string());
        format!(
            "DeepSeek（{}） · {}\n应用 {} · 单个北京时间自然日内的前台用时 · 手动发送\n授权时间 {}（北京时间）",
            self.scope.service,
            self.scope.account_label(),
            self.scope.app,
            when
        )
    }
}

#[derive(Default)]
pub(super) struct State {
    pub samples: BTreeMap<u64, Sample>,
    pub path: Option<PathBuf>,
    pub pending: Option<Pending>,
    pub sending: bool,
}

impl State {
    fn grant(&self) -> Option<Grant> {
        use std::io::Read;
        let mut bytes = Vec::new();
        std::fs::File::open(self.path.as_ref()?)
            .ok()?
            .take(4097)
            .read_to_end(&mut bytes)
            .ok()?;
        (bytes.len() <= 4096)
            .then(|| serde_json::from_slice(&bytes).ok())
            .flatten()
    }

    fn save(&self, grant: &Grant) -> io::Result<()> {
        super::save_json(self.path.as_deref().ok_or(io::ErrorKind::NotFound)?, grant)
    }

    pub fn revoke(&mut self) -> io::Result<()> {
        self.pending = None;
        if let Some(path) = &self.path {
            match std::fs::remove_file(path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

pub(super) struct Pending {
    token: String,
    created: Instant,
    sample_id: u64,
    scope: Scope,
}

pub(super) struct Job {
    message_id: u64,
    payload: String,
    generation: u64,
    account: [u8; 32],
    ticket: AskTicket,
    cancel: Cancellation,
}

fn reject(notice: &str) -> Reply {
    Reply::Rejected {
        notice: notice.into(),
    }
}

pub(super) fn handle(service: &Service, request: Request) -> Reply {
    let Ok(mut inner) = service.inner.lock() else {
        return reject(UNAVAILABLE);
    };
    let grant = inner.usage_share.grant();
    let (id, confirmation) = match request {
        Request::Grant => {
            return Reply::Grant {
                description: grant.map(|grant| grant.describe()),
            };
        }
        Request::Revoke => {
            if inner.usage_share.revoke().is_err() {
                return reject(SETTINGS_ERROR);
            }
            if inner.usage_share.sending
                && let Some(cancel) = &inner.active_cancel
            {
                cancel.cancel();
            }
            return Reply::Grant { description: None };
        }
        Request::Cancel { token } => {
            if inner
                .usage_share
                .pending
                .as_ref()
                .is_some_and(|pending| pending.token == token)
            {
                inner.usage_share.pending = None;
            }
            return Reply::Closed;
        }
        Request::Prepare { message_id } => {
            inner.usage_share.pending = None;
            (message_id, None)
        }
        Request::Confirm { token, remember } => {
            let Some(pending) = inner
                .usage_share
                .pending
                .take_if(|pending| pending.token == token)
            else {
                return reject(CHANGED);
            };
            (pending.sample_id, Some((remember, pending)))
        }
    };
    if inner.preference != DialogueBackendPreference::DeepSeek {
        return reject(
            "请先在对话中选择 DeepSeek，再发送统计。Codex 对话会沿用自己的工具和会话，统计结果留在本机。",
        );
    }
    if inner.busy() {
        return reject("上一条消息正在处理，请稍后重试。");
    }
    let Ok(account) = service.executor.usage_account() else {
        return reject("暂时无法核对 DeepSeek 的 API 密钥，请到设置查看。");
    };
    let grant = if grant
        .as_ref()
        .is_some_and(|grant| grant.scope.account != account)
    {
        if inner.usage_share.revoke().is_err() {
            return reject(SETTINGS_ERROR);
        }
        None
    } else {
        grant
    };
    let Some(sample) = inner.usage_share.samples.get(&id) else {
        return reject("这条统计已失效，请重新查询。");
    };
    let scope = Scope::new(account, &sample.statistics.object);
    let payload = usage_payload(&sample.question, &sample.statistics);
    let Some((now, session)) =
        sample_session_context(&*service.observe_codex, &service.session_tracker)
    else {
        return reject(UNAVAILABLE);
    };
    let Ok(mut host) = service.host.lock() else {
        return reject(UNAVAILABLE);
    };
    let Ok(taint) = host.preview_ask(session.session) else {
        return reject(UNAVAILABLE);
    };
    if taint.contains_taint(&payload)
        || !taint.with_gate(|gate| {
            [&payload, &sample.question, &sample.statistics.object]
                .into_iter()
                .all(|text| gate.check_text(text) == Verdict::Allow)
        })
    {
        return reject("隐私检查拦下了这次统计分享。");
    }

    let remember = match confirmation {
        Some((remember, pending))
            if pending.scope == scope && pending.created.elapsed() <= CONFIRMATION_TTL =>
        {
            remember
        }
        Some(_) => return reject(CHANGED),
        None if grant.is_some_and(|grant| grant.allows(&scope)) => false,
        None => {
            let mut token = [0; 16];
            if getrandom::fill(&mut token).is_err() {
                return reject(UNAVAILABLE);
            }
            let token = format!("{:032x}", u128::from_be_bytes(token));
            let reply = Reply::Confirmation {
                token: token.clone(),
                recipient: usage_endpoint(),
                account: scope.account_label(),
                payload,
            };
            inner.usage_share.pending = Some(Pending {
                token,
                created: Instant::now(),
                sample_id: id,
                scope,
            });
            return reply;
        }
    };

    let Ok(ticket) = host.begin_ask(now, session) else {
        return reject(UNAVAILABLE);
    };
    if ticket.scope() != sample.scope || !ticket.allows_text(&payload) {
        let _ = host.finish_ask(now, session, ticket, "denied");
        return reject("本机记录状态已改变，请重新查询后再发送。");
    }
    let Ok(tx) = service.worker_tx.lock() else {
        let _ = host.finish_ask(now, session, ticket, "unavailable");
        return reject(UNAVAILABLE);
    };
    let Some(tx) = tx.as_ref() else {
        let _ = host.finish_ask(now, session, ticket, "unavailable");
        return reject(UNAVAILABLE);
    };
    // A failed save sends nothing. An explicitly saved grant can be used on retry.
    if remember
        && inner
            .usage_share
            .save(&Grant {
                scope,
                granted_at_ms: now.unix_ms,
            })
            .is_err()
    {
        let _ = host.finish_ask(now, session, ticket, "unavailable");
        return reject(SETTINGS_ERROR);
    }
    let cancel = Cancellation::default();
    let job = Box::new(Job {
        message_id: id,
        payload,
        generation: inner.generation,
        account,
        ticket,
        cancel: cancel.clone(),
    });
    match tx.send(WorkerCmd::ShareUsage(job)) {
        Ok(()) => {
            inner.usage_share.sending = true;
            inner.request_pending = true;
            inner.active_cancel = Some(cancel);
            Reply::Accepted
        }
        Err(mpsc::SendError(WorkerCmd::ShareUsage(job))) => {
            let _ = host.finish_ask(now, session, job.ticket, "unavailable");
            reject(UNAVAILABLE)
        }
        Err(_) => unreachable!(),
    }
}

pub(super) fn run(
    job: Job,
    host: &Mutex<Host>,
    observe: &TurnObservation<'_>,
    tracker: &Mutex<SessionTracker>,
    inner: &Mutex<DialogueInner>,
    executor: &dyn TurnExecutor,
    clock: &(dyn Fn() -> Option<Clock> + Send + Sync),
) {
    let mut attempted = false;
    let reply = executor.send_usage(&job.payload, job.account, &job.cancel, &mut || {
        let valid = inner.lock().is_ok_and(|state| {
            state.generation == job.generation
                && !job.cancel.is_cancelled()
                && sample_session_context(observe, tracker).is_some_and(|(now, session)| {
                    host.lock()
                        .is_ok_and(|host| host.recheck_ask(now, session, &job.ticket))
                })
        });
        attempted |= valid;
        valid
    });
    let (now, session) = sample_session_context(observe, tracker).unwrap_or_else(|| {
        (
            clock().unwrap_or(Clock {
                unix_ms: 0,
                offset_minutes_east: 0,
            }),
            SessionContext {
                session: Session::Unknown,
                epoch: 0,
            },
        )
    });
    let reply = reply
        .ok()
        .filter(|text| job.ticket.allows_text(text) && !job.ticket.answer_tainted(text));
    let finish_ok = host.lock().is_ok_and(|mut host| {
        host.finish_ask(
            now,
            session,
            job.ticket,
            if reply.is_some() {
                "answered"
            } else {
                "unavailable"
            },
        )
        .is_ok()
    });
    let Ok(mut state) = inner.lock() else { return };
    let answered = reply.is_some() && finish_ok && !job.cancel.is_cancelled();
    if attempted && let Some(details) = state.details.get_mut(&job.message_id) {
        details.backend = Some(DialogueBackendKind::DeepSeek);
        details.delivery = if answered {
            DialogueDelivery::Answered
        } else {
            DialogueDelivery::Unconfirmed
        };
        details.usage_share_payload = Some(job.payload);
    }
    if state.generation != job.generation {
        return;
    }
    state.request_pending = false;
    state.usage_share.sending = false;
    state.active_cancel = None;
    let (role, text) = match reply {
        Some(text) if answered => (DialogueRole::Assistant, text),
        _ if attempted => (
            DialogueRole::SystemNotice,
            "已尝试向 DeepSeek 发送统计，暂时无法显示回复。".into(),
        ),
        _ => (
            DialogueRole::SystemNotice,
            "统计未发出。请检查 DeepSeek 账号和本机记录状态。".into(),
        ),
    };
    let id = state.alloc_id();
    state.push_message(DialogueMessage {
        id,
        at_ms: now.unix_ms,
        role,
        kind: None,
        text,
        backend: Some(DialogueBackendKind::DeepSeek),
        codex_source: None,
        context_used: attempted,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_share_scope_invalidates_provider_account_field_range_and_cadence_changes() {
        let original = Scope::new([1; 32], "Chrome.exe");
        let grant = Grant {
            scope: original.clone(),
            granted_at_ms: 0,
        };
        assert!(grant.allows(&Scope::new([1; 32], "chrome")));
        let edits: &[fn(&mut Scope)] = &[
            |scope| scope.service = "different service".into(),
            |scope| scope.account = [2; 32],
            |scope| scope.app = "firefox".into(),
            |scope| scope.data_version += 1,
            |scope| scope.max_beijing_days += 1,
            |scope| scope.frequency = Frequency::Scheduled,
        ];
        for edit in edits {
            let mut scope = original.clone();
            edit(&mut scope);
            assert!(!grant.allows(&scope));
        }
    }
}
