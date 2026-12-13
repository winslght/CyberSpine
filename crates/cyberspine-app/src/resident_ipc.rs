use crate::ask::{AskProvider, AskService, FakeAskProvider, ResidentAskHandler};
use cyberspine_agent::{
    Error,
    resident::{Clock, DropAudit, ResidentController, SessionContext},
};
use cyberspine_ipc::{Listener, ReadServer, Server};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

type AskResident = Arc<Mutex<ResidentController<Vec<DropAudit>>>>;

pub fn with_fake_ask(server: Server) -> Result<Server, Error> {
    let host = start_ask_resident()?;
    // The Unix fake provider uses a synthetic session. A real OS session
    // adapter must supply lock state and rotate its epoch on transitions.
    Ok(attach_ask(server, host, FakeAskProvider, || {
        SessionContext::unlocked(0)
    }))
}

fn start_ask_resident() -> Result<AskResident, Error> {
    let clock = wall_clock();
    // The existing Agent owns the exclusive --store ledger for MCP reads.
    // Ask keeps its own in-memory audit and has no registered collectors.
    let mut host = ResidentController::new(clock, None, Duration::ZERO, vec![])?;
    host.start(clock);
    Ok(Arc::new(Mutex::new(host)))
}

fn wall_clock() -> Clock {
    Clock {
        unix_ms: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|elapsed| elapsed.as_millis().try_into().ok())
            .unwrap_or_default(),
        offset_minutes_east: 0,
    }
}

fn attach_ask<L: Listener>(
    server: ReadServer<L>,
    host: AskResident,
    provider: impl AskProvider,
    session: impl Fn() -> SessionContext + Send + Sync + 'static,
) -> ReadServer<L> {
    server.with_ask_handler(Arc::new(ResidentAskHandler::new(
        AskService::new(provider, vec![]),
        host,
        Arc::new(wall_clock),
        Arc::new(session),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ask::AskProviderError;
    use cyberspine_agent::{Agent, resident::Pause};
    use cyberspine_ipc::{AskReply, Role, test_support::pair};
    use cyberspine_store::Store;
    use std::{sync::mpsc, thread, time::Instant};

    struct BarrierProvider {
        entered: mpsc::Sender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }

    impl AskProvider for BarrierProvider {
        fn ask(&self, _prompt: &str, deadline: Instant) -> Result<String, AskProviderError> {
            self.entered.send(()).unwrap();
            self.release
                .lock()
                .unwrap()
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .map_err(|_| AskProviderError::Timeout)?;
            Ok("held synthetic answer".to_owned())
        }
    }

    #[test]
    fn serve_withholds_in_flight_answers_after_resident_changes() {
        #[derive(Debug)]
        enum Change {
            Pause,
            LockCycle,
            Taint,
        }

        for change in [Change::Pause, Change::LockCycle, Change::Taint] {
            let (server, client) = pair(Role::Ui).unwrap();
            let host = start_ask_resident().unwrap();
            let session = Arc::new(Mutex::new(SessionContext::unlocked(0)));
            let (entered, at_provider) = mpsc::channel();
            let (release, wait_for_release) = mpsc::channel();
            let server = attach_ask(
                server,
                Arc::clone(&host),
                BarrierProvider {
                    entered,
                    release: Mutex::new(wait_for_release),
                },
                {
                    let session = Arc::clone(&session);
                    move || *session.lock().unwrap()
                },
            );
            let reads = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
            let read_provider = reads.provider();
            thread::scope(|scope| {
                scope.spawn(|| server.serve_one(&read_provider).unwrap());
                let asking =
                    scope.spawn(|| client.ask("test query", false, Duration::from_secs(10)));
                at_provider.recv_timeout(Duration::from_secs(5)).unwrap();
                // The query reached the provider and the resident lock is free.
                let mut controller = host.try_lock().unwrap();
                match change {
                    Change::Pause => controller.pause(wall_clock(), Pause::Full),
                    Change::LockCycle => {
                        *session.lock().unwrap() = SessionContext::locked(1);
                        *session.lock().unwrap() = SessionContext::unlocked(2);
                    }
                    Change::Taint => controller.set_sensitive(vec!["test taint".into()]).unwrap(),
                }
                drop(controller);
                release.send(()).unwrap();
                assert_eq!(
                    asking.join().unwrap(),
                    Some(AskReply::Unavailable),
                    "{change:?}"
                );
            });
            assert_eq!(
                host.lock().unwrap().verify_empty_audit_details().unwrap(),
                1
            );
        }
    }

    #[test]
    fn serve_denies_query_before_snapshot_and_audits_without_payload() {
        let (server, client) = pair(Role::Ui).unwrap();
        let host = start_ask_resident().unwrap();
        host.lock()
            .unwrap()
            .set_sensitive(vec!["test taint".into()])
            .unwrap();
        let server = attach_ask(server, Arc::clone(&host), FakeAskProvider, || {
            SessionContext::unlocked(0)
        });
        let reads = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
        let read_provider = reads.provider();
        thread::scope(|scope| {
            scope.spawn(|| server.serve_one(&read_provider).unwrap());
            assert_eq!(
                client.ask("test taint", true, Duration::from_secs(3)),
                Some(AskReply::Denied)
            );
        });
        // Only the Ask outcome was recorded. A snapshot would add its own row.
        assert_eq!(
            host.lock().unwrap().verify_empty_audit_details().unwrap(),
            1
        );
    }

    #[test]
    fn serve_answers_ui_and_refuses_mcp() {
        let reads = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
        let read_provider = reads.provider();
        for (role, expected, audited_rows) in [
            (
                Role::Ui,
                Some(AskReply::Answered {
                    text: "synthetic answer".into(),
                    context_used: false,
                    fields_dropped: 0,
                }),
                2,
            ),
            (Role::Mcp, None, 0),
        ] {
            let (server, client) = pair(role).unwrap();
            let host = start_ask_resident().unwrap();
            let server = attach_ask(server, Arc::clone(&host), FakeAskProvider, || {
                SessionContext::unlocked(0)
            });
            thread::scope(|scope| {
                scope.spawn(|| server.serve_one(&read_provider).unwrap());
                assert_eq!(
                    client.ask("test query", true, Duration::from_secs(3)),
                    expected
                );
            });
            assert_eq!(
                host.lock().unwrap().verify_empty_audit_details().unwrap(),
                audited_rows
            );
        }
    }
}
