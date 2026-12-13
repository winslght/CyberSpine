use cyberspine_agent::{
    Error, ResidentController,
    resident::{Clock, DropAudit, PendingReviews, Session},
};
use cyberspine_mcp::Provider;
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

type Owner = Arc<Mutex<ResidentController<Vec<DropAudit>>>>;

pub fn open(
    path: &Path,
    allowlist: &[u8],
    approvals: &Path,
) -> Result<(Owner, impl Provider + use<>), Error> {
    connect(path, allowlist, approvals, || Some((clock()?, session())))
}

fn connect<F: Fn() -> Option<(Clock, Session)> + Send + Sync + 'static>(
    path: &Path,
    allowlist: &[u8],
    approvals: &Path,
    observe: F,
) -> Result<(Owner, impl Provider + use<F>), Error> {
    let (start, _) = observe().ok_or(Error::Unavailable)?;
    let host = Arc::new(Mutex::new(ResidentController::open_read_host(
        start,
        Vec::new(),
        path,
        allowlist,
    )?));
    let approvals = PendingReviews::open(approvals).ok();
    let provider = ResidentController::read_provider_with_approvals(&host, approvals, observe)?;
    Ok((host, provider))
}

pub(crate) fn clock() -> Option<Clock> {
    let unix_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_millis()
        .try_into()
        .ok()?;
    Some(Clock {
        unix_ms,
        offset_minutes_east: 0,
    })
}

pub(crate) fn session() -> Session {
    #[cfg(windows)]
    match cyberspine_agent::resident::desktop::session_locked() {
        Some(false) => return Session::Unlocked,
        Some(true) => return Session::Locked,
        None => {}
    }
    Session::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;
    use cyberspine_actions::{
        ApprovalBook, IdentityDigests, OpenWorkspace, ProposalId, Registry, Source,
    };
    use cyberspine_mcp::{Disconnected, coarse_resident_status_result};
    use cyberspine_policy::Policy;
    use cyberspine_store::Store;
    use serde_json::{Value, json};
    use std::{
        num::NonZeroU128,
        path::PathBuf,
        sync::atomic::{AtomicI64, Ordering},
    };

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn host_reads_active_reviews_and_collapses_unavailable_sources() {
        let initial = clock().unwrap();
        let workspace = Scratch(std::env::temp_dir().join(format!(
            "task127-{}-{}",
            std::process::id(),
            initial.unix_ms,
        )));
        std::fs::create_dir(&workspace.0).unwrap();
        let path = workspace.0.join("resident.db");
        let ledger = workspace.0.join("approval.db");
        drop(Store::open(&path).unwrap());

        let now = Arc::new(AtomicI64::new(initial.unix_ms));
        let observe = {
            let now = Arc::clone(&now);
            move || {
                Some((
                    Clock {
                        unix_ms: now.load(Ordering::Relaxed),
                        ..initial
                    },
                    Session::Unlocked,
                ))
            }
        };
        let response = |provider: &dyn Provider| {
            serde_json::to_value(coarse_resident_status_result(
                provider.coarse_resident_status(),
            ))
            .unwrap()
        };
        let unavailable = response(&Disconnected);

        // An unlocked resident with an absent source must never report zero.
        let (owner, provider) = connect(&path, b"[]", &ledger, observe.clone()).unwrap();
        assert_eq!(response(&provider), unavailable);
        assert!(!ledger.exists());
        assert_eq!(
            owner.lock().unwrap().verify_empty_audit_details().unwrap(),
            1
        );
        drop(owner);

        let pairs = ["private-review-one", "private-review-two"]
            .map(|name| OpenWorkspace::new(name, "local").unwrap());
        let mut registry = Registry::new(1);
        for pair in &pairs {
            registry
                .register(
                    pair.clone(),
                    IdentityDigests {
                        target: [1; 32],
                        opener: [2; 32],
                    },
                )
                .unwrap();
        }
        let policy = Policy {
            approved_workspaces: pairs
                .iter()
                .map(|pair| pair.workspace_id.as_str().into())
                .collect(),
            ..Policy::default()
        };
        let mut book = ApprovalBook::open(&ledger, registry, 1000).unwrap();
        let (owner, provider) = connect(&path, b"[]", &ledger, observe).unwrap();
        let expect = |bucket: &str| {
            let data = json!({
                "state": "running",
                "pending_proposal_count_bucket": bucket,
                "last_episode_kind": null,
            });
            let result: Value = response(&provider);
            assert_eq!(
                result,
                json!({
                    "resultType": "complete",
                    "isError": false,
                    "structuredContent": data,
                    "content": [{"type": "text", "text": data.to_string()}],
                })
            );
        };
        expect("zero");
        let at = initial.unix_ms;
        let expires = at + 1000;
        let propose = |book: &mut ApprovalBook, id, pair| {
            book.port(&policy, Source::LocalMind, ProposalId(id), at, expires)
                .propose(pair)
                .unwrap();
        };
        let [first, second] = pairs;
        propose(&mut book, 1, first);
        expect("zero");
        let challenge = book
            .request_confirmation(ProposalId(1), NonZeroU128::new(1).unwrap(), at)
            .unwrap();
        expect("one");
        propose(&mut book, 2, second);
        book.request_confirmation(ProposalId(2), NonZeroU128::new(2).unwrap(), at)
            .unwrap();
        expect("two_or_more");
        let _approval = book.approve(&challenge, at).unwrap();
        expect("one");
        now.store(expires, Ordering::Relaxed);
        expect("zero");

        // A source that fails after attachment must collapse just like absence.
        let conn = rusqlite::Connection::open(&ledger).unwrap();
        conn.execute(
            "UPDATE schema_meta SET value = 'null' WHERE key = 'approval_checkpoint_v1'",
            [],
        )
        .unwrap();
        assert_eq!(response(&provider), unavailable);
        assert_eq!(
            owner.lock().unwrap().verify_empty_audit_details().unwrap(),
            8
        );
    }
}
