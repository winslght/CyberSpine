#![cfg(windows)]
#![forbid(unsafe_code)]

use cyberspine_secrets::{
    Handle, MAX_SECRET_BYTES, ProviderIdentity, Secret, SecretStore, StoreError,
};
use cyberspine_secrets_win::CredentialManager;
use std::time::{SystemTime, UNIX_EPOCH};

struct Cleanup(Handle);

impl Drop for Cleanup {
    fn drop(&mut self) {
        if let Err(error) = CredentialManager.delete(self.0)
            && error != StoreError::Missing
        {
            eprintln!("Synthetic credential cleanup failed ({error})");
        }
    }
}

#[test]
#[ignore = "touches real Windows Credential Manager; use a disposable user profile"]
fn synthetic_round_trip() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let slot = u128::from(std::process::id());
    let key = Handle::new(ProviderIdentity(nonce), slot);
    let other = Handle::new(ProviderIdentity(nonce ^ (1 << 127)), slot);
    let mut store = CredentialManager;
    for handle in [key, other] {
        assert_eq!(store.get(handle).unwrap_err(), StoreError::Missing);
    }

    let _cleanup = Cleanup(key);
    store.put(key, Secret::new(Box::new([0])).unwrap()).unwrap();
    let snapshot = store.get(key).unwrap();
    assert!(snapshot.expose() == [0]);
    assert_eq!(store.get(other).unwrap_err(), StoreError::Missing);

    let replacement = [0xff; MAX_SECRET_BYTES];
    store
        .put(key, Secret::new(Box::new(replacement)).unwrap())
        .unwrap();
    assert!(store.get(key).unwrap().expose() == replacement);
    store.delete(key).unwrap();
    assert_eq!(store.get(key).unwrap_err(), StoreError::Missing);
    assert_eq!(store.delete(key), Err(StoreError::Missing));
    assert!(snapshot.expose() == [0]);
}
