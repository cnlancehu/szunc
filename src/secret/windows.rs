use std::{ptr, slice};

use windows::{
    Win32::{
        Foundation::ERROR_NOT_FOUND,
        Security::Credentials::{
            CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_PERSIST_ENTERPRISE,
            CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW,
            CredWriteW,
        },
    },
    core::{PCWSTR, PWSTR},
};
use zeroize::Zeroize;

use super::{Error, Result};
use crate::SECRET_IDENTIFIER;

pub(super) fn set(value: &[u8]) -> Result<()> {
    if value.len() > CRED_MAX_CREDENTIAL_BLOB_SIZE as usize {
        return Err(Error::TooLarge {
            size: value.len(),
            limit: CRED_MAX_CREDENTIAL_BLOB_SIZE as usize,
        });
    }
    let mut target = target_name();
    let credential = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(target.as_mut_ptr()),
        CredentialBlobSize: value.len() as u32,
        CredentialBlob: value.as_ptr().cast_mut(),
        Persist: CRED_PERSIST_ENTERPRISE,
        ..Default::default()
    };

    // SAFETY: All buffers live through the call; CredWriteW only reads its
    // inputs, including the blob whose Windows type is a mutable pointer.
    unsafe { CredWriteW(&credential, 0) }?;
    Ok(())
}

pub(super) fn get() -> Result<Option<Vec<u8>>> {
    let target = target_name();
    let mut raw = ptr::null_mut();
    // SAFETY: target is NUL-terminated and raw is a valid output pointer.
    if let Err(error) = unsafe {
        CredReadW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None, &mut raw)
    } {
        return if error.code() == ERROR_NOT_FOUND.to_hresult() {
            Ok(None)
        } else {
            Err(error.into())
        };
    }
    let credential = Credential(raw);
    // SAFETY: A successful CredReadW returns a credential owned by this guard.
    let credential_ref = unsafe { &*credential.0 };
    if credential_ref.CredentialBlobSize == 0 {
        return Ok(Some(Vec::new()));
    }
    // SAFETY: CredReadW guarantees a blob of CredentialBlobSize bytes, valid
    // until CredFree. Handle zero length above, as that blob can have a
    // null pointer.
    let bytes = unsafe {
        slice::from_raw_parts(
            credential_ref.CredentialBlob,
            credential_ref.CredentialBlobSize as usize,
        )
    };
    Ok(Some(bytes.to_vec()))
}

pub(super) fn remove() -> Result<bool> {
    let target = target_name();
    // SAFETY: target is a live NUL-terminated UTF-16 string.
    match unsafe {
        CredDeleteW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None)
    } {
        Ok(()) => Ok(true),
        Err(error) if error.code() == ERROR_NOT_FOUND.to_hresult() => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn target_name() -> Vec<u16> {
    SECRET_IDENTIFIER.encode_utf16().chain(Some(0)).collect()
}

struct Credential(*mut CREDENTIALW);

impl Drop for Credential {
    fn drop(&mut self) {
        // SAFETY: This guard exclusively owns the allocation returned by
        // CredReadW. Erase the plaintext blob before releasing the
        // allocation exactly once.
        unsafe {
            let credential = &*self.0;
            if credential.CredentialBlobSize != 0 {
                slice::from_raw_parts_mut(
                    credential.CredentialBlob,
                    credential.CredentialBlobSize as usize,
                )
                .zeroize();
            }
            CredFree(self.0.cast());
        }
    }
}
