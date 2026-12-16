use cyberspine_secrets::{MAX_SECRET_BYTES, StoreError};
use cyberspine_topbrain::dialogue::deepseek_chat;

/// Save (1) with a UTF-8 input buffer, or clear (2) with a null input.
/// Only a result code is returned. The key stays on the local vault write path.
///
/// # Safety
/// A non-null input must remain readable and unchanged for its declared length.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cyberspine_deepseek_key_v1(
    operation: u32,
    input: *const u8,
    length: u32,
) -> i32 {
    std::panic::catch_unwind(|| {
        let length = length as usize;
        let result = match operation {
            1 if !input.is_null() && (1..=MAX_SECRET_BYTES).contains(&length) => {
                // SAFETY: the caller supplies a readable input buffer.
                deepseek_chat::save_key(unsafe { std::slice::from_raw_parts(input, length) })
            }
            1 => return -1,
            2 if input.is_null() && length == 0 => deepseek_chat::clear_key(),
            _ => return -2,
        };
        match result {
            Ok(()) => 0,
            Err(StoreError::InvalidSize) => -1,
            Err(_) => -2,
        }
    })
    .unwrap_or(-2)
}
