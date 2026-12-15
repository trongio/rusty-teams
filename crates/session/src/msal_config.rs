use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

const TEAMS_WEB_URL: &str = "https://teams.cloud.microsoft/";
const OPENID_CONFIG_URL: &str =
    "https://login.microsoftonline.com/organizations/v2.0/.well-known/openid-configuration";
const CACHE_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 3600);
const WELL_KNOWN_CLIENT_ID: &str = "1fec8e78-bce4-4aaf-ab1b-5451cc387264";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MsalConfig {
    pub client_id: String,
    pub authority: String,
    pub token_endpoint: String,
    pub authorize_endpoint: String,
    pub discovered_at: u64,
}

impl MsalConfig {
    pub fn is_stale(&self) -> bool {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        now.saturating_sub(self.discovered_at) > CACHE_MAX_AGE.as_secs()
    }
}

#[derive(Debug, Deserialize)]
struct OpenIdConfiguration {
    token_endpoint: String,
    authorization_endpoint: String,
}

pub struct ConfigDiscovery {
    http: reqwest::Client,
}

impl ConfigDiscovery {
    pub fn new() -> Option<Self> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .ok()?;
        Some(ConfigDiscovery { http: client })
    }

    /// Discover the MSAL config: Teams client ID and OAuth endpoints.
    /// Tries the Teams web page first, falls back to the well-known client ID.
    pub async fn discover(&self) -> Result<MsalConfig, String> {
        let client_id = match self.discover_client_id().await {
            Ok(id) => id,
            Err(e) => {
                eprintln!("msal: config discovery: {e}, using well-known client ID");
                WELL_KNOWN_CLIENT_ID.to_owned()
            }
        };
        let (token_endpoint, authorize_endpoint) = self.discover_endpoints().await?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        Ok(MsalConfig {
            client_id,
            authority: "https://login.microsoftonline.com/organizations".into(),
            token_endpoint,
            authorize_endpoint,
            discovered_at: now,
        })
    }

    /// Extract the Teams client ID from the Teams web app's HTML/JS bundle.
    async fn discover_client_id(&self) -> Result<String, String> {
        let html = self
            .http
            .get(TEAMS_WEB_URL)
            .header("User-Agent", "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
            .send()
            .await
            .map_err(|e| format!("failed to fetch Teams page: {e}"))?
            .text()
            .await
            .map_err(|e| format!("failed to read Teams page: {e}"))?;

        if let Some(id) = extract_client_id(&html) {
            return Ok(id);
        }

        // The initial HTML may load a JS bundle with the config. Try known script paths.
        for script_url in extract_script_urls(&html) {
            if let Ok(js) = self.fetch_text(&script_url).await {
                if let Some(id) = extract_client_id(&js) {
                    return Ok(id);
                }
            }
        }

        Err("could not find MSAL client ID in Teams web app".into())
    }

    /// Get the OAuth endpoints from the OpenID discovery document.
    async fn discover_endpoints(&self) -> Result<(String, String), String> {
        let body = self
            .fetch_text(OPENID_CONFIG_URL)
            .await
            .map_err(|e| format!("OpenID discovery failed: {e}"))?;
        let config: OpenIdConfiguration =
            serde_json::from_str(&body).map_err(|e| format!("OpenID parse failed: {e}"))?;
        Ok((config.token_endpoint, config.authorization_endpoint))
    }

    async fn fetch_text(&self, url: &str) -> Result<String, String> {
        self.http
            .get(url)
            .send()
            .await
            .map_err(|e| e.to_string())?
            .text()
            .await
            .map_err(|e| e.to_string())
    }

    /// Try to extract the client ID from an `id_token`'s `aud` claim.
    /// Used as a last resort when page scraping fails: after a successful login,
    /// the audience of the id_token IS the client ID.
    pub fn client_id_from_id_token(id_token: &str) -> Option<String> {
        let payload = id_token.split('.').nth(1)?;
        let decoded = base64::Engine::decode(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD,
            payload.trim_end_matches('='),
        )
        .ok()?;
        let claims: serde_json::Value = serde_json::from_slice(&decoded).ok()?;
        claims
            .get("aud")
            .and_then(|v| v.as_str())
            .map(str::to_owned)
    }
}

/// Search for MSAL client ID patterns in HTML or JS content.
fn extract_client_id(content: &str) -> Option<String> {
    // Pattern 1: clientId in MSAL configuration objects.
    // e.g. clientId:"5e3ce6c0-2b1f-4285-8d4b-75ee78787346" or client_id:"..."
    for pattern in &[
        "clientId:\"",
        "clientId: \"",
        "\"clientId\":\"",
        "client_id:\"",
        "client_id: \"",
    ] {
        if let Some(id) = find_uuid_after(content, pattern) {
            return Some(id);
        }
    }
    // Pattern 2: appId in configuration.
    for pattern in &["appId:\"", "appId: \"", "\"appId\":\""] {
        if let Some(id) = find_uuid_after(content, pattern) {
            return Some(id);
        }
    }
    None
}

/// Find a UUID (8-4-4-4-12 hex format) right after the given needle.
fn find_uuid_after(haystack: &str, needle: &str) -> Option<String> {
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        let value_start = start + pos + needle.len();
        if let Some(value) = haystack.get(value_start..value_start + 36) {
            if is_uuid(value) {
                return Some(value.to_owned());
            }
        }
        start = value_start;
    }
    None
}

fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.as_bytes()[8] == b'-'
        && s.as_bytes()[13] == b'-'
        && s.as_bytes()[18] == b'-'
        && s.as_bytes()[23] == b'-'
        && s.bytes()
            .enumerate()
            .all(|(i, b)| matches!(i, 8 | 13 | 18 | 23) || b.is_ascii_hexdigit())
}

/// Extract <script src="..."> URLs from HTML.
fn extract_script_urls(html: &str) -> Vec<String> {
    let mut urls = Vec::new();
    let mut search = html;
    while let Some(pos) = search.find("<script") {
        let rest = &search[pos..];
        if let Some(end) = rest.find('>') {
            let tag = &rest[..end];
            if let Some(src_start) = tag.find("src=\"") {
                let after_quote = &tag[src_start + 5..];
                if let Some(src_end) = after_quote.find('"') {
                    let src = &after_quote[..src_end];
                    let url = if src.starts_with("http") {
                        src.to_owned()
                    } else if src.starts_with("//") {
                        format!("https:{src}")
                    } else if src.starts_with('/') {
                        format!("https://teams.cloud.microsoft{src}")
                    } else {
                        format!("https://teams.cloud.microsoft/{src}")
                    };
                    // Only fetch JS bundles, not analytics or other scripts.
                    if url.contains(".js") {
                        urls.push(url);
                    }
                }
            }
            search = &search[pos + end + 1..];
        } else {
            break;
        }
    }
    urls
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_client_id_from_js_object() {
        let js = r#"configuration:{clientId:"5e3ce6c0-2b1f-4285-8d4b-75ee78787346",authority:"https://login.microsoftonline.com"}"#;
        assert_eq!(
            extract_client_id(js).as_deref(),
            Some("5e3ce6c0-2b1f-4285-8d4b-75ee78787346")
        );
    }

    #[test]
    fn extracts_client_id_from_json() {
        let json = r#"{"clientId":"abcdef01-2345-6789-abcd-ef0123456789","redirectUri":"/"}"#;
        assert_eq!(
            extract_client_id(json).as_deref(),
            Some("abcdef01-2345-6789-abcd-ef0123456789")
        );
    }

    #[test]
    fn extracts_app_id_pattern() {
        let js = r#"appId:"12345678-1234-1234-1234-123456789abc""#;
        assert_eq!(
            extract_client_id(js).as_deref(),
            Some("12345678-1234-1234-1234-123456789abc")
        );
    }

    #[test]
    fn rejects_non_uuid() {
        let js = r#"clientId:"not-a-uuid-at-all""#;
        assert_eq!(extract_client_id(js), None);
    }

    #[test]
    fn uuid_validation() {
        assert!(is_uuid("5e3ce6c0-2b1f-4285-8d4b-75ee78787346"));
        assert!(!is_uuid("5e3ce6c0-2b1f-4285-8d4b-75ee7878734")); // too short
        assert!(!is_uuid("5e3ce6c0-2b1f-4285-8d4b-75ee787873467")); // too long
        assert!(!is_uuid("5e3ce6c0x2b1f-4285-8d4b-75ee78787346")); // wrong separator
    }

    #[test]
    fn extracts_script_urls_from_html() {
        let html = r#"<html><head><script src="/bundles/main.abcdef.js"></script><script src="https://cdn.example/analytics.min.js"></script></head></html>"#;
        let urls = extract_script_urls(html);
        assert_eq!(urls.len(), 2);
        assert_eq!(
            urls[0],
            "https://teams.cloud.microsoft/bundles/main.abcdef.js"
        );
        assert_eq!(urls[1], "https://cdn.example/analytics.min.js");
    }

    #[test]
    fn skips_non_js_scripts() {
        let html = r#"<script src="/tracking.php"></script>"#;
        assert!(extract_script_urls(html).is_empty());
    }

    #[test]
    fn config_staleness() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let fresh = MsalConfig {
            client_id: "x".into(),
            authority: "x".into(),
            token_endpoint: "x".into(),
            authorize_endpoint: "x".into(),
            discovered_at: now,
        };
        assert!(!fresh.is_stale());

        let stale = MsalConfig {
            discovered_at: now - 8 * 24 * 3600,
            ..fresh
        };
        assert!(stale.is_stale());
    }

    #[test]
    fn client_id_from_id_token_extracts_aud() {
        use base64::Engine as _;
        let claims = serde_json::json!({
            "aud": "5e3ce6c0-2b1f-4285-8d4b-75ee78787346",
            "sub": "user123",
        });
        let token = format!(
            "e30.{}.sig",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims.to_string())
        );
        assert_eq!(
            ConfigDiscovery::client_id_from_id_token(&token).as_deref(),
            Some("5e3ce6c0-2b1f-4285-8d4b-75ee78787346")
        );
    }
}
