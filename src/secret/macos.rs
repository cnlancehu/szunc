use security_framework::passwords::{
    PasswordOptions, delete_generic_password, generic_password,
    set_generic_password,
};
use security_framework_sys::base::errSecItemNotFound;

use super::{Error, Result};
use crate::SECRET_IDENTIFIER;

pub(super) fn set(value: &[u8]) -> Result<()> {
    // Keychain's generic-password API requires an account; keep it fixed and
    // empty.
    set_generic_password(SECRET_IDENTIFIER, "", value).map_err(Error::Keychain)
}

pub(super) fn get() -> Result<Option<Vec<u8>>> {
    match generic_password(PasswordOptions::new_generic_password(
        SECRET_IDENTIFIER,
        "",
    )) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.code() == errSecItemNotFound => Ok(None),
        Err(error) => Err(Error::Keychain(error)),
    }
}

pub(super) fn remove() -> Result<bool> {
    match delete_generic_password(SECRET_IDENTIFIER, "") {
        Ok(()) => Ok(true),
        Err(error) if error.code() == errSecItemNotFound => Ok(false),
        Err(error) => Err(Error::Keychain(error)),
    }
}
