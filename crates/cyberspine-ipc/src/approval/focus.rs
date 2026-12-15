use super::ApprovalFailure::{self, *};

/// The reads are lazy so a locked or inactive session needs no window lookups.
pub(crate) fn verify(
    mut locked: impl FnMut() -> Option<bool>,
    mut console_matches: impl FnMut() -> Option<bool>,
    mut foreground_matches: impl FnMut() -> Option<bool>,
    in_input_desktop: impl FnOnce() -> Option<bool>,
) -> Result<(), ApprovalFailure> {
    let mut check_live = || {
        if locked().ok_or(ContextUnverified)? {
            return Err(ScreenLocked);
        }
        require(console_matches(), SessionChanged)?;
        require(foreground_matches(), WindowChanged)
    };
    check_live()?;
    require(in_input_desktop(), DesktopChanged)?;
    check_live()
}

fn require(read: Option<bool>, mismatch: ApprovalFailure) -> Result<(), ApprovalFailure> {
    match read {
        Some(true) => Ok(()),
        Some(false) => Err(mismatch),
        None => Err(ContextUnverified),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_every_read_and_distinguishes_known_mismatches() {
        let verified = [Some(false), Some(true), Some(true), Some(true)];
        let run = |[lock, session, window, desktop]: [Option<bool>; 4]| {
            verify(|| lock, || session, || window, || desktop)
        };
        assert_eq!(run(verified), Ok(()));
        for (i, failure) in [ScreenLocked, SessionChanged, WindowChanged, DesktopChanged]
            .into_iter()
            .enumerate()
        {
            let mut reads = verified;
            reads[i] = verified[i].map(|value| !value);
            assert_eq!(run(reads), Err(failure));
            reads[i] = None;
            assert_eq!(run(reads), Err(ContextUnverified));
        }
    }

    #[test]
    fn refuses_state_changes_during_a_sample() {
        for after in [Some(false), None] {
            let mut foreground = [Some(true), after].into_iter();
            assert_eq!(
                verify(
                    || Some(false),
                    || Some(true),
                    || foreground.next().unwrap(),
                    || Some(true)
                ),
                Err(if after.is_some() {
                    WindowChanged
                } else {
                    ContextUnverified
                })
            );
        }
        assert_eq!(
            verify(
                || Some(true),
                || unreachable!(),
                || unreachable!(),
                || unreachable!()
            ),
            Err(ScreenLocked)
        );
    }
}
