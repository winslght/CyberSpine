#![windows_subsystem = "windows"]

use std::{env, io, iter, process::Command};

#[link(name = "user32")]
unsafe extern "system" {
    fn MessageBoxW(window: isize, text: *const u16, caption: *const u16, flags: u32) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn QueryPerformanceCounter(value: *mut i64) -> i32;
}

fn launch(started: Option<i64>) -> io::Result<()> {
    let launcher = env::current_exe()?;
    let root = launcher.parent().ok_or(io::ErrorKind::NotFound)?;
    let runtime = root.join("runtime");
    let mut command = Command::new(runtime.join("CyberSpine.exe"));
    if let Some(ticks) = started {
        command.env("CYBERSPINE_LAUNCH_QPC", ticks.to_string());
    } else {
        command.env_remove("CYBERSPINE_LAUNCH_QPC");
    }
    command
        .args(env::args_os().skip(1))
        .current_dir(&runtime)
        .spawn()?;
    Ok(())
}

fn main() {
    let mut ticks = 0;
    // SAFETY: QPC writes one signed 64-bit value to the supplied stack slot.
    let started = (unsafe { QueryPerformanceCounter(&mut ticks) } != 0).then_some(ticks);
    if let Err(error) = launch(started) {
        let message: Vec<u16> =
            format!("无法启动 CyberSpine。请将整个压缩包解压到本机磁盘。\n\n{error}")
                .encode_utf16()
                .chain(iter::once(0))
                .collect();
        let caption: Vec<u16> = "CyberSpine".encode_utf16().chain(iter::once(0)).collect();
        // The null-terminated strings are owned by this stack frame for the call.
        unsafe { MessageBoxW(0, message.as_ptr(), caption.as_ptr(), 0x10) };
        std::process::exit(1);
    }
}
