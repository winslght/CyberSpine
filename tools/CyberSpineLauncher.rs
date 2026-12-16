#![windows_subsystem = "windows"]

use std::{env, io, iter, process::Command};

#[link(name = "user32")]
unsafe extern "system" {
    fn MessageBoxW(window: isize, text: *const u16, caption: *const u16, flags: u32) -> i32;
}

fn launch() -> io::Result<()> {
    let launcher = env::current_exe()?;
    let root = launcher.parent().ok_or(io::ErrorKind::NotFound)?;
    let runtime = root.join("runtime");
    Command::new(runtime.join("CyberSpine.exe"))
        .args(env::args_os().skip(1))
        .current_dir(&runtime)
        .spawn()?;
    Ok(())
}

fn main() {
    if let Err(error) = launch() {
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
