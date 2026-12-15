//! Translate resident-owned decisions and receipts for the WinUI page.
use crate::{ui_client, write_json};
use cyberspine_ipc::{
    ActionReceipt, ApprovalFailure, DismissalActionKind, DismissalReply, DismissalRequest,
    ExecutionFailure,
};
use serde::Serialize;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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

fn decide(image: PathBuf, id: u128, decision: Decision) -> &'static str {
    const NO_REPLY: &str = "没有收到后台回复，请查看最新建议和打开记录。";
    let Some(client) = ui_client(image) else {
        return "暂时连不上后台，请稍后刷新。";
    };
    let client = client.with_frame_timeout(Duration::from_secs(1));
    if matches!(decision, Decision::Approve) {
        return match client.approve(id) {
            Some(Ok(receipt)) => Receipt::from(receipt).text,
            Some(Err(ApprovalFailure::ExpiredProposal)) => "这条建议已过期。",
            Some(Err(ApprovalFailure::ClosedProposal | ApprovalFailure::UnknownProposal)) => {
                "这条建议已不再等待确认。"
            }
            Some(Err(ApprovalFailure::Blocked)) => "后台暂时不允许打开这个工作区。",
            Some(Err(ApprovalFailure::Unavailable)) => "后台暂时无法处理批准，请稍后刷新。",
            Some(Err(ApprovalFailure::ReceiptUnavailable)) => {
                "后台未能确认结果已保存，请查看打开记录和资源管理器。"
            }
            None => NO_REPLY,
        };
    }

    let Ok(elapsed) = SystemTime::now().duration_since(UNIX_EPOCH) else {
        return "系统时间不可用，未提交决定。";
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
}

/// Sends one decision about the exact proposal ID. Returns a JSON string.
/// # Safety
/// The caller owns a writable, exclusive output buffer of at least capacity bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cyberspine_decide_v1(
    id_low: u64,
    id_high: u64,
    operation: u32,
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
    unsafe { write_json(output, capacity, |image| decide(image, id, decision)) }
}
