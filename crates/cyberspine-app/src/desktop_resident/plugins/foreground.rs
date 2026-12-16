//! The existing desktop foreground fact producer and its local host adapter.
use super::super::{Clock, Error, Gate, Host};
use cyberspine_ipc::today::PluginState;

/// Admission for the foreground signal producer. A policy revocation does
/// not turn into a new opt-in while the configured switch stays in place.
pub(in super::super) fn apply(
    host: &mut Host,
    gate: &Gate,
    at: Clock,
    requested: Option<PluginState>,
) -> Result<Option<PluginState>, Error> {
    if requested == gate.plugins.foreground {
        return Ok(requested);
    }

    if let Err(error) = host.set_foreground_plugin(at, PluginState::enabled(requested)) {
        if PluginState::enabled(requested) {
            return Ok(None);
        }
        return Err(error);
    }
    Ok(requested)
}

// Each poll can consume at most one reading from the current process.
#[derive(Default)]
pub(in super::super) enum Input {
    #[default]
    Native,
    #[cfg(any(windows, test))]
    Process(Option<String>),
}

impl Input {
    pub(in super::super) fn process(app: Option<String>) -> Self {
        #[cfg(any(windows, test))]
        {
            Self::Process(app)
        }
        #[cfg(not(any(windows, test)))]
        {
            drop(app);
            Self::Native
        }
    }
}

#[cfg(any(windows, test))]
pub(in super::super) struct Source<S> {
    pub native: S,
    pub input: std::sync::Arc<std::sync::Mutex<Input>>,
}

#[cfg(any(windows, test))]
impl<S: cyberspine_sensing::desktop::PollSource> cyberspine_sensing::desktop::PollSource
    for Source<S>
{
    fn foreground_app(&mut self) -> Result<String, cyberspine_sensing::desktop::PollUnavailable> {
        use cyberspine_sensing::desktop::PollUnavailable;
        match &mut *self
            .input
            .lock()
            .map_err(|_| PollUnavailable::TemporarilyUnavailable)?
        {
            Input::Native => self.native.foreground_app(),
            Input::Process(app) => app.take().ok_or(PollUnavailable::TemporarilyUnavailable),
        }
    }

    fn idle_seconds(&mut self) -> Result<u32, cyberspine_sensing::desktop::PollUnavailable> {
        self.native.idle_seconds()
    }
}
