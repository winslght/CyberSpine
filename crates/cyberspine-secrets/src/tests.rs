use super::*;
use std::collections::BTreeMap;

#[derive(Default)]
struct Fake(BTreeMap<Handle, Secret>);

impl SecretStore for Fake {
    fn put(&mut self, handle: Handle, value: Secret) -> Result<(), StoreError> {
        if self.0.len() >= MAX_ENTRIES && !self.0.contains_key(&handle) {
            return Err(StoreError::Full);
        }
        self.0.insert(handle, value);
        Ok(())
    }

    fn get(&self, handle: Handle) -> Result<Secret, StoreError> {
        let value = self.0.get(&handle).ok_or(StoreError::Missing)?;
        Secret::new(value.expose().into())
    }

    fn delete(&mut self, handle: Handle) -> Result<(), StoreError> {
        self.0.remove(&handle).ok_or(StoreError::Missing)?;
        Ok(())
    }
}

fn handle(slot: u128) -> Handle {
    Handle::new(ProviderIdentity(1), slot)
}

fn sample(byte: u8) -> Secret {
    Secret::new(Box::new([byte])).unwrap()
}

#[test]
fn roundtrip_binary_at_limit() {
    let mut store = Fake::default();
    let bytes = [0xff; MAX_SECRET_BYTES];
    store
        .put(handle(0), Secret::new(Box::new(bytes)).unwrap())
        .unwrap();
    assert!(store.get(handle(0)).unwrap().expose() == bytes);
}

#[test]
fn overwrite_preserves_existing_snapshot() {
    let mut store = Fake::default();
    store.put(handle(0), sample(0)).unwrap();
    let snapshot = store.get(handle(0)).unwrap();
    store.put(handle(0), sample(1)).unwrap();
    assert!(snapshot.expose() == [0]);
    assert!(store.get(handle(0)).unwrap().expose() == [1]);
}

#[test]
fn deletion_fails_closed() {
    let mut store = Fake::default();
    store.put(handle(0), sample(1)).unwrap();
    store.delete(handle(0)).unwrap();
    assert_eq!(store.get(handle(0)).unwrap_err(), StoreError::Missing);
    assert_eq!(store.delete(handle(0)), Err(StoreError::Missing));
}

#[test]
fn same_slot_isolated_by_identity() {
    let mut store = Fake::default();
    let other = Handle::new(ProviderIdentity(2), 0);
    store.put(handle(0), sample(1)).unwrap();
    assert_eq!(store.get(other).unwrap_err(), StoreError::Missing);
    assert_eq!(store.delete(other), Err(StoreError::Missing));
    store.put(other, sample(2)).unwrap();
    store.delete(handle(0)).unwrap();
    assert!(store.get(other).unwrap().expose() == [2]);
}

#[test]
fn capacity_across_identities_allows_rotation_and_reuse() {
    let mut store = Fake::default();
    for slot in 0..MAX_ENTRIES {
        store.put(handle(slot as u128), sample(1)).unwrap();
    }
    let extra = Handle::new(ProviderIdentity(2), 0);
    assert_eq!(store.put(extra, sample(3)), Err(StoreError::Full));
    assert_eq!(store.get(extra).unwrap_err(), StoreError::Missing);
    assert!(store.get(handle(0)).unwrap().expose() == [1]);
    store.put(handle(0), sample(2)).unwrap();
    assert!(store.get(handle(0)).unwrap().expose() == [2]);
    store.delete(handle(0)).unwrap();
    store.put(extra, sample(3)).unwrap();
}

#[test]
fn invalid_sizes_rejected() {
    for size in [0, MAX_SECRET_BYTES + 1] {
        assert_eq!(
            Secret::new(vec![1; size].into_boxed_slice()).unwrap_err(),
            StoreError::InvalidSize
        );
    }
}

#[test]
fn diagnostics_are_payload_free() {
    let canary = "synthetic-canary";
    let secret = Secret::new(canary.as_bytes().into()).unwrap();
    let id = u128::from_le_bytes(*b"synthetic-canary");
    let key = Handle::new(ProviderIdentity(id), id);
    let mut store = Fake::default();
    store.put(key, secret).unwrap();
    let read = store.get(key);
    assert_eq!(
        format!("{read:?} {key:?}"),
        "Ok(Secret([redacted])) Handle([redacted])"
    );
    let oversized = canary
        .repeat(MAX_SECRET_BYTES)
        .into_bytes()
        .into_boxed_slice();
    for error in [
        Secret::new(oversized).unwrap_err(),
        store.get(handle(0)).unwrap_err(),
        StoreError::Full,
        StoreError::Unsupported,
        StoreError::Unavailable,
    ] {
        let output = format!("{error:?} {error}");
        assert!(!output.contains(canary));
        assert!(!output.contains(&format!("{:?}", canary.as_bytes())));
        assert!(std::error::Error::source(&error).is_none());
    }
}

#[cfg(not(windows))]
#[test]
fn unsupported_platform_has_no_fallback() {
    let mut store = PlatformStore;
    assert_eq!(
        store.put(handle(0), sample(1)),
        Err(StoreError::Unsupported)
    );
    assert_eq!(store.get(handle(0)).unwrap_err(), StoreError::Unsupported);
    assert_eq!(store.delete(handle(0)), Err(StoreError::Unsupported));
}
