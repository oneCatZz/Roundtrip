//! 密钥存在系统钥匙串里，不进集合文件；钥匙串用不了时只留在内存。

use std::collections::HashMap;

#[derive(Default)]
pub struct Secrets {
    cache: HashMap<String, String>,
    /// 出过错就不再反复尝试，由界面提示一次。
    pub failed: bool,
}

#[cfg(any(target_os = "macos", windows))]
mod backend {
    use keyring::v1::{Entry, Error};

    const SERVICE: &str = "Roundtrip";

    pub fn get(key: &str) -> Result<Option<String>, Error> {
        match Entry::new(SERVICE, key)?.get_password() {
            Ok(value) => Ok(Some(value)),
            Err(Error::NoEntry) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub fn set(key: &str, value: &str) -> Result<(), Error> {
        let entry = Entry::new(SERVICE, key)?;
        if !value.is_empty() {
            return entry.set_password(value);
        }
        match entry.delete_credential() {
            Err(Error::NoEntry) => Ok(()),
            other => other,
        }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod backend {
    pub fn get(_: &str) -> Result<Option<String>, ()> {
        Ok(None)
    }

    pub fn set(_: &str, _: &str) -> Result<(), ()> {
        Err(())
    }
}

impl Secrets {
    pub fn get(&mut self, key: &str) -> Option<String> {
        if let Some(value) = self.cache.get(key) {
            return Some(value.clone());
        }
        match backend::get(key) {
            Ok(value) => {
                let value = value?;
                self.cache.insert(key.into(), value.clone());
                Some(value)
            }
            Err(_) => {
                self.failed = true;
                None
            }
        }
    }

    /// 空值表示删除。
    pub fn set(&mut self, key: &str, value: &str) {
        if self.cache.get(key).map(String::as_str).unwrap_or_default() == value {
            return;
        }
        self.cache.insert(key.into(), value.into());
        if !self.failed && backend::set(key, value).is_err() {
            self.failed = true;
        }
    }
}

#[cfg(all(test, any(target_os = "macos", windows)))]
mod tests {
    #[test]
    fn keychain_round_trip() {
        let key = format!("test-{}", std::process::id());
        super::backend::set(&key, "值 1").unwrap();
        assert_eq!(super::backend::get(&key).unwrap().as_deref(), Some("值 1"));
        super::backend::set(&key, "").unwrap();
        assert_eq!(super::backend::get(&key).unwrap(), None);
    }
}
