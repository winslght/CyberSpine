//! Exercise the public API without the agent's unit-test reviewer.
use cyberspine_agent::{
    Error, ResidentController,
    resident::{
        Consent, Settings,
        synthetic::{self, CLOCK},
    },
};
use cyberspine_ui::settings_confirmation::{SettingsReview, SyntheticReviewer};
use std::time::Duration;

#[test]
fn demo_authority_cannot_be_recovered_or_transferred() {
    let mut demo = synthetic::start().unwrap();
    let enabled = demo.settings().clone();
    let disabled = enabled
        .import(
            &enabled.export().replace("power=true", "power=false"),
            Consent::Absent,
        )
        .unwrap();
    demo.apply_settings(CLOCK, disabled, None).unwrap();

    let mut fresh = ResidentController::new(CLOCK, None, Duration::ZERO, Vec::new()).unwrap();
    fresh.start(CLOCK);
    let limbs = Settings::default()
        .import(
            &Settings::default()
                .export()
                .replace("limbs=false", "limbs=true"),
            Consent::Explicit,
        )
        .unwrap();

    let reviewer = SyntheticReviewer::default();
    for (host, candidate) in [(&mut demo, enabled), (&mut fresh, limbs)] {
        let before = host.settings().clone();
        assert!(
            reviewer
                .simulate(host.review_settings(&candidate), CLOCK.unix_ms)
                .is_none()
        );
        let copy = SettingsReview::new(&candidate, reviewer.revision());
        let witness = reviewer.simulate(copy, CLOCK.unix_ms).unwrap();
        assert!(matches!(
            host.apply_settings(CLOCK, candidate, Some(witness)),
            Err(Error::Rejected)
        ));
        assert_eq!(host.settings(), &before);
    }
}
