use serde::{Deserialize, Serialize};

const SERVICE: &str = "rusty-teams.msal";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefreshTokenEntry {
    pub refresh_token: String,
    pub home_tenant: String,
    pub client_id: String,
    pub issued_at: u64,
}

pub fn store_refresh_token(account_id: &str, entry: &RefreshTokenEntry) -> Result<(), String> {
    let _turn = store::try_keyring_lock();
    let keyring_entry = keyring::Entry::new(SERVICE, account_id).map_err(|e| e.to_string())?;
    let json = serde_json::to_string(entry).map_err(|e| e.to_string())?;
    keyring_entry.set_password(&json).map_err(|e| e.to_string())
}

pub fn load_refresh_token(account_id: &str) -> Result<Option<RefreshTokenEntry>, String> {
    let _turn = store::try_keyring_lock();
    let keyring_entry = keyring::Entry::new(SERVICE, account_id).map_err(|e| e.to_string())?;
    match keyring_entry.get_password() {
        Ok(json) => {
            let entry: RefreshTokenEntry =
                serde_json::from_str(&json).map_err(|e| e.to_string())?;
            Ok(Some(entry))
        }
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

pub fn delete_refresh_token(account_id: &str) -> Result<(), String> {
    let _turn = store::try_keyring_lock();
    let keyring_entry = keyring::Entry::new(SERVICE, account_id).map_err(|e| e.to_string())?;
    match keyring_entry.delete_credential() {
        Ok(()) => Ok(()),
        Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

pub async fn store_refresh_token_async(
    account_id: String,
    entry: RefreshTokenEntry,
) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        let _turn = store::keyring_lock();
        store_refresh_token(&account_id, &entry)
    })
    .await
    .map_err(|e| e.to_string())?
}

pub async fn load_refresh_token_async(
    account_id: String,
) -> Result<Option<RefreshTokenEntry>, String> {
    tokio::task::spawn_blocking(move || {
        let _turn = store::keyring_lock();
        load_refresh_token(&account_id)
    })
    .await
    .map_err(|e| e.to_string())?
}

pub async fn delete_refresh_token_async(account_id: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        let _turn = store::keyring_lock();
        delete_refresh_token(&account_id)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Redact a token value for safe logging: show just the first 8 chars.
pub fn redact_token(token: &str) -> String {
    if token.len() <= 8 {
        "***".to_owned()
    } else {
        format!("{}…", &token[..8])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_token_entry_round_trips_through_json() {
        let entry = RefreshTokenEntry {
            refresh_token: "rt_secret_value".into(),
            home_tenant: "tenant-123".into(),
            client_id: "app-456".into(),
            issued_at: 1700000000,
        };
        let json = serde_json::to_string(&entry).unwrap();
        let restored: RefreshTokenEntry = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.refresh_token, "rt_secret_value");
        assert_eq!(restored.home_tenant, "tenant-123");
        assert_eq!(restored.client_id, "app-456");
        assert_eq!(restored.issued_at, 1700000000);
    }

    #[test]
    fn redact_token_hides_the_secret() {
        assert_eq!(redact_token("abcdefghijklmnop"), "abcdefgh…");
        assert_eq!(redact_token("short"), "***");
        assert_eq!(redact_token(""), "***");
    }
}
