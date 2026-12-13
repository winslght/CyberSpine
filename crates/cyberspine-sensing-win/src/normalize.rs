use super::{Session, TimestampMs};
use serde_json::{Value, json};

pub(super) fn foreground(path: &[u16]) -> Option<Value> {
    let tail = path.rsplit(|&c| c == 92 || c == 47).next()?;
    let app = String::from_utf16(tail).ok()?;
    if app.len() <= 4
        || !app.to_ascii_lowercase().ends_with(".exe")
        || app.contains([':', '<', '>', '"', '|', '?', '*'])
        || app.chars().any(char::is_control)
    {
        return None;
    }
    Some(json!({"app": app}))
}

pub(super) fn idle(now: u32, last: u32) -> Option<Value> {
    let ms = now.wrapping_sub(last);
    // Treat backwards ticks and ambiguous intervals over half a cycle as unknown.
    (ms <= i32::MAX as u32).then(|| json!({"idle_ms": ms}))
}

pub(super) fn power(ac: u8, flag: u8, percent: u8) -> Option<Value> {
    let online = match ac {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    };
    let present = (flag != 255).then_some(flag & 128 == 0);
    let charge = (present != Some(false) && percent <= 100).then_some(percent);
    (online.is_some() || present.is_some() || charge.is_some()).then(|| {
        json!({
            "ac_online": online, "battery_present": present, "battery_percent": charge
        })
    })
}

pub(super) fn memory(percent: u32) -> Option<Value> {
    (percent <= 100).then(|| json!({"memory_percent": percent}))
}

pub(super) fn cpu(session: &Session, now: TimestampMs, times: Option<[u64; 3]>) -> Option<Value> {
    let (previous, old) = std::mem::replace(
        &mut *session.baseline.lock().unwrap_or_else(|e| e.into_inner()),
        times.map(|t| (now, t)),
    )?;
    let [idle, kernel, user] = times?;
    if !(1..=5_000).contains(&now.checked_sub(previous)?) {
        return None;
    }
    let kernel_delta = kernel.checked_sub(old[1])?;
    let user_delta = user.checked_sub(old[2])?;
    let total = kernel_delta.checked_add(user_delta)?;
    // Kernel time includes idle, so even a plausible total can mask a bad sample.
    let busy = kernel_delta
        .checked_sub(idle.checked_sub(old[0])?)?
        .checked_add(user_delta)?;
    let percent = busy.checked_mul(100)?.checked_div(total)?;
    Some(json!({"cpu_percent": percent}))
}
