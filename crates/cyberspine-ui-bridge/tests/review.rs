#[path = "../src/review/presentation.rs"]
mod presentation;

use cyberspine_ipc::{ActionReceipt, DismissalActionKind, ExecutionFailure};
use presentation::{DecisionReply, Receipt};

#[test]
fn success_describes_one_approval_and_the_reported_result() {
    let receipt = ActionReceipt {
        proposal_id: 1,
        action_kind: DismissalActionKind::OpenWorkspace,
        at_ms: 1_800_000_000_000,
        result: Ok(()),
    };
    let history = serde_json::to_value(Receipt::from(receipt)).unwrap();
    let decision = serde_json::to_value(DecisionReply::from(receipt)).unwrap();

    assert_eq!(history["text"], "已批准这一次。资源管理器已接受打开请求。");
    assert_eq!(decision["message"], history["text"]);
    assert_eq!(history["at_ms"], receipt.at_ms);
}

#[test]
fn execution_failure_has_a_reason_and_next_step_in_both_winui_replies() {
    use ExecutionFailure::*;

    for (reason, explanation, next_step) in [
        (DirectoryMissing, "文件夹已不存在", "更新登记"),
        (IdentityChanged, "文件夹已被替换", "重新登记"),
        (DirectoryUnavailable, "无法核对", "确认它还能访问"),
        (AuthorizationFailed, "打开前的检查没通过", "回到待确认页"),
        (
            ApprovalExpired,
            "打开前确认时间已到，这次批准已失效",
            "等新的建议",
        ),
        (OpenFailed, "资源管理器返回了错误", "手动打开该文件夹"),
        (
            PlatformUnavailable,
            "系统暂时无法打开",
            "稍后在资源管理器里手动打开",
        ),
    ] {
        let receipt = ActionReceipt {
            proposal_id: 1,
            action_kind: DismissalActionKind::OpenWorkspace,
            at_ms: 1_800_000_000_000,
            result: Err(reason),
        };
        let history = serde_json::to_value(Receipt::from(receipt)).unwrap();
        let decision = serde_json::to_value(DecisionReply::from(receipt)).unwrap();
        let message = decision["message"].as_str().unwrap();
        assert!(message.contains(explanation), "{reason:?}: {message}");
        assert!(message.contains(next_step), "{reason:?}: {message}");
        assert_eq!(decision["message"], history["text"]);
        assert_eq!(history["at_ms"], receipt.at_ms);
    }
}
