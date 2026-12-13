use crate::{
    Adapter, Api, ApprovedDispatch, Cancellation, Clock, Error, Origin, ProviderId, Route, Scheme,
    TimeoutMs, Transport, TransportError,
    http::valid_bearer,
    wire::{MAX_BRIEF_REQUEST_BYTES, valid_brief_model},
};
use std::{env, ffi::OsString, fmt, net::Ipv4Addr, time::Duration};

pub(crate) mod curl;

pub const BASE_URL_ENV: &str = "CYBERSPINE_TOPBRAIN_BASE_URL";
pub const MODEL_ENV: &str = "CYBERSPINE_TOPBRAIN_MODEL";
pub const API_KEY_ENV: &str = "CYBERSPINE_TOPBRAIN_API_KEY";

/// A fixed, environment-configured route for disclosure-gated coarse briefs.
pub struct EnvHttp {
    provider: ProviderId,
    origin: Origin,
    endpoint: String,
    model: String,
    key: Bearer,
}

struct Bearer(String);

impl EnvHttp {
    /// Read all three settings once. A missing or empty setting returns
    /// `NotConfigured`. This performs no I/O beyond reading the environment.
    pub fn from_env(provider: ProviderId) -> Result<Self, Error> {
        Self::from_settings(
            provider,
            [BASE_URL_ENV, MODEL_ENV, API_KEY_ENV].map(env::var_os),
        )
    }

    fn from_settings(
        provider: ProviderId,
        [base, model, key]: [Option<OsString>; 3],
    ) -> Result<Self, Error> {
        let present = |value: Option<OsString>| value.filter(|value| !value.is_empty());
        let (Some(base), Some(model), Some(key)) = (present(base), present(model), present(key))
        else {
            return Err(Error::NotConfigured);
        };
        let base = base
            .into_string()
            .map_err(|_| Error::InvalidConfiguration)?;
        let model = model
            .into_string()
            .map_err(|_| Error::InvalidConfiguration)?;
        let key = key.into_string().map_err(|_| Error::InvalidCredential)?;
        if !valid_bearer(&key) {
            return Err(Error::InvalidCredential);
        }
        if !valid_brief_model(&model) {
            return Err(Error::InvalidConfiguration);
        }
        let (origin, endpoint) = parse_base(&base)?;
        Ok(Self {
            provider,
            origin,
            endpoint,
            model,
            key: Bearer(key),
        })
    }

    pub fn into_adapter<C: Clock>(
        self,
        clock: C,
        cancel: Cancellation,
        timeout: TimeoutMs,
    ) -> Adapter<Self, C> {
        Adapter {
            recipient: self.provider,
            origin: self.origin.clone(),
            api: Api::ChatCompletions,
            model: self.model.clone(),
            transport: self,
            clock,
            cancel,
            timeout,
        }
    }

    pub(crate) fn model(&self) -> &str {
        &self.model
    }
}

impl fmt::Debug for EnvHttp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EnvHttp").finish_non_exhaustive()
    }
}

fn parse_base(base: &str) -> Result<(Origin, String), Error> {
    let invalid = Error::InvalidConfiguration;
    if base.len() > 2048 {
        return Err(invalid);
    }
    let (scheme, default_port, rest) = if let Some(rest) = base.strip_prefix("https://") {
        (Scheme::Https, 443, rest)
    } else if let Some(rest) = base.strip_prefix("http://") {
        (Scheme::Http, 80, rest)
    } else {
        return Err(invalid);
    };
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let (host, port) = if let Some((host, port)) = authority.split_once(':') {
        if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
            return Err(invalid);
        }
        (host, port.parse().map_err(|_| invalid)?)
    } else {
        (authority, default_port)
    };

    let ipv4 = host.parse::<Ipv4Addr>().ok();
    if scheme == Scheme::Http && !ipv4.is_some_and(|ip| ip.is_loopback()) {
        return Err(invalid);
    }
    // Exclude alternate numeric spellings that curl could interpret as IPv4.
    if ipv4.is_none() {
        let last = host.rsplit('.').next().unwrap_or_default();
        if last.bytes().all(|b| b.is_ascii_digit()) || last.to_ascii_lowercase().starts_with("0x") {
            return Err(invalid);
        }
    }
    let origin = Origin::new(scheme, host, port).map_err(|_| invalid)?;
    if path.starts_with('/') {
        return Err(invalid);
    }
    let path = path.strip_suffix('/').unwrap_or(path);
    if !path.is_empty()
        && path.split('/').any(|segment| {
            segment.is_empty()
                || matches!(segment, "." | "..")
                || !segment
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
        })
    {
        return Err(invalid);
    }
    let protocol = if scheme == Scheme::Https {
        "https"
    } else {
        "http"
    };
    let base_path = if path.is_empty() {
        String::new()
    } else {
        format!("/{path}")
    };
    let endpoint = format!(
        "{protocol}://{}:{port}{base_path}/chat/completions",
        origin.host()
    );
    Ok((origin, endpoint))
}

// The fact-projection entry point cannot reach this transport.
pub(crate) struct BriefSink<'a>(pub(crate) &'a EnvHttp);

impl Transport for BriefSink<'_> {
    fn route(&self) -> Route<'_> {
        Route::Direct(self.0.provider, &self.0.origin)
    }

    fn send(&mut self, dispatch: ApprovedDispatch<'_>) -> Result<Vec<u8>, TransportError> {
        dispatch.deliver(self.route(), |api, body, remaining_ms, cancel| {
            if api != Api::ChatCompletions {
                return Err(TransportError::Refused);
            }
            if body.len() > MAX_BRIEF_REQUEST_BYTES {
                return Err(TransportError::TooLarge);
            }
            curl::post(
                curl::Post {
                    url: &self.0.endpoint,
                    scheme: self.0.origin.scheme,
                    authorization: &format!("Bearer {}", self.0.key.0),
                    body,
                    success: 200..=200,
                },
                Duration::from_millis(remaining_ms),
                cancel,
                curl::system_curl,
            )
            .map(|(_, body)| body)
            .map_err(|error| match error {
                TransportError::Unavailable => TransportError::Offline,
                error => error,
            })
        })
    }
}

#[cfg(test)]
mod tests;
