use cyberspine_actions::{
    ApprovalBook, Challenge, Error as ActionError, IdentityDigests, OpenWorkspace, ProposalId,
    Registry, Source,
};
use cyberspine_agent::Error;
use cyberspine_policy::Policy;
use std::{num::NonZeroU128, path::Path};

const REVIEW_MS: i64 = 60_000;

pub(super) struct WorkspaceReviews {
    book: ApprovalBook,
    action: OpenWorkspace,
    review_policy: Policy,
    pending: Option<(i64, Challenge)>,
}

impl WorkspaceReviews {
    pub(super) fn open(path: &Path) -> Result<Self, Error> {
        // Reserve an unnamed review identity. It has no resolver, display name,
        // or executable target. The existing generic card disables approval.
        let action = OpenWorkspace::new("unresolved-workspace", "review-only")
            .map_err(|_| Error::Unavailable)?;
        let mut registry = Registry::new(1);
        registry
            .register(
                action.clone(),
                IdentityDigests {
                    target: [0; 32],
                    opener: [0; 32],
                },
            )
            .map_err(|_| Error::Unavailable)?;
        let review_policy = Policy {
            approved_workspaces: [action.workspace_id.as_str().to_owned()].into(),
            ..Policy::default()
        };
        Ok(Self {
            book: ApprovalBook::open(path, registry, REVIEW_MS).map_err(|_| Error::Unavailable)?,
            action,
            review_policy,
            pending: None,
        })
    }

    pub(super) fn observe(&mut self, now: i64, edge: bool) -> Result<(), Error> {
        self.pending.take_if(|(expires, _)| now >= *expires);
        if !edge || self.pending.is_some() {
            return Ok(());
        }
        let expires = now.checked_add(REVIEW_MS).ok_or(Error::Unavailable)?;
        let id = ProposalId(random_id()?.get());
        let nonce = random_id()?;
        let result = self
            .book
            // The existing LocalMind source also covers deterministic local proposals.
            .port(&self.review_policy, Source::LocalMind, id, now, expires)
            .propose(self.action.clone())
            .and_then(|()| self.book.request_confirmation(id, nonce, now));
        self.book.drain_events();
        match result {
            Ok(challenge) => self.pending = Some((expires, challenge)),
            Err(ActionError::ScopeBusy | ActionError::CoolingDown | ActionError::RateLimited) => {}
            Err(_) => return Err(Error::Unavailable),
        }
        Ok(())
    }
}

fn random_id() -> Result<NonZeroU128, Error> {
    let mut bytes = [0; 16];
    fill_random(&mut bytes)?;
    NonZeroU128::new(u128::from_ne_bytes(bytes)).ok_or(Error::Unavailable)
}

#[cfg(unix)]
fn fill_random(bytes: &mut [u8; 16]) -> Result<(), Error> {
    use std::{fs::File, io::Read};

    File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(bytes))
        .map_err(|_| Error::Unavailable)
}

#[cfg(windows)]
fn fill_random(bytes: &mut [u8; 16]) -> Result<(), Error> {
    use std::{ffi::c_void, ptr};

    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 2;
    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptGenRandom(algorithm: *mut c_void, buffer: *mut u8, size: u32, flags: u32) -> i32;
    }

    // The system provider requires a null handle. The buffer covers all size bytes.
    let status = unsafe {
        BCryptGenRandom(
            ptr::null_mut(),
            bytes.as_mut_ptr(),
            bytes.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    (status == 0).then_some(()).ok_or(Error::Unavailable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop_resident::{Host, poll_at};
    use cyberspine_agent::resident::{
        Clock, PendingReviews, Session,
        desktop::{PollSelection, PollSource, PollUnavailable},
    };
    use cyberspine_mcp::Provider;
    use cyberspine_store::approvals::{Ledger, Transition};
    use std::{
        collections::VecDeque,
        path::PathBuf,
        sync::{
            Arc, Mutex,
            atomic::{AtomicI64, Ordering},
        },
        time::{SystemTime, UNIX_EPOCH},
    };

    struct Samples(VecDeque<&'static str>);

    impl PollSource for Samples {
        fn foreground_app(&mut self) -> Result<String, PollUnavailable> {
            Ok(self.0.pop_front().unwrap().into())
        }

        fn idle_seconds(&mut self) -> Result<u32, PollUnavailable> {
            Ok(0)
        }
    }

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn gated_foreground_episodes_create_one_review_per_cooldown() {
        let initial = super::super::clock().unwrap();
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "cyberspine-rule136-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos(),
        )));
        std::fs::create_dir(&scratch.0).unwrap();
        let path = scratch.0.join("approval.db");
        let mut reviews = WorkspaceReviews::open(&path).unwrap();
        let host = Arc::new(Mutex::new(
            Host::start_with_desktop(
                initial,
                vec![],
                Samples(
                    [
                        "A.exe", "B.exe", "B.exe", "C.exe", "C.exe", "D.exe", "E.exe",
                    ]
                    .into(),
                ),
                PollSelection {
                    foreground: true,
                    idle: true,
                },
            )
            .unwrap(),
        ));
        let elapsed = Arc::new(AtomicI64::new(0));
        let at = move |ms| Clock {
            unix_ms: initial.unix_ms + ms,
            ..initial
        };
        let provider = Host::read_provider_with_approvals(
            &host,
            Some(PendingReviews::open(&path).unwrap()),
            {
                let elapsed = elapsed.clone();
                move || Some((at(elapsed.load(Ordering::Relaxed)), Session::Unlocked))
            },
        )
        .unwrap();
        let ledger = Ledger::open(&path).unwrap();
        for (ms, expected, proposed) in [
            (0, "zero", 0),
            (1_000, "one", 1),
            (2_000, "one", 1),
            (3_000, "one", 1),
            (4_000, "one", 1),
            (1_000 + REVIEW_MS, "zero", 1),
            (2_000 + REVIEW_MS, "one", 2),
        ] {
            poll_at(
                &mut host.lock().unwrap(),
                at(ms),
                ms,
                Session::Unlocked,
                Some(&mut reviews),
            )
            .unwrap();
            elapsed.store(ms, Ordering::Relaxed);
            let status = provider.coarse_resident_status().unwrap();
            assert_eq!(
                serde_json::to_value(status).unwrap()["pending_proposal_count_bucket"],
                expected,
                "poll at {ms}"
            );
            assert_eq!(
                ledger
                    .records()
                    .unwrap()
                    .iter()
                    .filter(|record| matches!(
                        record.metadata.transition,
                        Transition::Proposed { .. }
                    ))
                    .count(),
                proposed,
                "poll at {ms}",
            );
        }
    }
}
