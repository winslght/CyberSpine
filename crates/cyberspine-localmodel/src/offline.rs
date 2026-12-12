//! Offline streaming contract for synthetic requests. Separate from the
//! non-streaming replay Provider, which has no independent token observations.
use super::{MAX_GENERATED_TOKENS, MAX_OUTPUT, MAX_TIMEOUT, Request, Response};
use serde::Serialize;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

mod fake;
pub use fake::{Fake, Script};

const POLL: Duration = Duration::from_millis(2);
const JOIN_GRACE: Duration = Duration::from_millis(50);

/// One-shot, shared by the caller, guard and adapter for one generation.
#[derive(Clone, Default)]
pub struct Cancellation(Arc<AtomicBool>);

impl Cancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

#[derive(Clone)]
pub struct Bounds {
    pub max_tokens: u32,
    pub deadline: Instant,
    pub cancellation: Cancellation,
}

impl Bounds {
    pub fn stopped(&self) -> Option<Outcome> {
        if Instant::now() >= self.deadline {
            Some(Outcome::Deadline)
        } else if self.cancellation.is_cancelled() {
            Some(Outcome::Cancelled)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
    Completed,
    Deadline,
    Cancelled,
    UsageInvalid,
    OverCap,
    InvalidOutput,
    Unavailable,
}

/// Only serialize the outcome for audit. A failed call never carries a response.
pub struct Report {
    pub outcome: Outcome,
    pub generated_tokens: Option<u32>,
    pub response: Option<Response>,
}

impl Report {
    fn rejected(outcome: Outcome) -> Self {
        Self {
            outcome,
            generated_tokens: None,
            response: None,
        }
    }
}

pub enum Finish {
    /// Terminal marker and provider-reported generated token count.
    Complete(Option<u32>),
    Incomplete,
}

pub trait Adapter: Send + Sync + 'static {
    /// Emit exactly one fragment per generated token. Stop on false or
    /// bounds.stopped(), including during waits. Never spawn background work.
    /// Cross-checking catches accounting errors, not a provider falsifying
    /// both the token stream and its final count.
    fn generate(
        &self,
        request: Request,
        bounds: &Bounds,
        emit: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Finish;
}

fn generate(adapter: &dyn Adapter, request: Request, bounds: &Bounds) -> Report {
    let mut bytes = Vec::new();
    let mut observed = 0;
    let mut failure = None;
    let finish = adapter.generate(request, bounds, &mut |token| {
        if failure.is_some() {
            return false;
        }
        failure = if let Some(stop) = bounds.stopped() {
            Some(stop)
        } else if observed >= bounds.max_tokens {
            Some(Outcome::OverCap)
        } else if token.len() > MAX_OUTPUT - bytes.len() {
            Some(Outcome::InvalidOutput)
        } else {
            observed += 1;
            bytes.extend_from_slice(token);
            None
        };
        failure.is_none()
    });
    if let Some(code) = failure {
        return Report::rejected(code);
    }
    let reported = match finish {
        Finish::Incomplete => return Report::rejected(Outcome::InvalidOutput),
        Finish::Complete(None) => return Report::rejected(Outcome::UsageInvalid),
        Finish::Complete(Some(n)) => n,
    };
    if reported > bounds.max_tokens {
        return Report::rejected(Outcome::OverCap);
    }
    if reported == 0 || reported != observed {
        return Report::rejected(Outcome::UsageInvalid);
    }
    let Ok(response) = Response::decode(&bytes) else {
        return Report::rejected(Outcome::InvalidOutput);
    };
    Report {
        outcome: Outcome::Completed,
        generated_tokens: Some(reported),
        response: Some(response),
    }
}

pub struct Guard<A> {
    adapter: Arc<A>,
    worker: Option<JoinHandle<()>>,
    discarded: Arc<AtomicUsize>,
}

impl<A: Adapter> Guard<A> {
    pub fn new(adapter: A) -> Self {
        Self {
            adapter: Arc::new(adapter),
            worker: None,
            discarded: Arc::default(),
        }
    }

    /// Completed responses discarded after cancellation or expiry.
    pub fn discarded(&self) -> usize {
        self.discarded.load(Ordering::Acquire)
    }

    /// A stuck callback cannot be killed safely. Keep its sole slot occupied
    /// until it exits. No result queue survives a timeout.
    pub fn reap(&mut self) -> bool {
        if self
            .worker
            .as_ref()
            .is_some_and(|worker| !worker.is_finished())
        {
            return false;
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        true
    }

    pub fn run(&mut self, request: Request, mut bounds: Bounds) -> Report {
        bounds.max_tokens = bounds.max_tokens.min(MAX_GENERATED_TOKENS);
        bounds.deadline = bounds.deadline.min(Instant::now() + MAX_TIMEOUT);
        if let Some(stop) = bounds.stopped() {
            return Report::rejected(stop);
        }
        if bounds.max_tokens == 0 {
            return Report::rejected(Outcome::OverCap);
        }
        if !self.reap() {
            return Report::rejected(Outcome::Unavailable);
        }
        let adapter = self.adapter.clone();
        let call = bounds.clone();
        let discarded = self.discarded.clone();
        let (tx, rx) = mpsc::sync_channel(0);
        let Ok(worker) = thread::Builder::new().spawn(move || {
            if call.stopped().is_none() {
                let report = generate(&*adapter, request, &call);
                if let Err(err) = tx.send(report)
                    && err.0.response.is_some()
                {
                    discarded.fetch_add(1, Ordering::Release);
                }
            }
        }) else {
            return Report::rejected(Outcome::Unavailable);
        };
        self.worker = Some(worker);
        let report = loop {
            if let Some(stop) = bounds.stopped() {
                break Report::rejected(stop);
            }
            let remaining = bounds.deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(remaining.min(POLL)) {
                Ok(report) => break report,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    break Report::rejected(Outcome::Unavailable);
                }
            }
        };
        drop(rx);
        let stop = bounds.stopped();
        if stop.is_some() {
            bounds.cancellation.cancel();
        }
        self.cleanup();
        // Preserve the first stop reason and recheck before publication.
        if let Some(stop) = stop.or_else(|| bounds.stopped()) {
            if report.response.is_some() {
                self.discarded.fetch_add(1, Ordering::Release);
            }
            return Report::rejected(stop);
        }
        report
    }

    fn cleanup(&mut self) {
        let until = Instant::now() + JOIN_GRACE;
        while !self.reap() && Instant::now() < until {
            thread::sleep(POLL);
        }
    }
}

#[cfg(test)]
mod tests;
