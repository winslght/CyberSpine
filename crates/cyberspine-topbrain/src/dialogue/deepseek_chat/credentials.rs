use super::{API_KEY_ENV, ChatError, valid_bearer};
use cyberspine_secrets::{Handle, ProviderIdentity, Secret, SecretStore, StoreError};
use cyberspine_secrets_win::CredentialManager;
use std::{env, ffi::OsString};

#[cfg(windows)]
mod windows_environment;

// Stable identity for the built-in DeepSeek route at api.deepseek.com and
// the single user-selected account. Slot 1 is reserved for its dialogue key.
fn handle() -> Handle {
    Handle::new(
        ProviderIdentity(u128::from_be_bytes(*b"deepseek.com/api")),
        1,
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyStatus {
    Stored,
    Environment,
    Missing,
    InvalidStored,
    InvalidEnvironment,
    Unavailable,
}

impl KeyStatus {
    pub fn configuration(self) -> Result<(), ChatError> {
        match self {
            Self::Stored | Self::Environment => Ok(()),
            problem => Err(problem.chat_error()),
        }
    }

    pub(super) fn chat_error(self) -> ChatError {
        match self {
            Self::Missing => ChatError::NotConfigured,
            Self::InvalidStored | Self::InvalidEnvironment => ChatError::InvalidCredential,
            _ => ChatError::Unavailable,
        }
    }
}

pub fn key_status() -> KeyStatus {
    match resolve() {
        Ok((source, _)) | Err(source) => source,
    }
}

/// Presence is independent of the credential store's precedence and key validity.
pub fn environment_key_present() -> bool {
    #[cfg(windows)]
    return windows_environment::present();
    #[cfg(not(windows))]
    env::var_os(API_KEY_ENV).is_some_and(|value| !value.is_empty())
}

pub fn save_key(bytes: &[u8]) -> Result<(), StoreError> {
    save(&mut CredentialManager, bytes)
}

pub fn clear_key() -> Result<(), StoreError> {
    clear(&mut CredentialManager)
}

pub(super) fn resolve() -> Result<(KeyStatus, Secret), KeyStatus> {
    resolve_from(&CredentialManager, || {
        environment_key(env::var_os(API_KEY_ENV), || {
            #[cfg(windows)]
            return windows_environment::read();
            #[cfg(not(windows))]
            Ok(None)
        })
    })
}

fn valid(bytes: &[u8]) -> bool {
    std::str::from_utf8(bytes).is_ok_and(valid_bearer)
}

fn save(store: &mut impl SecretStore, bytes: &[u8]) -> Result<(), StoreError> {
    if !valid(bytes) {
        return Err(StoreError::InvalidSize);
    }
    store.put(handle(), Secret::new(bytes.into())?)
}

fn clear(store: &mut impl SecretStore) -> Result<(), StoreError> {
    match store.delete(handle()) {
        Err(StoreError::Missing) => Ok(()),
        result => result,
    }
}

fn resolve_from(
    store: &impl SecretStore,
    environment: impl FnOnce() -> Result<Option<Secret>, KeyStatus>,
) -> Result<(KeyStatus, Secret), KeyStatus> {
    match store.get(handle()) {
        Ok(key) if valid(key.expose()) => return Ok((KeyStatus::Stored, key)),
        Ok(_) | Err(StoreError::InvalidSize) => return Err(KeyStatus::InvalidStored),
        Err(StoreError::Missing | StoreError::Unsupported) => {}
        Err(_) => return Err(KeyStatus::Unavailable),
    }
    let key = environment()?.ok_or(KeyStatus::Missing)?;
    if !valid(key.expose()) {
        return Err(KeyStatus::InvalidEnvironment);
    }
    Ok((KeyStatus::Environment, key))
}

fn environment_key(
    process: Option<OsString>,
    persisted: impl FnOnce() -> Result<Option<Secret>, KeyStatus>,
) -> Result<Option<Secret>, KeyStatus> {
    match process.filter(|value| !value.is_empty()) {
        Some(value) => Secret::new(value.into_encoded_bytes().into_boxed_slice())
            .map(Some)
            .map_err(|_| KeyStatus::InvalidEnvironment),
        None => persisted(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct TestStore {
        value: Option<Secret>,
        unavailable: bool,
    }

    impl SecretStore for TestStore {
        fn get(&self, key: Handle) -> Result<Secret, StoreError> {
            assert_eq!(key, handle());
            if self.unavailable {
                return Err(StoreError::Unavailable);
            }
            let value = self.value.as_ref().ok_or(StoreError::Missing)?;
            Secret::new(value.expose().into())
        }

        fn put(&mut self, key: Handle, value: Secret) -> Result<(), StoreError> {
            assert_eq!(key, handle());
            self.value = Some(value);
            Ok(())
        }

        fn delete(&mut self, key: Handle) -> Result<(), StoreError> {
            assert_eq!(key, handle());
            self.value.take().map(|_| ()).ok_or(StoreError::Missing)
        }
    }

    #[test]
    fn current_store_wins_and_changes_apply_on_the_next_read() {
        let mut store = TestStore::default();
        let environment = || environment_key(Some("fixture.env".into()), || unreachable!());
        assert_eq!(
            resolve_from(&store, environment).unwrap().0,
            KeyStatus::Environment
        );

        for value in [b"fixture.one", b"fixture.two"] {
            save(&mut store, value).unwrap();
            let (source, read) = resolve_from(&store, || unreachable!()).unwrap();
            assert_eq!(source, KeyStatus::Stored);
            assert!(read.expose() == value);
        }
        assert!(save(&mut store, b"bad\nfixture").is_err());
        assert!(resolve_from(&store, environment).unwrap().1.expose() == b"fixture.two");

        clear(&mut store).unwrap();
        clear(&mut store).unwrap();
        assert_eq!(
            resolve_from(&store, environment).unwrap().0,
            KeyStatus::Environment
        );
        assert_eq!(
            resolve_from(&store, || Ok(None)).unwrap_err(),
            KeyStatus::Missing
        );
    }

    #[test]
    fn persisted_environment_is_used_when_the_process_did_not_inherit_it() {
        let store = TestStore::default();
        for process in [None, Some(OsString::new())] {
            let (source, key) = resolve_from(&store, || {
                environment_key(process, || {
                    Ok(Some(
                        Secret::new(b"fixture.persisted".as_slice().into()).unwrap(),
                    ))
                })
            })
            .unwrap();
            assert_eq!(source, KeyStatus::Environment);
            assert_eq!(source.configuration(), Ok(()));
            assert!(key.expose() == b"fixture.persisted");
        }
    }

    #[test]
    fn invalid_or_unreadable_credential_does_not_silently_switch_accounts() {
        let mut store = TestStore {
            value: Some(Secret::new(b"bad fixture".as_slice().into()).unwrap()),
            ..Default::default()
        };
        assert_eq!(
            resolve_from(&store, || unreachable!()).unwrap_err(),
            KeyStatus::InvalidStored
        );
        store.unavailable = true;
        assert_eq!(
            resolve_from(&store, || unreachable!()).unwrap_err(),
            KeyStatus::Unavailable
        );
        assert_eq!(
            resolve_from(&TestStore::default(), || {
                environment_key(Some("bad fixture".into()), || unreachable!())
            })
            .unwrap_err(),
            KeyStatus::InvalidEnvironment
        );
    }
}
