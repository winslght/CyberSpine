use super::*;
use crate::deepseek::{
    DraftRequestError, DraftResponseError, parse_draft_response, shape_draft_request,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DraftDispatchError {
    NotConfigured,
    Request(DraftRequestError),
    Dispatch(Error),
    Timeout,
    Transport(TransportError),
    Response(DraftResponseError),
}

impl From<Error> for DraftDispatchError {
    fn from(error: Error) -> Self {
        match error {
            Error::Timeout => Self::Timeout,
            error => Self::Dispatch(error),
        }
    }
}

impl<T: Transport, C: Clock> GatedProvider<'_, Option<T>, C> {
    /// Send one reviewed DeepSeek draft through the configured Chat Completions
    /// transport. Use `None` when the caller lacks an endpoint or credential.
    /// The caller supplies the current draft age and its exclusive local expiry.
    /// The transport enforces the remaining deadline and bounds the reply.
    pub fn plan_deepseek_draft(
        &mut self,
        draft: Option<DraftHandoff>,
        expires_at_ms: TimestampMs,
    ) -> Result<Vec<Advice>, DraftDispatchError> {
        let at = self.provider.clock.now_ms();
        let result = self
            .sensitive
            .during_plan(|| self.plan_deepseek_draft_once(draft, at, expires_at_ms));
        if matches!(
            result,
            Err(DraftDispatchError::Dispatch(Error::DisclosureBlocked)
                | DraftDispatchError::Request(
                    DraftRequestError::DisclosureBlocked
                        | DraftRequestError::Handoff(DraftHandoffError::DisclosureBlocked)
                ))
        ) {
            (self.on_block)(at);
        }
        (self.audit)(if result.is_ok() {
            DispatchAudit::ResponseReceived(at)
        } else {
            DispatchAudit::Failed(at)
        });
        result
    }

    fn plan_deepseek_draft_once(
        &mut self,
        draft: Option<DraftHandoff>,
        at: TimestampMs,
        expires_at_ms: TimestampMs,
    ) -> Result<Vec<Advice>, DraftDispatchError> {
        let adapter = &mut *self.provider;
        let transport = adapter
            .transport
            .as_mut()
            .ok_or(DraftDispatchError::NotConfigured)?;
        if adapter.api != Api::ChatCompletions {
            return Err(Error::InvalidInput.into());
        }
        if !(1..=60_000).contains(&adapter.timeout.0) {
            return Err(Error::InvalidBudget.into());
        }
        let budget = Budget {
            clock: &adapter.clock,
            start: adapter.clock.elapsed_ms(),
            timeout_ms: u64::from(adapter.timeout.0),
        };
        let check = || {
            if adapter.cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            budget.remaining()?;
            let now = adapter.clock.now_ms();
            if now < at || now >= expires_at_ms {
                return Err(Error::Expired);
            }
            Ok(())
        };
        check()?;
        let scope = PlanScope::current();
        let body =
            shape_draft_request(draft, &adapter.model).map_err(DraftDispatchError::Request)?;
        let approval = Approval::seal_bytes(
            adapter.recipient,
            &adapter.origin,
            adapter.api,
            expires_at_ms,
            body.into_boxed_slice(),
            self.approve,
        )?;
        let dispatch = ApprovedDispatch {
            approval,
            budget: &budget,
            cancel: &adapter.cancel,
            scope: &scope,
            created_ms: at,
        };
        dispatch.validate(transport.route())?;
        let reply = transport.send(dispatch).map_err(|error| match error {
            TransportError::MissingCredential => DraftDispatchError::NotConfigured,
            TransportError::Timeout => DraftDispatchError::Timeout,
            error => DraftDispatchError::Transport(error),
        })?;
        check()?;
        let advice = parse_draft_response(&reply).map_err(DraftDispatchError::Response)?;
        check()?;
        Ok(advice)
    }
}

#[cfg(test)]
mod tests;
