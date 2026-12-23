//! Current-user DPAPI. Never include the source or the OS error chain in diagnostics.
use super::{Fault, Result};
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    },
};

pub fn protect(data: &[u8]) -> Result<Vec<u8>> {
    convert(data, true)
}
pub fn unprotect(data: &[u8]) -> Result<Vec<u8>> {
    convert(data, false)
}

fn convert(input: &[u8], protect: bool) -> Result<Vec<u8>> {
    let error =
        Fault("Windows could not protect or unlock this download. Check your Windows account.");
    if input.is_empty() || input.len() > 1024 * 1024 {
        return Err(error);
    }
    let src = CRYPT_INTEGER_BLOB {
        cbData: input.len() as u32,
        pbData: input.as_ptr().cast_mut(),
    };
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: the input lives through the call. DPAPI owns the output until
    // LocalFree. No machine-wide flag, prompt, password or additional UI.
    unsafe {
        let ok = if protect {
            CryptProtectData(
                &src,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &src,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 || out.pbData.is_null() {
            return Err(error);
        }
        let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData.cast());
        Ok(bytes)
    }
}
