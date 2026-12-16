use super::{checked_size, target_name};
use cyberspine_secrets::{Handle, MAX_SECRET_BYTES, Secret, StoreError};
use std::ptr::{self, NonNull};
use windows_sys::Win32::{
    Foundation::{ERROR_DISK_FULL, ERROR_NOT_FOUND, GetLastError},
    Security::Credentials::{
        CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW,
        CredDeleteW, CredFree, CredReadW, CredWriteW,
    },
};

const _: () = assert!(MAX_SECRET_BYTES <= CRED_MAX_CREDENTIAL_BLOB_SIZE as usize);

#[cfg(all(test, windows))]
std::thread_local! {
    static READ_ERROR: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
}

fn win32_error(_operation: &'static str) -> u32 {
    // SAFETY: callers invoke this immediately after failure on the same thread.
    let code = unsafe { GetLastError() };
    #[cfg(all(test, windows))]
    eprintln!("credential operation={_operation} win32={code}");
    code
}

fn target(handle: Handle) -> Vec<u16> {
    target_name(handle).encode_utf16().chain([0]).collect()
}

fn lookup_error(code: u32) -> StoreError {
    match code {
        ERROR_NOT_FOUND => StoreError::Missing,
        _ => StoreError::Unavailable,
    }
}

fn write_error(code: u32) -> StoreError {
    match code {
        ERROR_DISK_FULL => StoreError::Full,
        _ => StoreError::Unavailable,
    }
}

fn read_size(len: usize) -> Result<(), StoreError> {
    if len == 0 {
        return Err(StoreError::Missing);
    }
    checked_size(len).map(|_| ())
}

pub(super) fn put(handle: Handle, value: Secret) -> Result<(), StoreError> {
    let size = checked_size(value.expose().len())?;
    let mut name = target(handle);
    let credential = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: name.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        CredentialBlobSize: size,
        CredentialBlob: value.expose().as_ptr().cast_mut(),
        ..Default::default()
    };
    // SAFETY: CredWriteW is synchronous and input-only despite the mutable
    // blob field. The terminated name and size-checked Secret remain live.
    if unsafe { CredWriteW(&credential, 0) } == 0 {
        return Err(write_error(win32_error("CredWriteW")));
    }
    Ok(())
}

// Sole owner of the single allocation returned by a successful CredReadW.
struct ReadBuffer(NonNull<CREDENTIALW>);

impl Drop for ReadBuffer {
    fn drop(&mut self) {
        // SAFETY: the owned credential and its blob remain live until CredFree.
        let entry = unsafe { self.0.as_ref() };
        if !entry.CredentialBlob.is_null() {
            for offset in 0..entry.CredentialBlobSize as usize {
                // SAFETY: the OS supplies this many writable bytes in the
                // private result allocation. No snapshot borrows this memory.
                unsafe { entry.CredentialBlob.add(offset).write_volatile(0) };
            }
        }
        // SAFETY: release the original allocation exactly once.
        unsafe { CredFree(self.0.as_ptr().cast()) };
    }
}

pub(super) fn get(handle: Handle) -> Result<Secret, StoreError> {
    #[cfg(all(test, windows))]
    READ_ERROR.set(None);
    let name = target(handle);
    let mut raw = ptr::null_mut();
    // SAFETY: name is terminated and live, raw is a writable output slot.
    if unsafe { CredReadW(name.as_ptr(), CRED_TYPE_GENERIC, 0, &mut raw) } == 0 {
        let code = win32_error("CredReadW");
        #[cfg(all(test, windows))]
        READ_ERROR.set(Some(code));
        return Err(lookup_error(code));
    }
    let buffer = ReadBuffer(NonNull::new(raw).ok_or(StoreError::Unavailable)?);
    // SAFETY: success returned a non-null credential owned by buffer.
    let entry = unsafe { buffer.0.as_ref() };
    let len = entry.CredentialBlobSize as usize;
    read_size(len)?;
    if entry.CredentialBlob.is_null() {
        return Err(StoreError::Unavailable);
    }
    // SAFETY: CredReadW supplies len initialized bytes. Copy directly into
    // the snapshot before buffer wipes and frees the allocation.
    let bytes = unsafe { std::slice::from_raw_parts(entry.CredentialBlob, len) };
    Secret::new(bytes.into())
}

pub(super) fn delete(handle: Handle) -> Result<(), StoreError> {
    let name = target(handle);
    // SAFETY: name remains live and NUL-terminated throughout the call.
    if unsafe { CredDeleteW(name.as_ptr(), CRED_TYPE_GENERIC, 0) } == 0 {
        return Err(lookup_error(win32_error("CredDeleteW")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Foundation::ERROR_NO_SUCH_LOGON_SESSION;

    #[test]
    fn only_lookup_absence_means_missing() {
        assert_eq!(lookup_error(ERROR_NOT_FOUND), StoreError::Missing);
        assert_eq!(write_error(ERROR_NOT_FOUND), StoreError::Unavailable);
        assert_eq!(write_error(ERROR_DISK_FULL), StoreError::Full);
        assert_eq!(
            lookup_error(ERROR_NO_SUCH_LOGON_SESSION),
            StoreError::Unavailable
        );
        assert_eq!(lookup_error(u32::MAX), StoreError::Unavailable);
        assert_eq!(write_error(u32::MAX), StoreError::Unavailable);
    }

    #[test]
    fn empty_credential_blob_means_no_saved_secret() {
        assert_eq!(read_size(0), Err(StoreError::Missing));
        assert_eq!(read_size(1), Ok(()));
        assert_eq!(
            read_size(MAX_SECRET_BYTES + 1),
            Err(StoreError::InvalidSize)
        );
    }
}

#[cfg(all(test, windows))]
mod credential_manager;
