use std::{
    ffi::{CStr, CString, c_char, c_int, c_uint, c_void},
    ptr,
    sync::{Arc, OnceLock},
};

use libloading::Library;

use super::{Error, Result};
use crate::SECRET_IDENTIFIER;

// Load libsecret >= 0.19 at runtime; its binary API preserves NUL bytes and
// empty values without encoding the payload as text.
type SchemaNew = unsafe extern "C" fn(*const c_char, c_int, ...) -> *mut c_void;
type SchemaUnref = unsafe extern "C" fn(*mut c_void);
type Store = unsafe extern "C" fn(
    *const c_void,
    *const c_char,
    *const c_char,
    *mut c_void,
    *mut c_void,
    *mut *mut GError,
    ...
) -> c_int;
type Lookup = unsafe extern "C" fn(
    *const c_void,
    *mut c_void,
    *mut *mut GError,
    ...
) -> *mut c_void;
type Clear = unsafe extern "C" fn(
    *const c_void,
    *mut c_void,
    *mut *mut GError,
    ...
) -> c_int;
type ValueNew =
    unsafe extern "C" fn(*const c_char, isize, *const c_char) -> *mut c_void;
type ValueGet = unsafe extern "C" fn(*mut c_void, *mut usize) -> *const c_char;
type ValueUnref = unsafe extern "C" fn(*mut c_void);
type ErrorFree = unsafe extern "C" fn(*mut GError);
type QuarkToString = unsafe extern "C" fn(c_uint) -> *const c_char;

#[repr(C)]
struct GError {
    domain: c_uint,
    code: c_int,
    message: *mut c_char,
}

struct Libsecret {
    schema_new: SchemaNew,
    schema_unref: SchemaUnref,
    store: Store,
    lookup: Lookup,
    clear: Clear,
    value_new: ValueNew,
    value_get: ValueGet,
    value_unref: ValueUnref,
    error_free: ErrorFree,
    quark_to_string: QuarkToString,
    // The handles must outlive their function pointers.
    _secret_library: Library,
    _glib_library: Library,
}

impl Libsecret {
    fn load() -> std::result::Result<Self, libloading::Error> {
        // SAFETY: These are system libraries with stable C ABIs. All symbols
        // are checked before publishing the function table; both
        // handles are retained.
        unsafe {
            let secret_library = Library::new("libsecret-1.so.0")?;
            let glib_library = Library::new("libglib-2.0.so.0")?;
            Ok(Self {
                schema_new: *secret_library.get(b"secret_schema_new\0")?,
                schema_unref: *secret_library.get(b"secret_schema_unref\0")?,
                store: *secret_library
                    .get(b"secret_password_store_binary_sync\0")?,
                lookup: *secret_library
                    .get(b"secret_password_lookup_binary_sync\0")?,
                clear: *secret_library.get(b"secret_password_clear_sync\0")?,
                value_new: *secret_library.get(b"secret_value_new\0")?,
                value_get: *secret_library.get(b"secret_value_get\0")?,
                value_unref: *secret_library.get(b"secret_value_unref\0")?,
                error_free: *glib_library.get(b"g_error_free\0")?,
                quark_to_string: *glib_library.get(b"g_quark_to_string\0")?,
                _secret_library: secret_library,
                _glib_library: glib_library,
            })
        }
    }

    fn schema(&self, identifier: &CStr) -> Result<Schema<'_>> {
        // SAFETY: The identifier is copied. SECRET_SCHEMA_NONE (0) makes the
        // schema name itself the lookup key (xdg:schema); no extra fields
        // needed.
        let raw = unsafe {
            (self.schema_new)(identifier.as_ptr(), 0, ptr::null::<c_char>())
        };
        if raw.is_null() {
            return Err(Error::UnexpectedResponse("无法创建凭据架构"));
        }
        Ok(Schema { raw, library: self })
    }

    fn check_error(&self, raw: *mut GError) -> Result<()> {
        if raw.is_null() {
            return Ok(());
        }
        // SAFETY: The synchronous call returned an owned GError. Copy its
        // domain and message before releasing it with the matching GLib
        // allocator.
        unsafe {
            let domain = (self.quark_to_string)((*raw).domain);
            let error = Error::SecretService {
                domain: if domain.is_null() {
                    (*raw).domain.to_string()
                } else {
                    CStr::from_ptr(domain).to_string_lossy().into_owned()
                },
                code: (*raw).code,
                message: if (*raw).message.is_null() {
                    "libsecret operation failed".to_owned()
                } else {
                    CStr::from_ptr((*raw).message)
                        .to_string_lossy()
                        .into_owned()
                },
            };
            (self.error_free)(raw);
            Err(error)
        }
    }
}

fn library() -> Result<&'static Libsecret> {
    static LIBRARY: OnceLock<
        std::result::Result<Libsecret, Arc<libloading::Error>>,
    > = OnceLock::new();

    LIBRARY
        .get_or_init(|| Libsecret::load().map_err(Arc::new))
        .as_ref()
        .map_err(|error| Error::Library(Arc::clone(error)))
}

pub(super) fn set(value: &[u8]) -> Result<()> {
    let identifier =
        CString::new(SECRET_IDENTIFIER).map_err(Error::InvalidIdentifier)?;
    let library = library()?;
    let schema = library.schema(&identifier)?;
    // SAFETY: A Rust byte slice fits in isize. An explicit length avoids
    // strlen, including for empty data. libsecret copies the bytes into its
    // own memory.
    let raw = unsafe {
        (library.value_new)(
            value.as_ptr().cast(),
            value.len() as isize,
            c"application/octet-stream".as_ptr(),
        )
    };
    if raw.is_null() {
        return Err(Error::UnexpectedResponse("无法创建凭据值"));
    }
    let value = Value { raw, library };
    let mut error = ptr::null_mut();
    // SAFETY: Inputs stay live throughout this synchronous call; NULL
    // collection selects the persistent default collection, and varargs are
    // terminated.
    let stored = unsafe {
        (library.store)(
            schema.raw,
            ptr::null(),
            identifier.as_ptr(),
            value.raw,
            ptr::null_mut(),
            &mut error,
            ptr::null::<c_char>(),
        )
    };
    library.check_error(error)?;
    if stored == 0 {
        return Err(Error::UnexpectedResponse("凭据未写入"));
    }
    Ok(())
}

pub(super) fn get() -> Result<Option<Vec<u8>>> {
    let identifier =
        CString::new(SECRET_IDENTIFIER).map_err(Error::InvalidIdentifier)?;
    let library = library()?;
    let schema = library.schema(&identifier)?;
    let mut error = ptr::null_mut();
    // SAFETY: Inputs stay live, error starts NULL, and varargs are terminated.
    let raw = unsafe {
        (library.lookup)(
            schema.raw,
            ptr::null_mut(),
            &mut error,
            ptr::null::<c_char>(),
        )
    };
    let value = Value { raw, library };
    library.check_error(error)?;
    if value.raw.is_null() {
        return Ok(None);
    }
    let mut length = 0;
    // SAFETY: The returned data is borrowed from the live SecretValue guard.
    let data = unsafe { (library.value_get)(value.raw, &mut length) };
    if length == 0 {
        return Ok(Some(Vec::new()));
    }
    if data.is_null() || length > isize::MAX as usize {
        return Err(Error::UnexpectedResponse("返回的凭据数据无效"));
    }
    // SAFETY: libsecret returned this allocation and its length. Copy before
    // the guard releases it; embedded NUL and non-UTF-8 bytes are
    // preserved.
    Ok(Some(
        unsafe { std::slice::from_raw_parts(data.cast(), length) }.to_vec(),
    ))
}

pub(super) fn remove() -> Result<bool> {
    let identifier =
        CString::new(SECRET_IDENTIFIER).map_err(Error::InvalidIdentifier)?;
    let library = library()?;
    let schema = library.schema(&identifier)?;
    let mut error = ptr::null_mut();
    // SAFETY: Inputs stay live, error starts NULL, and varargs are terminated.
    let removed = unsafe {
        (library.clear)(
            schema.raw,
            ptr::null_mut(),
            &mut error,
            ptr::null::<c_char>(),
        )
    };
    library.check_error(error)?;
    Ok(removed != 0)
}

struct Schema<'a> {
    raw: *mut c_void,
    library: &'a Libsecret,
}

impl Drop for Schema<'_> {
    fn drop(&mut self) {
        // SAFETY: schema_new returned this owned non-null reference.
        unsafe { (self.library.schema_unref)(self.raw) };
    }
}

struct Value<'a> {
    raw: *mut c_void,
    library: &'a Libsecret,
}

impl Drop for Value<'_> {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: This guard owns the SecretValue reference, whose
            // destructor releases the secret using libsecret's
            // secure-memory allocator.
            unsafe { (self.library.value_unref)(self.raw) };
        }
    }
}
