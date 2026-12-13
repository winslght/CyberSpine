use super::{Connection, ConnectionEvent};
use crate::{
    Connector, FRAME_TIMEOUT, ReadClient, Request, Response, Role, VERSION, View, write_frame,
};
use cyberspine_ui::ask::{AskAnswer, AskError, AskPhase, AskState, AskSubmission};
use std::{io, num::NonZeroU128, sync::mpsc};

struct Endpoint(
    Result<Vec<u8>, io::ErrorKind>,
    mpsc::Sender<ConnectionEvent>,
);

impl Connector for Endpoint {
    type Stream = Connection;

    fn connect(&self) -> io::Result<Connection> {
        let frame = self.0.as_ref().map_err(|&kind| io::Error::from(kind))?;
        Ok(Connection::with_input(Some(frame.clone()), &self.1))
    }
}

fn response(result: View) -> Vec<u8> {
    let mut frame = Vec::new();
    write_frame(
        &mut frame,
        &Response {
            version: VERSION,
            result,
        },
        crate::MAX_RESPONSE,
    )
    .unwrap();
    frame
}

fn submission(include_context: bool) -> (AskState, AskSubmission) {
    let mut state = AskState::new(NonZeroU128::MIN);
    state.connect().unwrap();
    state.compose("test question".into()).unwrap();
    state.set_include_context(include_context).unwrap();
    let submission = state.submit(100, 0).unwrap();
    (state, submission)
}

fn client(
    reply: Result<Vec<u8>, io::ErrorKind>,
) -> (ReadClient<Endpoint>, mpsc::Receiver<ConnectionEvent>) {
    let (out, sent) = mpsc::channel();
    (
        ReadClient {
            endpoint: Endpoint(reply, out),
            role: Role::Ui,
            timeout: FRAME_TIMEOUT,
            token: [2; 32],
        },
        sent,
    )
}

#[test]
fn answer_preserves_context_flag_and_uses_remaining_budget() {
    for include_context in [false, true] {
        let (mut state, submission) = submission(include_context);
        let (client, sent) = client(Ok(response(View::AskAnswered {
            text: "test answer".into(),
            context_used: include_context,
            fields_dropped: 1,
        })));
        client
            .dispatch_ask(submission, 10)
            .deliver(&mut state, 20)
            .unwrap();
        assert_eq!(
            state.phase(),
            &AskPhase::Answered(AskAnswer {
                text: "test answer".into(),
                context_used: include_context,
                fields_dropped: 1,
            })
        );
        let ConnectionEvent::Closed(frame) = sent.try_recv().unwrap() else {
            panic!("expected a written request");
        };
        let request: Request = serde_json::from_slice(&frame[4..]).unwrap();
        assert_eq!(request.method, "ask");
        assert_eq!(request.token, [2; 32]);
        assert_eq!(request.query.as_deref(), Some("test question"));
        assert_eq!(request.include_context, include_context);
        assert_eq!(request.deadline_ms, Some(90));
    }
}

#[test]
fn refusal_timeout_unavailability_and_malformed_are_distinct() {
    let timeout = AskPhase::TimedOut { local: false };
    for (reply, phase) in [
        (Ok(response(View::AskDenied)), AskPhase::Denied),
        (Ok(response(View::AskBusy)), AskPhase::Busy),
        (
            Ok(response(View::AskTimedOut)),
            AskPhase::TimedOut { local: false },
        ),
        (Err(io::ErrorKind::TimedOut), timeout),
        (Ok(response(View::Unavailable)), AskPhase::Unavailable),
        (Err(io::ErrorKind::PermissionDenied), AskPhase::Unavailable),
    ] {
        let (mut state, submission) = submission(false);
        client(reply)
            .0
            .dispatch_ask(submission, 0)
            .deliver(&mut state, 1)
            .unwrap();
        assert_eq!(state.phase(), &phase);
    }
    for frame in [response(View::Ready), b"\0\0\0\x02{}".to_vec()] {
        let (mut state, submission) = submission(false);
        assert_eq!(
            client(Ok(frame))
                .0
                .dispatch_ask(submission, 0)
                .deliver(&mut state, 1),
            Err(AskError::InvalidAnswer)
        );
        assert!(matches!(state.phase(), AskPhase::InvalidAnswer { .. }));
    }
}

#[test]
fn completion_is_discarded_after_cancel_or_expiry() {
    for (now_ms, phase) in [
        (10, AskPhase::CancelledLocally),
        (100, AskPhase::TimedOut { local: true }),
    ] {
        let (mut state, submission) = submission(false);
        let completion = client(Ok(response(View::AskAnswered {
            text: "late answer".into(),
            context_used: false,
            fields_dropped: 0,
        })))
        .0
        .dispatch_ask(submission, 0);
        if now_ms == 10 {
            let _ = state.cancel().unwrap();
        } else {
            let _ = state.expire(now_ms).unwrap();
        }
        assert_eq!(
            completion.deliver(&mut state, now_ms),
            Err(AskError::ReplyDiscarded)
        );
        assert_eq!(state.discarded_replies(), 1);
        assert_eq!(state.phase(), &phase);
    }
}
