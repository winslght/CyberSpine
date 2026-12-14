use super::*;
use crate::deepseek::{MODEL, origin};

const NOW: TimestampMs = 100;
const EXPIRY: TimestampMs = 300;
const RECIPIENT: ProviderId = ProviderId(1);
const INPUT: Option<DraftHandoff> = Some(DraftHandoff {
    category: DraftCategory::Escalate,
    reason: DraftReason::OfflineSustained,
    duration: DraftDuration::OneMinuteOrMore,
    age: DraftAge::UnderOneSecond,
});
const RESPONSE: &[u8] = br#"{"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"{\"authority\":\"no_execution_authority\",\"recommendations\":[\"ask_user\",\"review_evidence\"]}"}}]}"#;

struct FixedClock;

impl Clock for FixedClock {
    fn now_ms(&self) -> TimestampMs {
        NOW
    }

    fn elapsed_ms(&self) -> u64 {
        0
    }
}

struct FakeTransport {
    recipient: ProviderId,
    origin: Origin,
    response: Option<Result<Vec<u8>, TransportError>>,
    sent: Option<(Vec<u8>, u64)>,
}

impl FakeTransport {
    fn new(response: Result<Vec<u8>, TransportError>) -> Self {
        Self {
            recipient: RECIPIENT,
            origin: origin(),
            response: Some(response),
            sent: None,
        }
    }
}

impl Transport for FakeTransport {
    fn route(&self) -> Route<'_> {
        Route::Direct(self.recipient, &self.origin)
    }

    fn send(&mut self, dispatch: ApprovedDispatch<'_>) -> Result<Vec<u8>, TransportError> {
        dispatch.deliver(
            Route::Direct(self.recipient, &self.origin),
            |api, body, remaining_ms, _| {
                assert!(api == Api::ChatCompletions);
                self.sent = Some((body.to_vec(), remaining_ms));
                self.response.take().expect("only one send per attempt")
            },
        )
    }
}

fn adapter(transport: Option<FakeTransport>) -> Adapter<Option<FakeTransport>, FixedClock> {
    Adapter {
        recipient: RECIPIENT,
        origin: origin(),
        api: Api::ChatCompletions,
        model: MODEL.into(),
        transport,
        clock: FixedClock,
        cancel: Cancellation::default(),
        timeout: TimeoutMs(500),
    }
}

fn run(
    adapter: &mut Adapter<Option<FakeTransport>, FixedClock>,
    expiry: TimestampMs,
    approve: &mut dyn FnMut(&Review<'_>) -> bool,
) -> Result<Vec<Advice>, DraftDispatchError> {
    GatedProvider {
        provider: adapter,
        sensitive: &TaintSet::default(),
        approve,
        audit: &mut |_| {},
        on_block: &mut |_| {},
    }
    .plan_deepseek_draft(INPUT, expiry)
}

#[test]
fn sends_exact_reviewed_202_bytes_once_and_returns_ordered_advice() {
    let expected = shape_draft_request(INPUT, MODEL).unwrap();
    let mut adapter = adapter(Some(FakeTransport::new(Ok(RESPONSE.to_vec()))));
    let mut reviewed = 0;
    let result = run(&mut adapter, EXPIRY, &mut |review| {
        reviewed += 1;
        assert!(review.provider == RECIPIENT && review.origin == &origin());
        assert_eq!(review.expires_at_ms, EXPIRY);
        assert_eq!(review.payload, expected);
        true
    });
    assert_eq!(reviewed, 1);
    assert_eq!(result, Ok(vec![Advice::AskUser, Advice::ReviewEvidence]));
    assert_eq!(
        adapter.transport.unwrap().sent,
        Some((expected, EXPIRY.abs_diff(NOW)))
    );
}

#[test]
fn unconfigured_transport_skips_review_and_returns_no_advice() {
    assert_eq!(
        run(&mut adapter(None), EXPIRY, &mut |_| panic!("no review")),
        Err(DraftDispatchError::NotConfigured)
    );
}

#[test]
fn reports_each_transport_failure_without_retrying() {
    for (error, expected) in [
        (TransportError::Timeout, DraftDispatchError::Timeout),
        (
            TransportError::Refused,
            DraftDispatchError::Transport(TransportError::Refused),
        ),
        (
            TransportError::Offline,
            DraftDispatchError::Transport(TransportError::Offline),
        ),
        (
            TransportError::MissingCredential,
            DraftDispatchError::NotConfigured,
        ),
    ] {
        let mut adapter = adapter(Some(FakeTransport::new(Err(error))));
        assert_eq!(run(&mut adapter, EXPIRY, &mut |_| true), Err(expected));
        let fake = adapter.transport.unwrap();
        assert!(fake.sent.is_some() && fake.response.is_none());
    }
}

#[test]
fn preserves_each_202_response_error() {
    for (body, expected) in [
        (b"".as_slice(), DraftResponseError::Empty),
        (b"{", DraftResponseError::Malformed),
        (
            br#"{"choices":[{"finish_reason":"content_filter","message":{"role":"assistant","content":null}}]}"#,
            DraftResponseError::Refused,
        ),
    ] {
        let mut adapter = adapter(Some(FakeTransport::new(Ok(body.to_vec()))));
        assert_eq!(
            run(&mut adapter, EXPIRY, &mut |_| true),
            Err(DraftDispatchError::Response(expected))
        );
    }
}

#[test]
fn expired_or_invalid_requests_never_reach_the_transport() {
    let mut adapter = adapter(Some(FakeTransport::new(Ok(RESPONSE.to_vec()))));
    assert_eq!(
        run(&mut adapter, NOW, &mut |_| panic!("expired before review")),
        Err(DraftDispatchError::Dispatch(Error::Expired))
    );
    adapter.model.clear();
    assert_eq!(
        run(&mut adapter, EXPIRY, &mut |_| panic!(
            "invalid before review"
        )),
        Err(DraftDispatchError::Request(DraftRequestError::InvalidModel))
    );
    assert!(adapter.transport.unwrap().sent.is_none());
}

#[test]
fn disclosure_denial_and_wrong_route_never_reach_the_transport() {
    let mut adapter = adapter(Some(FakeTransport::new(Ok(RESPONSE.to_vec()))));
    assert_eq!(
        run(&mut adapter, EXPIRY, &mut |_| false),
        Err(DraftDispatchError::Dispatch(Error::DisclosureBlocked))
    );
    adapter.transport.as_mut().unwrap().recipient = ProviderId(2);
    assert_eq!(
        run(&mut adapter, EXPIRY, &mut |_| true),
        Err(DraftDispatchError::Dispatch(Error::ProviderMismatch))
    );
    assert!(adapter.transport.unwrap().sent.is_none());
}
