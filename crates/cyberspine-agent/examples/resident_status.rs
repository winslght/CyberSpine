//! Offline stdio smoke host. Only the fixed in-memory fixture is unlocked.
//! A real host must supply its own fresh trusted session on every request.
use cyberspine_agent::resident::{
    Session,
    synthetic::{self, CLOCK},
};
use cyberspine_core::ContextSnapshot;
use cyberspine_mcp::{Provider, ResidentStatus, SensorStatus, serve_stdio};
use std::sync::mpsc::{Sender, channel};

struct Synthetic(Sender<Sender<ResidentStatus>>);

impl Provider for Synthetic {
    fn has_resident_status(&self) -> bool {
        true
    }

    fn resident_status(&self) -> Option<ResidentStatus> {
        let (tx, rx) = channel();
        self.0.send(tx).ok()?;
        rx.recv().ok()
    }

    fn snapshot(&self) -> Option<ContextSnapshot> {
        None
    }

    fn sensors(&self) -> Option<Vec<SensorStatus>> {
        None
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (tx, rx) = channel();
    // The resident and its sensor registry stay on their owning thread.
    let provider = Synthetic(tx);
    let owner = std::thread::spawn(move || {
        let mut host = synthetic::start()?;
        for reply in rx {
            if let Ok(status) = host.audited_status(CLOCK, Session::Unlocked) {
                let _ = reply.send(status);
            }
        }
        host.verify_empty_audit_details()
    });
    let result = serve_stdio(provider);
    let rows = owner
        .join()
        .map_err(|_| "resident stopped")?
        .map_err(|_| "resident verification failed")?;
    eprintln!("Verified {rows} synthetic audit rows with null details");
    result
}
