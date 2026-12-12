use cyberspine_cognition::{
    Error, HistoricalEvidence, HistoricalMind, LocalMind, LocalMindInput, LocalMindOutput,
};
use cyberspine_resident::governor::ModelCaps;
use std::time::Instant;

/// Trusted transport adapter. Install hard generation and cancellation
/// bounds before dispatch and report usage for this call only. A synchronous
/// Rust callback cannot itself be preempted by the controller.
pub trait Metered {
    fn set_bounds(&mut self, generated_tokens: u32, deadline: Instant) -> Result<(), Error>;
    fn generated_tokens(&self) -> Option<u32>;
}

pub(super) struct Limited<'a, M>(pub &'a mut M, pub ModelCaps, pub &'a dyn Fn() -> bool);

impl<M: Metered> Limited<'_, M> {
    fn run(
        &mut self,
        call: impl FnOnce(&mut M) -> Result<LocalMindOutput, Error>,
    ) -> Result<LocalMindOutput, Error> {
        let deadline = Instant::now() + self.1.timeout;
        self.0.set_bounds(self.1.generated_tokens, deadline)?;
        if Instant::now() >= deadline {
            return Err(Error::LimitExceeded);
        }
        let output = call(self.0)?;
        if self
            .0
            .generated_tokens()
            .is_none_or(|n| n > self.1.generated_tokens)
            || Instant::now() >= deadline
        {
            return Err(Error::LimitExceeded);
        }
        if !(self.2)() {
            return Err(Error::Privacy);
        }
        Ok(output)
    }
}

impl<M: Metered + LocalMind> LocalMind for Limited<'_, M> {
    fn perceive(&mut self, input: LocalMindInput<'_>) -> Result<LocalMindOutput, Error> {
        self.run(|mind| mind.perceive(input))
    }
}

impl<M: Metered + HistoricalMind> HistoricalMind for Limited<'_, M> {
    fn reflect(
        &mut self,
        input: LocalMindInput<'_>,
        history: &[HistoricalEvidence],
    ) -> Result<LocalMindOutput, Error> {
        self.run(|mind| mind.reflect(input, history))
    }
}
