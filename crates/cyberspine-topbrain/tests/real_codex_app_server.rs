use cyberspine_topbrain::{
    Cancellation,
    dialogue::codex::{CodexSession, RecordTool, Source},
};
use std::{env, time::Duration};

#[test]
#[ignore = "requires an installed Codex; opt in separately to one real model turn"]
fn real_codex_app_server() {
    let cancel = Cancellation::default();
    let discovery = CodexSession::discover(
        "你是 CyberSpine 的兼容性测试助手，只能通过登记的只读工具读取测试记录。",
        None,
        Duration::from_secs(15),
        &cancel,
    );
    println!("rejected candidates={:?}", discovery.rejected);
    let mut session = discovery
        .session
        .expect("installed Codex must pass discovery and handshake");
    println!(
        "source={:?} version={}",
        session.source(),
        session.version()
    );
    assert_eq!(session.source(), Source::Installed);
    if env::var("CYBERSPINE_CODEX_SMOKE_TURN").as_deref() != Ok("1") {
        println!("turn/start not sent (set CYBERSPINE_CODEX_SMOKE_TURN=1 to opt in)");
        return;
    }

    let marker = "纸飞机";
    let mut fixture_delivered = false;
    let reply = session
        .ask_turn(
            "请用只读工具查今天的测试活动，只回复记录中的代号。",
            Duration::from_secs(60),
            &cancel,
            || Ok(()),
            &mut |tool, deliver| {
                if tool != RecordTool::TodayActivity || fixture_delivered {
                    return Ok(false);
                }
                deliver("今日测试活动的代号是纸飞机。")?;
                fixture_delivered = true;
                Ok(true)
            },
        )
        .expect("real Codex must complete the single model turn");
    println!("turn completed fixture_delivered={fixture_delivered}");
    assert!(
        fixture_delivered,
        "model did not call the today activity tool"
    );
    assert!(
        reply.contains(marker),
        "reply did not contain the fixture marker"
    );
    // Print only the confirmed fixture text, never the full provider reply.
    println!("reply excerpt={marker}");
}
