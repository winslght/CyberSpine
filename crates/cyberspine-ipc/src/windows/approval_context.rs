//! Use the accepted pipe's peer and live OS state for one approval.
use super::{Connection, GetNamedPipeClientProcessId, OpenProcessToken, verifier::process_image};
use crate::{
    ApprovalCheck, ApprovalClient,
    ApprovalFailure::{self, *},
    PeerIdentity,
    approval::focus,
    provisioning::check_server_image,
};
use cyberspine_sensing::desktop::{ForegroundWindow, session_locked};
use std::{
    io,
    mem::MaybeUninit,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::PathBuf,
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::{HANDLE, HWND, LPARAM, LUID, WAIT_TIMEOUT},
    Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_STATISTICS, TokenStatistics},
    Storage::FileSystem::SYNCHRONIZE,
    System::{
        RemoteDesktop::WTSGetActiveConsoleSessionId,
        StationsAndDesktops::{
            CloseDesktop, DESKTOP_READOBJECTS, EnumDesktopWindows, OpenInputDesktop,
        },
        Threading::{
            GetCurrentProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, WaitForSingleObject,
        },
    },
};

pub(super) fn prepare<'a>(
    stream: &'a Connection,
    peer: &PeerIdentity,
    client: ApprovalClient,
    session: u32,
) -> Result<Option<ApprovalCheck<'a>>, ApprovalFailure> {
    let expected = match client {
        // The existing GPUI host locates the resident beside its own executable.
        // Restrict this route so that it can't be selected by the WinUI peer.
        ApprovalClient::Legacy => std::env::current_exe()
            .map_err(|_| RequesterUnverified)?
            .with_file_name("cyberspine-ui-preview.exe"),
        ApprovalClient::WinUi { .. } => {
            let path = std::env::var_os("CYBERSPINE_WINUI_REVIEW_IMAGE")
                .map(PathBuf::from)
                .ok_or(WinUiNotEnabled)?;
            if !path.is_absolute()
                || path
                    .file_name()
                    .is_none_or(|name| name != "CyberSpine.WinUI.exe")
            {
                return Err(WinUiNotEnabled);
            }
            path
        }
    };
    let pid = peer.facts.pid.ok_or(RequesterUnverified)?;
    // SAFETY: no borrowed pointers. A non-null result is a new owned handle.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, 0, pid) };
    if process.is_null() {
        return Err(RequesterUnverified);
    }
    // SAFETY: transfer ownership exactly once.
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    check_server_image(&expected, process_image(&process)).map_err(|_| RequesterUnverified)?;
    check_peer(stream, &process, pid)?;

    let ApprovalClient::WinUi { window } = client else {
        return Ok(None);
    };
    let window = usize::try_from(window)
        .ok()
        .filter(|&window| window != 0)
        .ok_or(ContextUnverified)?;
    Ok(Some(Box::new(move || {
        check_peer(stream, &process, pid)?;
        // SAFETY: GetCurrentProcess returns a valid process pseudo-handle.
        let resident = logon_id(unsafe { GetCurrentProcess() }).map_err(|_| ContextUnverified)?;
        let requester = logon_id(process.as_raw_handle()).map_err(|_| ContextUnverified)?;
        if (resident.HighPart, resident.LowPart) != (requester.HighPart, requester.LowPart) {
            return Err(SessionChanged);
        }
        focus::verify(
            session_locked,
            || {
                // SAFETY: no pointers. The sentinel indicates a transition/unknown.
                let active = unsafe { WTSGetActiveConsoleSessionId() };
                (active != u32::MAX && active != 0).then_some(active == session)
            },
            || {
                ForegroundWindow::current().map(|current| {
                    current.handle() as usize == window && current.process_id() == pid
                })
            },
            || in_input_desktop(window as HWND),
        )?;
        check_peer(stream, &process, pid)
    })))
}

fn check_peer(stream: &Connection, process: &OwnedHandle, pid: u32) -> Result<(), ApprovalFailure> {
    let mut current = 0;
    // SAFETY: the stream and process handles and writable PID slot remain live.
    if unsafe { GetNamedPipeClientProcessId(stream.file.as_raw_handle(), &mut current) } == 0
        || current != pid
        || unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } != WAIT_TIMEOUT
    {
        return Err(RequesterUnverified);
    }
    Ok(())
}

fn logon_id(process: HANDLE) -> io::Result<LUID> {
    let mut token = null_mut();
    // SAFETY: the process handle is live and token is writable.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: owns the handle returned by OpenProcessToken.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut info = MaybeUninit::<TOKEN_STATISTICS>::uninit();
    let mut size = 0;
    // SAFETY: the token is live and the output buffers are writable and sized.
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenStatistics,
            info.as_mut_ptr().cast(),
            size_of::<TOKEN_STATISTICS>() as u32,
            &mut size,
        )
    };
    if ok == 0 || size as usize != size_of::<TOKEN_STATISTICS>() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the successful call filled the entire fixed-size structure.
    Ok(unsafe { info.assume_init() }.AuthenticationId)
}

fn in_input_desktop(window: HWND) -> Option<bool> {
    struct Search {
        window: HWND,
        found: bool,
    }
    unsafe extern "system" fn find(window: HWND, data: LPARAM) -> i32 {
        // SAFETY: EnumDesktopWindows invokes this synchronously with our live Search.
        let search = unsafe { &mut *(data as *mut Search) };
        if window == search.window {
            search.found = true;
            return 0;
        }
        1
    }

    // SAFETY: no pointers, and the returned desktop is closed exactly once.
    let desktop = unsafe { OpenInputDesktop(0, 0, DESKTOP_READOBJECTS) };
    if desktop.is_null() {
        return None;
    }
    let mut search = Search {
        window,
        found: false,
    };
    // SAFETY: desktop is live and search is exclusive for the synchronous callback.
    let enumerated =
        unsafe { EnumDesktopWindows(desktop, Some(find), (&mut search as *mut Search) as LPARAM) };
    // SAFETY: release the desktop returned by OpenInputDesktop.
    let closed = unsafe { CloseDesktop(desktop) };
    // Our callback deliberately stops enumeration once the target is found.
    (closed != 0 && (search.found || enumerated != 0)).then_some(search.found)
}
