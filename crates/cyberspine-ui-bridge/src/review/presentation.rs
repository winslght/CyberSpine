//! Project the same workspace outcome into approval feedback and recent records.
use cyberspine_ipc::{ActionReceipt, ExecutionFailure};
use serde::Serialize;

#[derive(Serialize)]
pub(crate) struct Receipt {
    at_ms: i64,
    text: &'static str,
}

impl From<ActionReceipt> for Receipt {
    fn from(receipt: ActionReceipt) -> Self {
        let text = match receipt.result {
            Ok(()) => "已批准这一次。资源管理器已接受打开请求。",
            Err(ExecutionFailure::DirectoryMissing) => {
                "打开失败，文件夹已不存在。请确认文件夹是否已移动，并更新登记。"
            }
            Err(ExecutionFailure::IdentityChanged) => {
                "打开失败，登记的文件夹已被替换。请核对现在的文件夹，再重新登记。"
            }
            Err(ExecutionFailure::DirectoryUnavailable) => {
                "打开失败，无法核对登记的文件夹。请在资源管理器里确认它还能访问。"
            }
            Err(ExecutionFailure::AuthorizationFailed) => {
                "打开前的检查没通过。你可以手动打开文件夹，或回到待确认页等新的建议。"
            }
            Err(ExecutionFailure::ApprovalExpired) => {
                "打开前确认时间已到，这次批准已失效。你可以手动打开文件夹，或等新的建议。"
            }
            Err(ExecutionFailure::OpenFailed) => {
                "打开失败，资源管理器返回了错误。请在资源管理器里手动打开该文件夹。"
            }
            Err(ExecutionFailure::PlatformUnavailable) => {
                "系统暂时无法打开文件夹。请稍后在资源管理器里手动打开。"
            }
            Err(ExecutionFailure::Ignored) => "这条建议已跳过，未打开文件夹。",
            Err(ExecutionFailure::TimedOut) => "等待时间已到，未打开文件夹。",
        };
        Self {
            at_ms: receipt.at_ms,
            text,
        }
    }
}

#[derive(Serialize)]
pub(crate) struct DecisionReply {
    pub(super) message: &'static str,
    pub(super) basis: Option<&'static str>,
}

impl From<&'static str> for DecisionReply {
    fn from(message: &'static str) -> Self {
        Self {
            message,
            basis: None,
        }
    }
}

impl From<ActionReceipt> for DecisionReply {
    fn from(receipt: ActionReceipt) -> Self {
        Receipt::from(receipt).text.into()
    }
}
