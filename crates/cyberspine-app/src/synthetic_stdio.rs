//! Offline interop mode. No store paths, IPC, real sensors or client-selected clearance.
use crate::synthetic::{self, CLOCK};
use cyberspine_agent::{
    Error,
    resident::{Clock, Session},
};
use cyberspine_core::{ContextSnapshot, PrivacyLevel};
use cyberspine_mcp::{HistoryItem, Provider, SensorStatus};
use std::{
    sync::mpsc::{self, Sender},
    time::{SystemTime, UNIX_EPOCH},
};

enum Read {
    Snapshot(Sender<ContextSnapshot>),
    History(Sender<Vec<HistoryItem>>),
}

struct Synthetic(Sender<Read>);

impl Provider for Synthetic {
    fn has_history(&self) -> bool {
        true
    }

    fn snapshot(&self) -> Option<ContextSnapshot> {
        let (tx, rx) = mpsc::channel();
        self.0.send(Read::Snapshot(tx)).ok()?;
        rx.recv().ok()
    }

    fn history(&self) -> Option<Vec<HistoryItem>> {
        let (tx, rx) = mpsc::channel();
        self.0.send(Read::History(tx)).ok()?;
        rx.recv().ok()
    }

    fn sensors(&self) -> Option<Vec<SensorStatus>> {
        None
    }
}

fn now() -> Result<Clock, Error> {
    let unix_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Unavailable)?
        .as_millis()
        .try_into()
        .map_err(|_| Error::Unavailable)?;
    Ok(Clock { unix_ms, ..CLOCK })
}

fn run(reads: mpsc::Receiver<Read>) -> Result<usize, Error> {
    let clock = now()?;
    let mut host = synthetic::start_at(clock, true)?;
    if host.poll(clock)? != 3 {
        return Err(Error::Rejected);
    }

    for read in reads {
        match read {
            Read::Snapshot(reply) => {
                let _ = reply.send(host.audited_snapshot(now()?)?);
            }
            Read::History(reply) => {
                // Exercise the resident's Internal ceiling even for a trusted
                // caller supplying a higher clearance. Only synthetic data here.
                let history =
                    host.audited_history(now()?, Session::Unlocked, PrivacyLevel::Restricted)?;
                let _ = reply.send(
                    history
                        .into_iter()
                        .map(|item| HistoryItem {
                            kind: item.kind,
                            text: item.text,
                        })
                        .collect(),
                );
            }
        }
    }
    host.verify_empty_audit_details()
}

pub fn serve() -> Result<(), Box<dyn std::error::Error>> {
    // Sensor registries are thread-local. Keep the controller on its owner
    // thread and join it after rmcp releases the provider on EOF.
    let (tx, rx) = mpsc::channel();
    let owner = std::thread::spawn(move || run(rx));
    let result = cyberspine_mcp::serve_stdio(Synthetic(tx));
    let count = owner
        .join()
        .map_err(|_| "resident stopped")?
        .map_err(|_| "resident verification failed")?;
    result?;
    eprintln!("Verified {count} synthetic audit rows with null details");
    Ok(())
}
