//! Opt-in Windows Credential Manager adapter. No fallback store.
#![deny(unsafe_code)]

use cyberspine_secrets::{Handle, Secret, SecretStore, StoreError};

#[cfg(any(windows, test))]
#[allow(unsafe_code)]
mod windows;

#[cfg(any(windows, test))]
fn checked_size(len: usize) -> Result<u32, StoreError> {
    if !(1..=cyberspine_secrets::MAX_SECRET_BYTES).contains(&len) {
        return Err(StoreError::InvalidSize);
    }
    Ok(len as u32)
}

#[cfg(any(windows, test))]
fn target_name(handle: Handle) -> String {
    use cyberspine_secrets::ProviderIdentity;

    // Handle exposes only construction and lexicographic Ord (identity, slot).
    // Find the largest component whose lower bound does not exceed handle.
    // Replace with direct accessors when the boundary crate exposes them.
    fn component(lower_bound: impl Fn(u128) -> bool) -> u128 {
        let mut result = 0;
        for bit in (0..128).rev() {
            let candidate = result | (1u128 << bit);
            if lower_bound(candidate) {
                result = candidate;
            }
        }
        result
    }

    let identity = component(|id| Handle::new(ProviderIdentity(id), 0) <= handle);
    let slot = component(|slot| Handle::new(ProviderIdentity(identity), slot) <= handle);
    format!("CyberSpine/provider/v1/{identity:032x}/{slot:032x}")
}

pub struct CredentialManager;

#[cfg(windows)]
impl SecretStore for CredentialManager {
    fn put(&mut self, handle: Handle, value: Secret) -> Result<(), StoreError> {
        windows::put(handle, value)
    }

    fn get(&self, handle: Handle) -> Result<Secret, StoreError> {
        windows::get(handle)
    }

    fn delete(&mut self, handle: Handle) -> Result<(), StoreError> {
        windows::delete(handle)
    }
}

#[cfg(not(windows))]
impl SecretStore for CredentialManager {
    fn put(&mut self, _: Handle, _: Secret) -> Result<(), StoreError> {
        Err(StoreError::Unsupported)
    }

    fn get(&self, _: Handle) -> Result<Secret, StoreError> {
        Err(StoreError::Unsupported)
    }

    fn delete(&mut self, _: Handle) -> Result<(), StoreError> {
        Err(StoreError::Unsupported)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cyberspine_secrets::{MAX_SECRET_BYTES, ProviderIdentity};

    // Check binding signatures on Linux without invoking or linking Win32.
    const _: fn(Handle, Secret) -> Result<(), StoreError> = windows::put;
    const _: fn(Handle) -> Result<Secret, StoreError> = windows::get;
    const _: fn(Handle) -> Result<(), StoreError> = windows::delete;

    #[test]
    fn stable_fixed_width_targets_preserve_both_components() {
        let ids = [0, 1, 0x12, 0x23, 3, 1 << 127, u128::MAX];
        let mut names = std::collections::BTreeSet::new();
        for identity in ids {
            for slot in ids {
                let handle = Handle::new(ProviderIdentity(identity), slot);
                let name = target_name(handle);
                assert_eq!(
                    name,
                    format!("CyberSpine/provider/v1/{identity:032x}/{slot:032x}")
                );
                assert_eq!(name, target_name(handle));
                assert!(names.insert(name.to_ascii_lowercase()));
            }
        }
    }

    #[test]
    fn validate_before_narrowing() {
        for len in [0, MAX_SECRET_BYTES + 1, usize::MAX] {
            assert_eq!(checked_size(len), Err(StoreError::InvalidSize));
        }
        for len in [1, MAX_SECRET_BYTES] {
            assert_eq!(checked_size(len), Ok(len as u32));
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn unsupported_without_fallback() {
        let mut store = CredentialManager;
        let handle = Handle::new(ProviderIdentity(0), 0);
        let value = Secret::new(b"synthetic".as_slice().into()).unwrap();
        assert_eq!(store.put(handle, value), Err(StoreError::Unsupported));
        assert_eq!(store.get(handle).unwrap_err(), StoreError::Unsupported);
        assert_eq!(store.delete(handle), Err(StoreError::Unsupported));
    }
}
