use keyring::{Entry, Error};

const SERVICE_NAME: &str = "promptbuilder-api-keys";

pub fn normalize_url(url: &str) -> String {
    url.trim().trim_end_matches('/').to_string()
}

pub fn get_key(url: &str) -> Result<Option<String>, String> {
    let norm = normalize_url(url);
    if norm.is_empty() {
        return Ok(None);
    }
    let entry = Entry::new(SERVICE_NAME, &norm).map_err(|e| format!("Keychain init error: {e}"))?;
    match entry.get_password() {
        Ok(pw) => Ok(Some(pw)),
        Err(Error::NoEntry) => Ok(None),
        Err(e) => Err(format!("Keychain read error: {e}")),
    }
}

pub fn set_key(url: &str, key: &str) -> Result<(), String> {
    let norm = normalize_url(url);
    if norm.is_empty() {
        return Err("Server URL is empty".to_string());
    }
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return delete_key(&norm);
    }
    let entry = Entry::new(SERVICE_NAME, &norm).map_err(|e| format!("Keychain init error: {e}"))?;
    entry
        .set_password(trimmed)
        .map_err(|e| format!("Keychain write error: {e}"))
}

pub fn delete_key(url: &str) -> Result<(), String> {
    let norm = normalize_url(url);
    if norm.is_empty() {
        return Ok(());
    }
    let entry = Entry::new(SERVICE_NAME, &norm).map_err(|e| format!("Keychain init error: {e}"))?;
    match entry.delete_credential() {
        Ok(()) | Err(Error::NoEntry) => Ok(()),
        Err(e) => Err(format!("Keychain delete error: {e}")),
    }
}
