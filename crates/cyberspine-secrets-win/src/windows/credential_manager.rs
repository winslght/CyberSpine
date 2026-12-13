use super::{READ_ERROR, win32_error};
use crate::CredentialManager;
use cyberspine_secrets::{
    Handle, MAX_SECRET_BYTES, ProviderIdentity, Secret, SecretStore, StoreError,
};
use std::time::{SystemTime, UNIX_EPOCH};
use windows_sys::Win32::{
    Foundation::ERROR_NO_SUCH_LOGON_SESSION, System::RemoteDesktop::ProcessIdToSessionId,
};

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
    let pid = std::process::id();
    let mut session = 0;
    // SAFETY: the session output is a live writable DWORD for this call.
    if unsafe { ProcessIdToSessionId(pid, &mut session) } == 0 {
        let code = win32_error("ProcessIdToSessionId");
        panic!("credential session lookup failed win32={code}");
    }
    eprintln!("credential process_session={session}");
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let slot = u128::from(pid);
    let key = Handle::new(ProviderIdentity(nonce), slot);
    let other = Handle::new(ProviderIdentity(nonce ^ (1 << 127)), slot);
    let mut store = CredentialManager;
    let initial = store.get(key).unwrap_err();
    if READ_ERROR.get() == Some(ERROR_NO_SUCH_LOGON_SESSION) {
        assert_eq!(initial, StoreError::Unavailable);
        assert!(
            std::env::var_os("CYBERSPINE_REQUIRE_CREDENTIAL_ROUND_TRIP").is_none(),
            "credential round trip required, but this logon has no credential set"
        );
        eprintln!("credential SKIP reason=no_logon_credential_set");
        return;
    }
    assert_eq!(initial, StoreError::Missing);
    assert_eq!(store.get(other).unwrap_err(), StoreError::Missing);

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
    eprintln!("credential PASS synthetic_round_trip");
}
