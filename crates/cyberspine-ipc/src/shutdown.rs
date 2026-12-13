use std::{
    io,
    sync::atomic::{AtomicBool, Ordering},
};

static STOPPING: AtomicBool = AtomicBool::new(false);
static INSTALLED: AtomicBool = AtomicBool::new(false);

/// Process-wide console cancellation for the desktop resident.
pub struct ConsoleShutdown {
    _registration: platform::Registration,
}

impl ConsoleShutdown {
    pub fn install() -> io::Result<Self> {
        if INSTALLED.swap(true, Ordering::AcqRel) {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        STOPPING.store(false, Ordering::Relaxed);
        platform::Registration::install()
            .map(|registration| Self {
                _registration: registration,
            })
            .inspect_err(|_| {
                INSTALLED.store(false, Ordering::Release);
            })
    }

    pub fn requested(&self) -> bool {
        STOPPING.load(Ordering::Relaxed)
    }
}

#[cfg(unix)]
mod platform {
    use super::*;
    pub(super) struct Registration(libc::sigaction, libc::sigaction);

    extern "C" fn stop(_: libc::c_int) {
        STOPPING.store(true, Ordering::Relaxed);
    }

    impl Registration {
        pub(super) fn install() -> io::Result<Self> {
            // SAFETY: the platform sigaction structure is initialized before
            // use. Both calls receive live input and output structures.
            unsafe {
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = stop as *const () as libc::sighandler_t;
                libc::sigemptyset(&mut action.sa_mask);
                let mut interrupt = std::mem::zeroed();
                let mut terminate = std::mem::zeroed();
                if libc::sigaction(libc::SIGINT, &action, &mut interrupt) != 0 {
                    return Err(io::Error::last_os_error());
                }
                if libc::sigaction(libc::SIGTERM, &action, &mut terminate) != 0 {
                    let error = io::Error::last_os_error();
                    libc::sigaction(libc::SIGINT, &interrupt, std::ptr::null_mut());
                    return Err(error);
                }
                Ok(Self(interrupt, terminate))
            }
        }
    }

    impl Drop for Registration {
        fn drop(&mut self) {
            // SAFETY: these are the original actions returned by sigaction.
            unsafe {
                libc::sigaction(libc::SIGINT, &self.0, std::ptr::null_mut());
                libc::sigaction(libc::SIGTERM, &self.1, std::ptr::null_mut());
            }
            INSTALLED.store(false, Ordering::Release);
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use windows_sys::Win32::System::Console::{
        CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler,
    };

    pub(super) struct Registration;

    unsafe extern "system" fn stop(event: u32) -> i32 {
        if matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT) {
            STOPPING.store(true, Ordering::Relaxed);
            return 1;
        }
        0
    }

    impl Registration {
        pub(super) fn install() -> io::Result<Self> {
            // SAFETY: the callback remains live and only writes to a static atomic.
            if unsafe { SetConsoleCtrlHandler(Some(stop), 1) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self)
        }
    }

    impl Drop for Registration {
        fn drop(&mut self) {
            // SAFETY: unregisters the same static callback.
            unsafe { SetConsoleCtrlHandler(Some(stop), 0) };
            INSTALLED.store(false, Ordering::Release);
        }
    }
}
