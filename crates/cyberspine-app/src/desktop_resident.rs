use cyberspine_agent::{
    Error, ResidentController,
    resident::{
        Clock, DropAudit, Session,
        desktop::{POLL_INTERVAL, PollSelection, WindowsPollSource, session_locked},
    },
};
use std::{
    process::ExitCode,
    thread,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

pub fn serve(args: &[String]) -> ExitCode {
    let mut selected = PollSelection::default();
    for arg in args {
        match arg.as_str() {
            "--sense-foreground" => selected.foreground = true,
            "--sense-idle" => selected.idle = true,
            _ => {
                eprintln!("Usage: cyberspine --agent --serve [--sense-foreground] [--sense-idle]");
                return ExitCode::from(2);
            }
        }
    }
    match run(selected) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => {
            eprintln!("Desktop resident stopped after a local error");
            ExitCode::FAILURE
        }
    }
}

fn run(selected: PollSelection) -> Result<(), Error> {
    let start = Instant::now();
    let mut host = ResidentController::start_with_desktop(
        clock()?,
        Vec::<DropAudit>::new(),
        WindowsPollSource,
        selected,
    )?;
    println!(
        "Desktop resident running. Foreground enabled: {}. Idle enabled: {}.",
        selected.foreground, selected.idle
    );
    loop {
        let session = if selected.foreground || selected.idle {
            match session_locked() {
                Some(false) => Session::Unlocked,
                Some(true) => Session::Locked,
                None => Session::Unknown,
            }
        } else {
            Session::Unknown
        };
        let previous = host.desktop_status().wake_decision;
        let admitted =
            host.poll_with_session(clock()?, start.elapsed().as_millis() as i64, session)?;
        if admitted != 0 {
            println!("Desktop facts admitted: {admitted}");
        }
        if let Some(wake) = host.desktop_status().wake_decision
            && Some(wake) != previous
        {
            println!("Desktop wake {} ({})", wake.decision(), wake.code());
        }
        thread::sleep(POLL_INTERVAL);
    }
}

fn clock() -> Result<Clock, Error> {
    Ok(Clock {
        unix_ms: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|elapsed| elapsed.as_millis().try_into().ok())
            .ok_or(Error::Unavailable)?,
        offset_minutes_east: 0,
    })
}
