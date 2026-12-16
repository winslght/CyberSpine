//! Translate resident-owned decisions and receipts for the WinUI page.
use crate::{resident_image, ui_client, write_json};
use cyberspine_ipc::{
    ActionReceipt, ApprovalFailure, ControlState, DismissalActionKind, DismissalReply,
    DismissalRequest, ExecutionFailure, TrialReply,
};
use serde::Serialize;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Asks the resident to create one trial confirmation, with no workspace selector.
/// 1: started; -1: no UI client; -2: invalid resident configuration; -3: caught panic;
/// -4: workspace unavailable; -5: busy; -6: paused or pausing; -7: resident declined as
/// unavailable; -8: no valid trial reply (the outcome could not be confirmed).
#[unsafe(no_mangle)]
pub extern "C" fn cyberspine_start_confirmation_trial_v1() -> i32 {
    std::panic::catch_unwind(|| {
        let Ok(image) = resident_image() else {
            return -2;
        };
        let Some(client) = ui_client(image) else {
            return -1;
        };
        let client = client.with_frame_timeout(Duration::from_secs(1));
        match client.start_confirmation_trial() {
            Some(TrialReply::Started) => 1,
            Some(TrialReply::WorkspaceUnavailable) => -4,
            Some(TrialReply::Busy) => -5,
            Some(TrialReply::Unavailable) => {
                match client.control_status().map(|status| status.state) {
                    Some(ControlState::Paused | ControlState::Pausing) => -6,
                    _ => -7,
                }
            }
            None => -8,
        }
    })
    .unwrap_or(-3)
}

#[derive(Serialize)]
pub(crate) struct Receipt {
    at_ms: i64,
    text: &'static str,
}

impl From<ActionReceipt> for Receipt {
    fn from(receipt: ActionReceipt) -> Self {
        let text = match receipt.result {
            Ok(()) => "资源管理器已接受打开请求。",
            Err(ExecutionFailure::DirectoryMissing) => "打开失败，文件夹已不存在。",
            Err(ExecutionFailure::IdentityChanged) => "打开失败，登记的文件夹已被替换。",
            Err(ExecutionFailure::DirectoryUnavailable) => "打开失败，无法核对登记的文件夹。",
            Err(ExecutionFailure::AuthorizationFailed) => "后台未允许打开文件夹。",
            Err(ExecutionFailure::ApprovalExpired) => "批准在打开前已过期。",
            Err(ExecutionFailure::OpenFailed) => "打开失败，资源管理器返回了错误。",
            Err(ExecutionFailure::PlatformUnavailable) => "系统暂时无法打开文件夹。",
            Err(ExecutionFailure::Ignored) => "这条建议已跳过，未打开文件夹。",
            Err(ExecutionFailure::TimedOut) => "建议已过期，未打开文件夹。",
        };
        Self {
            at_ms: receipt.at_ms,
            text,
        }
    }
}

#[derive(Clone, Copy)]
enum Decision {
    Approve,
    Ignore,
    Reject,
}

#[derive(Serialize)]
struct DecisionReply {
    message: &'static str,
    basis: Option<&'static str>,
}

impl From<&'static str> for DecisionReply {
    fn from(message: &'static str) -> Self {
        Self {
            message,
            basis: None,
        }
    }
}

fn approval_refusal(reason: ApprovalFailure) -> DecisionReply {
    use ApprovalFailure::*;
    let (message, basis) = match reason {
        ExpiredProposal => (
            "这条建议已过期，未打开文件夹。",
            "后台按自己记录的截止时间检查了这条建议。",
        ),
        ClosedProposal | UnknownProposal => {
            ("这条建议已不再等待确认。", "后台找不到仍可批准的这条建议。")
        }
        Blocked => (
            "后台暂时不允许打开这个工作区。",
            "打开前须允许处理建议，并能核对已登记的文件夹。",
        ),
        Unavailable => (
            "后台暂时无法处理批准，请稍后刷新。",
            "后台无法完成批准前的检查，因此停止处理。",
        ),
        ReceiptUnavailable => return "后台未能确认结果已保存，请查看打开记录和资源管理器。".into(),
        WinUiNotEnabled => (
            "后台无法确定配套 WinUI 客户端的位置，未打开文件夹。",
            "后台默认使用同目录的 CyberSpine.WinUI.exe。开发环境另指定位置时，需要使用完整路径。",
        ),
        RequesterUnverified => (
            "无法确认请求来自已指定的客户端，未打开文件夹。",
            "后台向 Windows 核对了连接进程的身份和存活状态。",
        ),
        ScreenLocked => (
            "电脑已锁屏，未打开文件夹。",
            "Windows 报告当前会话处于锁定状态。解锁后回到待确认页。",
        ),
        SessionChanged => (
            "当前登录环境不符合批准条件，未打开文件夹。",
            "客户端须与后台属于同一次登录，而且该会话须在本机控制台活动。",
        ),
        DesktopChanged => (
            "待确认窗口已离开当前可操作的桌面，未打开文件夹。",
            "Windows 当前接收输入的桌面找不到这个窗口。",
        ),
        WindowChanged => (
            "待确认窗口已不在前台，未打开文件夹。",
            "后台向 Windows 核对了前台窗口及其所属进程。请切回待确认页。",
        ),
        ContextUnverified => (
            "暂时无法确认窗口或登录状态，未打开文件夹。",
            "后台未能从 Windows 取得完整读数。请回到待确认页后再试。",
        ),
    };
    DecisionReply {
        message,
        basis: Some(basis),
    }
}

fn decide(image: PathBuf, id: u128, decision: Decision, window: u64) -> DecisionReply {
    const NO_REPLY: &str = "没有收到后台回复，请查看最新建议和打开记录。";
    let Some(client) = ui_client(image) else {
        return "暂时连不上后台，请稍后刷新。".into();
    };
    let client = client.with_frame_timeout(Duration::from_secs(1));
    if matches!(decision, Decision::Approve) {
        return match client.approve_winui(id, window) {
            Some(Ok(receipt)) => Receipt::from(receipt).text.into(),
            Some(Err(reason)) => approval_refusal(reason),
            None => NO_REPLY.into(),
        };
    }

    let Ok(elapsed) = SystemTime::now().duration_since(UNIX_EPOCH) else {
        return "系统时间不可用，未提交决定。".into();
    };
    let request = DismissalRequest {
        proposal_id: id,
        action_kind: DismissalActionKind::OpenWorkspace,
        timestamp_ms: elapsed.as_millis() as i64,
    };
    let (reply, confirmed) = match decision {
        Decision::Ignore => (client.dismiss(request), "已忽略，未打开文件夹。"),
        Decision::Reject => (client.reject_review(request), "已拒绝，未打开文件夹。"),
        Decision::Approve => unreachable!(),
    };
    match reply {
        Some(DismissalReply::Ack) => confirmed,
        Some(DismissalReply::Rejected(_)) => "后台未能接受这次决定，请刷新确认建议状态。",
        None => NO_REPLY,
    }
    .into()
}

/// Sends one decision about the exact proposal ID. Returns a JSON object. The window is an untrusted WinUI HWND hint.
/// # Safety
/// The caller owns a writable, exclusive output buffer of at least capacity bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cyberspine_decide_v2(
    id_low: u64,
    id_high: u64,
    operation: u32,
    window: u64,
    output: *mut u8,
    capacity: u32,
) -> i32 {
    let decision = match operation {
        1 => Decision::Approve,
        2 => Decision::Ignore,
        3 => Decision::Reject,
        _ => return -1,
    };
    let id = (u128::from(id_high) << 64) | u128::from(id_low);
    // SAFETY: same output buffer contract as write_json.
    unsafe {
        write_json(output, capacity, |image| {
            decide(image, id, decision, window)
        })
    }
}
