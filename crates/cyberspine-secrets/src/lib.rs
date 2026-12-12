//! Provider credential boundary. No operational OS backend yet.
#![forbid(unsafe_code)]

use std::fmt;

pub const MAX_SECRET_BYTES: usize = 2048;
/// Total live handles across all provider identities in one store.
pub const MAX_ENTRIES: usize = 64;

/// Trusted caller's unique ID for a provider, validated origin and account.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub struct ProviderIdentity(pub u128);

/// A reference, never proof of authorization. Neither ID contains key material.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub struct Handle {
    identity: ProviderIdentity,
    slot: u128,
}

impl Handle {
    pub fn new(identity: ProviderIdentity, slot: u128) -> Self {
        Self { identity, slot }
    }
}

impl fmt::Debug for Handle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Handle([redacted])")
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum StoreError {
    InvalidSize,
    Full,
    Missing,
    Unavailable,
    Unsupported,
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

impl std::error::Error for StoreError {}

/// Owns the allocation, including during size validation. No implicit byte access.
pub struct Secret(Box<[u8]>);

impl Secret {
    pub fn new(bytes: Box<[u8]>) -> Result<Self, StoreError> {
        let secret = Self(bytes);
        if !(1..=MAX_SECRET_BYTES).contains(&secret.0.len()) {
            return Err(StoreError::InvalidSize);
        }
        Ok(secret)
    }

    /// Keep this borrow short. The caller is responsible for any copies.
    pub fn expose(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret([redacted])")
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.0.fill(0);
        // Best effort only. Safe std provides no guaranteed secure erase.
        std::hint::black_box(&*self.0);
    }
}

/// Implementations must isolate the entire handle and never log values.
/// Allow replacement at capacity. Missing reads and deletes return Missing.
/// A read returns an independent snapshot that deletion cannot revoke.
pub trait SecretStore {
    fn put(&mut self, handle: Handle, value: Secret) -> Result<(), StoreError>;
    fn get(&self, handle: Handle) -> Result<Secret, StoreError>;
    fn delete(&mut self, handle: Handle) -> Result<(), StoreError>;
}

/// Always fails closed. No OS calls, files or in-memory fallback.
pub struct PlatformStore;

impl PlatformStore {
    // Unverified Windows Credential Manager stub.
    #[cfg(windows)]
    const FAILURE: StoreError = StoreError::Unavailable;
    #[cfg(not(windows))]
    const FAILURE: StoreError = StoreError::Unsupported;
}

impl SecretStore for PlatformStore {
    fn put(&mut self, _: Handle, _: Secret) -> Result<(), StoreError> {
        Err(Self::FAILURE)
    }

    fn get(&self, _: Handle) -> Result<Secret, StoreError> {
        Err(Self::FAILURE)
    }

    fn delete(&mut self, _: Handle) -> Result<(), StoreError> {
        Err(Self::FAILURE)
    }
}

#[cfg(test)]
mod tests;
