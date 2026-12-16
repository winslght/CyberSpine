//! A watchdog kills the plugin's group when the resident closes its last
//! pipe writer, including when the resident itself is killed.
use super::{Child, Command, io};
use std::os::{
    fd::{AsRawFd, FromRawFd, OwnedFd},
    unix::process::CommandExt,
};

pub(in super::super) struct Tree {
    writer: Option<OwnedFd>,
    watchdog: libc::pid_t,
}

impl Tree {
    pub(in super::super) fn spawn(command: &mut Command) -> io::Result<(Child, Self)> {
        let mut pipe = [0; 2];
        // CLOEXEC prevents the package and its descendants retaining the writer.
        if unsafe { libc::pipe2(pipe.as_mut_ptr(), libc::O_CLOEXEC) } == -1 {
            return Err(io::Error::last_os_error());
        }
        let (reader, writer) =
            unsafe { (OwnedFd::from_raw_fd(pipe[0]), OwnedFd::from_raw_fd(pipe[1])) };
        let max_fd = unsafe { libc::sysconf(libc::_SC_OPEN_MAX) }.max(1024) as libc::c_int;
        let watchdog = unsafe { libc::fork() };
        if watchdog == -1 {
            return Err(io::Error::last_os_error());
        }
        if watchdog == 0 {
            // Use only raw syscalls in the child of the multithreaded resident.
            unsafe { watch(reader.as_raw_fd(), max_fd) };
        }
        drop(reader);
        let tree = Self {
            writer: Some(writer),
            watchdog,
        };
        let fd = tree.writer.as_ref().expect("watchdog writer").as_raw_fd();
        command.process_group(0);
        unsafe {
            command.pre_exec(move || {
                // std::process assigns the group before pre_exec. Register it
                // before plugin code can run, while the CLOEXEC writer is live.
                let pid = libc::getpid().to_ne_bytes();
                if libc::write(fd, pid.as_ptr().cast(), pid.len()) != pid.len() as isize {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn()?;
        Ok((child, tree))
    }

    pub(in super::super) fn kill(&mut self) {
        if self.writer.take().is_some() {
            loop {
                let result = unsafe { libc::waitpid(self.watchdog, std::ptr::null_mut(), 0) };
                if result >= 0 || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                    break;
                }
            }
        }
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        self.kill();
    }
}

unsafe fn watch(reader: libc::c_int, max_fd: libc::c_int) -> ! {
    unsafe {
        let reader_unsigned = reader as libc::c_uint;
        if (reader_unsigned > 0
            && libc::syscall(libc::SYS_close_range, 0u32, reader_unsigned - 1, 0u32) != 0)
            || libc::syscall(libc::SYS_close_range, reader_unsigned + 1, u32::MAX, 0u32) != 0
        {
            for fd in 0..max_fd {
                if fd != reader {
                    libc::close(fd);
                }
            }
        }
        let mut pid_bytes = [0u8; size_of::<libc::pid_t>()];
        let mut filled = 0;
        while filled < pid_bytes.len() {
            let rest = &mut pid_bytes[filled..];
            let count = libc::read(reader, rest.as_mut_ptr().cast(), rest.len());
            if count > 0 {
                filled += count as usize;
            } else if count == 0 || *libc::__errno_location() != libc::EINTR {
                libc::_exit(0);
            }
        }
        let group = libc::pid_t::from_ne_bytes(pid_bytes);
        let mut byte = 0u8;
        loop {
            let count = libc::read(reader, (&mut byte as *mut u8).cast(), 1);
            if count == 0 || (count < 0 && *libc::__errno_location() != libc::EINTR) {
                break;
            }
        }
        if group > 0 {
            libc::kill(-group, libc::SIGKILL);
        }
        libc::_exit(0);
    }
}
