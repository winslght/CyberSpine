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

// Only the executable basename crosses the sensor interface. The HWND and
// PID stay local to the existing Windows foreground lookup.
#[cfg(windows)]
pub(in super::super) struct WindowsSource;

#[cfg(windows)]
impl cyberspine_sensing::desktop::PollSource for WindowsSource {
    fn foreground_app(&mut self) -> Result<String, cyberspine_sensing::desktop::PollUnavailable> {
        cyberspine_sensing::desktop::WindowsPollSource.foreground_app()
    }

    fn idle_seconds(&mut self) -> Result<u32, cyberspine_sensing::desktop::PollUnavailable> {
        cyberspine_sensing::desktop::WindowsPollSource.idle_seconds()
    }
}
