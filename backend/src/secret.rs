//! At-rest protection for small secrets. Windows DPAPI ties the ciphertext to
//! the current user account; non-Windows platforms fail closed rather than
//! silently writing unencrypted secrets with a sealed marker.
//!
//! Sealed snapshots start with [`MAGIC`] so older plaintext JSON files keep
//! loading and are rewritten protected on the next save.

pub const MAGIC: &[u8] = b"VELUMSECRET1";

#[cfg(windows)]
pub fn protect(bytes: &[u8]) -> Result<Vec<u8>, String> {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .map_err(|error| format!("Could not protect the saved secret: {error}"))?;
        let protected = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(Some(HLOCAL(output.pbData as *mut core::ffi::c_void)));
        Ok(protected)
    }
}

#[cfg(windows)]
pub fn unprotect(bytes: &[u8]) -> Result<Vec<u8>, String> {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .map_err(|error| format!("Could not read the saved secret: {error}"))?;
        let plain = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(Some(HLOCAL(output.pbData as *mut core::ffi::c_void)));
        Ok(plain)
    }
}

#[cfg(not(windows))]
pub fn protect(_bytes: &[u8]) -> Result<Vec<u8>, String> {
    Err(
        "At-rest secret encryption requires Windows DPAPI; refusing to store unencrypted secrets."
            .into(),
    )
}

#[cfg(not(windows))]
pub fn unprotect(_bytes: &[u8]) -> Result<Vec<u8>, String> {
    Err("Sealed secrets require Windows DPAPI and cannot be decrypted on this platform.".into())
}

/// Protect a JSON snapshot and prefix it with the sealed-format marker.
pub fn seal(json: &[u8]) -> Result<Vec<u8>, String> {
    let mut sealed = MAGIC.to_vec();
    sealed.extend_from_slice(&protect(json)?);
    Ok(sealed)
}

/// Read a sealed snapshot, or return legacy plaintext bytes unchanged.
pub fn open(bytes: &[u8]) -> Result<Vec<u8>, String> {
    match bytes.strip_prefix(MAGIC) {
        Some(protected) => unprotect(protected),
        None => Ok(bytes.to_vec()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn sealed_snapshots_round_trip_and_hide_the_plaintext() {
        let json = br#"{"token":"super-secret-value"}"#;
        let sealed = seal(json).unwrap();
        assert!(sealed.starts_with(MAGIC));
        assert!(
            !sealed
                .windows(b"super-secret-value".len())
                .any(|window| window == b"super-secret-value"),
            "the plaintext must not survive in a sealed snapshot"
        );
        assert_eq!(open(&sealed).unwrap(), json);
    }
}
