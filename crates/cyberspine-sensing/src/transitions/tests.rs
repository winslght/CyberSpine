use super::*;

#[test]
fn first_observations_and_steady_states_are_silent() {
    let mut detector = TransitionDetector::default();
    for at_ms in [0, 500, 1_000, 10_000] {
        assert_eq!(detector.observe_power(at_ms, PowerState::Ac), None);
        assert_eq!(
            detector.observe_network(at_ms, NetworkState::Connected),
            None
        );
    }
}

#[test]
fn sustained_changes_emit_once_per_signal() {
    let mut detector = TransitionDetector::default();
    assert_eq!(detector.observe_power(0, PowerState::Ac), None);
    assert_eq!(detector.observe_network(0, NetworkState::Connected), None);
    assert_eq!(detector.observe_power(100, PowerState::Battery), None);
    assert_eq!(
        detector.observe_network(200, NetworkState::Disconnected),
        None
    );
    assert_eq!(detector.observe_power(1_099, PowerState::Battery), None);
    assert_eq!(
        detector.observe_power(1_100, PowerState::Battery),
        Some(TransitionEpisode {
            from: PowerState::Ac,
            to: PowerState::Battery,
            confirmed_at_ms: 1_100,
        })
    );
    assert_eq!(
        detector.observe_network(1_200, NetworkState::Disconnected),
        Some(TransitionEpisode {
            from: NetworkState::Connected,
            to: NetworkState::Disconnected,
            confirmed_at_ms: 1_200,
        })
    );
    assert_eq!(detector.observe_power(2_200, PowerState::Battery), None);
    assert_eq!(
        detector.observe_network(2_200, NetworkState::Disconnected),
        None
    );
}

#[test]
fn brief_flaps_are_suppressed_before_and_after_confirmation() {
    let mut detector = TransitionDetector::default();
    let episodes: Vec<_> = [
        (0, PowerState::Battery),
        (100, PowerState::Ac),
        (900, PowerState::Battery),
        (950, PowerState::Ac),
        (1_100, PowerState::Ac),
        (1_950, PowerState::Ac),
        (2_000, PowerState::Battery),
        (2_900, PowerState::Ac),
        (4_000, PowerState::Ac),
    ]
    .into_iter()
    .filter_map(|(at_ms, state)| detector.observe_power(at_ms, state))
    .collect();
    assert_eq!(
        episodes,
        [TransitionEpisode {
            from: PowerState::Battery,
            to: PowerState::Ac,
            confirmed_at_ms: 1_950,
        }]
    );
}

#[test]
fn unknown_gaps_never_emit_or_confirm_a_pending_change() {
    let mut detector = TransitionDetector::default();
    let episodes: Vec<_> = [
        (0, NetworkState::Unknown),
        (1_000, NetworkState::Disconnected),
        (2_000, NetworkState::Unknown),
        (3_000, NetworkState::Disconnected),
        (4_000, NetworkState::Connected),
        (5_000, NetworkState::Unknown),
        (6_000, NetworkState::Connected),
        (6_999, NetworkState::Connected),
        (7_000, NetworkState::Connected),
    ]
    .into_iter()
    .filter_map(|(at_ms, state)| detector.observe_network(at_ms, state))
    .collect();
    assert_eq!(
        episodes,
        [TransitionEpisode {
            from: NetworkState::Disconnected,
            to: NetworkState::Connected,
            confirmed_at_ms: 7_000,
        }]
    );
}
