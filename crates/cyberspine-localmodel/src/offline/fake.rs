//! Synthetic two-token escalation. No transport or tokenizer required.
use super::{Adapter, Bounds, Finish, POLL, Request};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

pub enum Script {
    /// Two generated tokens, with arbitrary final accounting.
    Report(Option<u32>),
    Slow(Duration),
    /// Withhold the terminal marker until after cancellation or expiry.
    IgnoreCancel,
    PartialStall,
    NoFinish,
    Oversized,
}

pub struct Fake {
    script: Script,
    started: mpsc::SyncSender<()>,
    stopped: AtomicBool,
}

impl Fake {
    /// A bounded notification lets tests cancel during generation without
    /// relying on thread startup timing. It fires just before a scripted wait.
    pub fn new(script: Script) -> (Self, mpsc::Receiver<()>) {
        let (started, rx) = mpsc::sync_channel(1);
        (
            Self {
                script,
                started,
                stopped: AtomicBool::new(false),
            },
            rx,
        )
    }

    pub fn observed_stop(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }
}

impl Adapter for Fake {
    fn generate(&self, _: Request, bounds: &Bounds, emit: &mut dyn FnMut(&[u8]) -> bool) -> Finish {
        self.stopped.store(false, Ordering::Release);
        if !emit(br#"{"assessment":"peak","#) {
            return Finish::Incomplete;
        }
        if matches!(self.script, Script::Slow(_) | Script::PartialStall) {
            let start = Instant::now();
            let _ = self.started.try_send(());
            loop {
                if bounds.stopped().is_some() {
                    self.stopped.store(true, Ordering::Release);
                    return Finish::Incomplete;
                }
                if let Script::Slow(delay) = self.script
                    && start.elapsed() >= delay
                {
                    break;
                }
                thread::sleep(POLL);
            }
        }
        if !emit(br#""decision":"escalate"}"#) {
            return Finish::Incomplete;
        }
        match self.script {
            Script::Report(n) => Finish::Complete(n),
            Script::IgnoreCancel => {
                let _ = self.started.try_send(());
                while bounds.stopped().is_none() {
                    thread::sleep(POLL);
                }
                thread::sleep(Duration::from_millis(10));
                Finish::Complete(Some(2))
            }
            Script::Oversized => {
                let _ = emit(&[b' '; super::MAX_OUTPUT]);
                Finish::Complete(Some(3))
            }
            Script::NoFinish | Script::PartialStall => Finish::Incomplete,
            Script::Slow(_) => Finish::Complete(Some(2)),
        }
    }
}
