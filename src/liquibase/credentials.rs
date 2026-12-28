//! Protects profile passwords with the current user's OS credentials.

use super::{Result, Secret};

#[cfg(target_os = "linux")]
pub(super) use linux::{protect, unprotect};

#[cfg(target_os = "linux")]
mod linux {
    use super::{Result, Secret};
    use aes_gcm::{Aes256Gcm, KeyInit, aead::Aead};
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    use zeroize::Zeroizing;

    const ATTRIBUTES: [&str; 4] = [
        "application",
        "liquibase-editor",
        "purpose",
        "profile-key-v1",
    ];
    const UNAVAILABLE: &str = "Ключ профилей недоступен в системном хранилище Secret Service.";

    fn key(create: bool) -> Result<Zeroizing<[u8; 32]>> {
        let output = Command::new("secret-tool")
            .arg("lookup")
            .args(ATTRIBUTES)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("Запуск secret-tool — {e}"))?;
        let mut key = Zeroizing::new([0; 32]);
        if output.status.success() {
            let encoded = Zeroizing::new(output.stdout);
            let bytes = encoded.strip_suffix(b"\n").unwrap_or(&encoded);
            hex::decode_to_slice(bytes, &mut *key).map_err(|_| UNAVAILABLE)?;
        } else if create && output.status.code() == Some(1) && output.stderr.is_empty() {
            getrandom::fill(&mut *key).map_err(|e| format!("Создание ключа профилей — {e}"))?;
            let mut child = Command::new("secret-tool")
                .args(["store", "--label=Liquibase Editor"])
                .args(ATTRIBUTES)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| format!("Запуск secret-tool — {e}"))?;
            let encoded = Zeroizing::new(hex::encode(*key));
            let written =
                child.stdin.take().ok_or(UNAVAILABLE).and_then(|mut pipe| {
                    pipe.write_all(encoded.as_bytes()).map_err(|_| UNAVAILABLE)
                });
            let status = child.wait().map_err(|_| UNAVAILABLE)?;
            written?;
            if !status.success() {
                return Err(UNAVAILABLE.into());
            }
            // Use the value accepted by the current user's keyring.
            return self::key(false);
        } else {
            return Err(UNAVAILABLE.into());
        }
        Ok(key)
    }

    pub(in crate::liquibase) fn protect(password: &str) -> Result<Vec<u8>> {
        let mut nonce = [0; 12];
        getrandom::fill(&mut nonce).map_err(|e| format!("Подготовка защиты пароля — {e}"))?;
        let cipher = Aes256Gcm::new((&*key(true)?).into());
        let encrypted = cipher
            .encrypt((&nonce).into(), password.as_bytes())
            .map_err(|_| "Не удалось защитить пароль.")?;
        let mut result = b"LB1L".to_vec();
        result.extend(nonce);
        result.extend(encrypted);
        Ok(result)
    }

    pub(in crate::liquibase) fn unprotect(data: &[u8]) -> Result<Secret> {
        let (nonce, encrypted) = data
            .strip_prefix(b"LB1L")
            .and_then(|data| data.split_first_chunk::<12>())
            .ok_or("Пароль защищён в другом окружении.")?;
        let cipher = Aes256Gcm::new((&*key(false)?).into());
        let plain = cipher
            .decrypt(nonce.into(), encrypted)
            .map_err(|_| "Системный ключ не подходит к сохранённому паролю.")?;
        secret_from_bytes(plain)
    }

    fn secret_from_bytes(bytes: Vec<u8>) -> Result<Secret> {
        let bytes = Zeroizing::new(bytes);
        std::str::from_utf8(&bytes)
            .map(|s| Secret::new(s.into()))
            .map_err(|_| "Повреждён сохранённый пароль.".into())
    }
}

#[cfg(windows)]
pub(super) use windows::{protect, unprotect};

#[cfg(windows)]
mod windows {
    use super::{Result, Secret};
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
    };
    use zeroize::Zeroize;

    pub(in crate::liquibase) fn protect(password: &str) -> Result<Vec<u8>> {
        transform(password.as_bytes(), false, |bytes| {
            let mut encrypted = b"LB1W".to_vec();
            encrypted.extend_from_slice(bytes);
            Ok(encrypted)
        })
    }

    pub(in crate::liquibase) fn unprotect(data: &[u8]) -> Result<Secret> {
        let encrypted = data
            .strip_prefix(b"LB1W")
            .ok_or("Пароль защищён в другом окружении.")?;
        transform(encrypted, true, |bytes| {
            std::str::from_utf8(bytes)
                .map(|s| Secret::new(s.into()))
                .map_err(|_| "Повреждён сохранённый пароль.".into())
        })
    }

    fn transform<T>(
        input: &[u8],
        decrypt: bool,
        read: impl FnOnce(&[u8]) -> Result<T>,
    ) -> Result<T> {
        let input = CRYPT_INTEGER_BLOB {
            cbData: u32::try_from(input.len()).map_err(|_| "Слишком длинный пароль.")?,
            pbData: input.as_ptr().cast_mut(),
        };
        let mut output = CRYPT_INTEGER_BLOB::default();
        // SAFETY: DPAPI reads the input blob, writes to the valid output pointer, and
        // accepts null for the optional parameters. Both blobs remain live for the call.
        let ok = unsafe {
            if decrypt {
                CryptUnprotectData(
                    &input,
                    null_mut(),
                    null(),
                    null(),
                    null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut output,
                )
            } else {
                CryptProtectData(
                    &input,
                    null(),
                    null(),
                    null(),
                    null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut output,
                )
            }
        };
        if ok == 0 {
            return Err(format!(
                "Хранилище Windows DPAPI — {}",
                std::io::Error::last_os_error()
            ));
        }
        let result = if output.cbData == 0 {
            read(&[])
        } else {
            // SAFETY: On success DPAPI returned a uniquely owned writable allocation
            // of cbData bytes, valid until LocalFree below.
            let bytes =
                unsafe { std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize) };
            let result = read(bytes);
            bytes.zeroize();
            result
        };
        // SAFETY: DPAPI allocates its output with LocalAlloc. LocalFree also accepts null.
        let remaining = unsafe { LocalFree(output.pbData.cast()) };
        if !remaining.is_null() {
            return Err("Не удалось освободить буфер Windows DPAPI.".into());
        }
        result
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
pub(super) fn protect(_: &str) -> Result<Vec<u8>> {
    Err("Системное хранилище паролей недоступно.".into())
}

#[cfg(not(any(target_os = "linux", windows)))]
pub(super) fn unprotect(_: &[u8]) -> Result<Secret> {
    Err("Системное хранилище паролей недоступно.".into())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn dpapi_protects_empty_and_unicode_passwords() {
        for password in ["", "Секрет 🔒"] {
            let protected = protect(password).unwrap();
            assert!(protected.len() > 4);
            assert_eq!(&*unprotect(&protected).unwrap(), password);
        }
    }

    #[test]
    fn dpapi_rejects_foreign_or_truncated_credentials() {
        assert!(unprotect(b"LB1Lforeign").is_err());
        let mut protected = protect("fixture-secret").unwrap();
        protected.truncate(protected.len() / 2);
        assert!(unprotect(&protected).is_err());
    }
}
