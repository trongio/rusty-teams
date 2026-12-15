use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;

use ring::rand::SecureRandom;

use crate::scope::Scope;

const TOKEN_ENDPOINT_TEMPLATE: &str =
    "https://login.microsoftonline.com/{tenant}/oauth2/v2.0/token";
const DEVICE_CODE_ENDPOINT_TEMPLATE: &str =
    "https://login.microsoftonline.com/{tenant}/oauth2/v2.0/devicecode";

const BACKOFF_BASE: Duration = Duration::from_secs(2);
const BACKOFF_MAX: Duration = Duration::from_secs(300);
const CIRCUIT_OPEN_DURATION: Duration = Duration::from_secs(300);
const CIRCUIT_FAILURE_THRESHOLD: u32 = 3;
const PROACTIVE_REFRESH_MARGIN: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ScopeKey {
    resource: String,
    tenant: Option<String>,
}

impl ScopeKey {
    fn of(scope: &Scope, tenant: Option<&str>) -> Self {
        ScopeKey {
            resource: scope.resource.to_string(),
            tenant: tenant.map(str::to_owned),
        }
    }
}

struct HeldToken {
    token: String,
    usable_until: Instant,
}

struct CircuitState {
    consecutive_failures: u32,
    open_until: Option<Instant>,
    last_backoff: Duration,
}

impl Default for CircuitState {
    fn default() -> Self {
        CircuitState {
            consecutive_failures: 0,
            open_until: None,
            last_backoff: BACKOFF_BASE,
        }
    }
}

impl CircuitState {
    fn is_open(&self) -> bool {
        self.open_until.is_some_and(|until| Instant::now() < until)
    }

    fn record_success(&mut self) {
        self.consecutive_failures = 0;
        self.open_until = None;
        self.last_backoff = BACKOFF_BASE;
    }

    fn record_failure(&mut self) -> Duration {
        self.consecutive_failures += 1;
        let backoff = jittered(self.last_backoff);
        self.last_backoff = (self.last_backoff * 2).min(BACKOFF_MAX);
        if self.consecutive_failures >= CIRCUIT_FAILURE_THRESHOLD {
            self.open_until = Some(Instant::now() + CIRCUIT_OPEN_DURATION);
        }
        backoff
    }
}

#[derive(Debug)]
pub enum TokenError {
    Retryable(String),
    PermanentRefusal(String),
    ConfigStale(String),
    InteractionRequired(String),
    RateLimited { retry_after: Duration },
    CircuitOpen,
}

impl std::fmt::Display for TokenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TokenError::Retryable(msg) => write!(f, "retryable: {msg}"),
            TokenError::PermanentRefusal(msg) => write!(f, "refused: {msg}"),
            TokenError::ConfigStale(msg) => write!(f, "config stale: {msg}"),
            TokenError::InteractionRequired(msg) => write!(f, "interaction required: {msg}"),
            TokenError::RateLimited { retry_after } => {
                write!(f, "rate limited, retry after {}s", retry_after.as_secs())
            }
            TokenError::CircuitOpen => write!(f, "circuit breaker open"),
        }
    }
}

impl std::error::Error for TokenError {}

impl TokenError {
    fn is_retryable(&self) -> bool {
        matches!(
            self,
            TokenError::Retryable(_) | TokenError::RateLimited { .. }
        )
    }
}

/// Credentials needed to refresh tokens.
#[derive(Debug, Clone)]
pub struct RefreshCredential {
    pub refresh_token: String,
    pub client_id: String,
    pub home_tenant: String,
}

/// Token response from the Microsoft token endpoint.
#[derive(Debug, Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    expires_in: u64,
    #[serde(default)]
    scope: Option<String>,
}

/// Error response from the Microsoft token endpoint.
#[derive(Debug, Deserialize)]
struct ErrorResponse {
    error: String,
    #[serde(default)]
    error_description: Option<String>,
    #[serde(default)]
    error_codes: Option<Vec<u64>>,
}

/// The result of a successful token exchange.
#[derive(Debug, Clone)]
pub struct TokenGrant {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_in: Duration,
    pub scopes: Vec<String>,
}

pub struct MsalClient {
    http: reqwest::Client,
    tokens: Mutex<HashMap<ScopeKey, HeldToken>>,
    lookups: Mutex<HashMap<ScopeKey, Arc<tokio::sync::Mutex<()>>>>,
    circuits: Mutex<HashMap<ScopeKey, CircuitState>>,
    rate: Arc<tokio::sync::Semaphore>,
}

impl MsalClient {
    pub fn new() -> Option<Self> {
        crate::native::ensure_crypto_provider();
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .ok()?;
        Some(MsalClient {
            http: client,
            tokens: Mutex::new(HashMap::new()),
            lookups: Mutex::new(HashMap::new()),
            circuits: Mutex::new(HashMap::new()),
            rate: Arc::new(tokio::sync::Semaphore::new(1)),
        })
    }

    pub fn cached_token(&self, scope: &Scope, tenant: Option<&str>) -> Option<String> {
        let key = ScopeKey::of(scope, tenant);
        let tokens = self.tokens.lock().expect("token lock");
        let held = tokens.get(&key)?;
        (Instant::now() < held.usable_until).then(|| held.token.clone())
    }

    pub fn forget(&self, scope: &Scope, tenant: Option<&str>) {
        self.tokens
            .lock()
            .expect("token lock")
            .remove(&ScopeKey::of(scope, tenant));
    }

    fn keep(&self, scope: &Scope, tenant: Option<&str>, grant: &TokenGrant) {
        let Some(usable_until) = token_usable_until(&grant.access_token, PROACTIVE_REFRESH_MARGIN)
        else {
            return;
        };
        self.tokens.lock().expect("token lock").insert(
            ScopeKey::of(scope, tenant),
            HeldToken {
                token: grant.access_token.clone(),
                usable_until,
            },
        );
    }

    /// Get an access token, using the cache or refreshing via the token endpoint.
    /// Callers for the same scope share one lookup (single-flight).
    pub async fn access_token(
        &self,
        scope: &Scope,
        tenant: Option<&str>,
        credential: &RefreshCredential,
    ) -> Result<String, TokenError> {
        if let Some(token) = self.cached_token(scope, tenant) {
            return Ok(token);
        }

        let key = ScopeKey::of(scope, tenant);

        // Circuit breaker check.
        {
            let circuits = self.circuits.lock().expect("circuit lock");
            if let Some(state) = circuits.get(&key) {
                if state.is_open() {
                    return Err(TokenError::CircuitOpen);
                }
            }
        }

        // Single-flight: share one lookup for the same scope.
        let gate = self
            .lookups
            .lock()
            .expect("lookup lock")
            .entry(key.clone())
            .or_default()
            .clone();
        let _turn = gate.lock().await;

        // The caller ahead may have cached it.
        if let Some(token) = self.cached_token(scope, tenant) {
            return Ok(token);
        }

        let result = self.refresh_with_retry(scope, tenant, credential).await;

        match &result {
            Ok(grant) => {
                self.keep(scope, tenant, grant);
                self.circuits
                    .lock()
                    .expect("circuit lock")
                    .entry(key)
                    .or_default()
                    .record_success();
                Ok(grant.access_token.clone())
            }
            Err(_) => {
                self.circuits
                    .lock()
                    .expect("circuit lock")
                    .entry(key)
                    .or_default()
                    .record_failure();
                result.map(|g| g.access_token)
            }
        }
    }

    async fn refresh_with_retry(
        &self,
        scope: &Scope,
        tenant: Option<&str>,
        credential: &RefreshCredential,
    ) -> Result<TokenGrant, TokenError> {
        let mut last_error = None;
        for _ in 0..3 {
            match self.refresh_token(scope, tenant, credential).await {
                Ok(grant) => return Ok(grant),
                Err(e) if e.is_retryable() => {
                    let wait = match &e {
                        TokenError::RateLimited { retry_after } => *retry_after,
                        _ => {
                            let circuits = self.circuits.lock().expect("circuit lock");
                            let key = ScopeKey::of(scope, tenant);
                            circuits
                                .get(&key)
                                .map(|s| s.last_backoff)
                                .unwrap_or(BACKOFF_BASE)
                        }
                    };
                    tokio::time::sleep(wait).await;
                    last_error = Some(e);
                }
                Err(e) => return Err(e),
            }
        }
        Err(last_error.unwrap_or(TokenError::Retryable("max retries exhausted".into())))
    }

    async fn refresh_token(
        &self,
        scope: &Scope,
        tenant: Option<&str>,
        credential: &RefreshCredential,
    ) -> Result<TokenGrant, TokenError> {
        // Global rate limit: one token endpoint call at a time.
        let rate = self.rate.clone();
        let permit = rate.acquire_owned().await.expect("semaphore closed");

        let effective_tenant = tenant.unwrap_or(&credential.home_tenant);
        let url = TOKEN_ENDPOINT_TEMPLATE.replace("{tenant}", effective_tenant);

        let scope_string = format!(
            "{}/.default openid profile offline_access",
            scope.resource.trim_end_matches('/')
        );

        let form_body = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("client_id", &credential.client_id)
            .append_pair("grant_type", "refresh_token")
            .append_pair("refresh_token", &credential.refresh_token)
            .append_pair("scope", &scope_string)
            .finish();

        let response = self
            .http
            .post(&url)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(form_body)
            .send()
            .await
            .map_err(|e: reqwest::Error| TokenError::Retryable(e.to_string()))?;

        // Release the rate-limit permit after a 1-second floor.
        let permit_release = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            drop(permit);
        });

        let status = response.status();
        let retry_after = response
            .headers()
            .get("Retry-After")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<f64>().ok())
            .and_then(|s| Duration::try_from_secs_f64(s).ok());

        if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
            let _ = permit_release.await;
            return Err(TokenError::RateLimited {
                retry_after: retry_after.unwrap_or(Duration::from_secs(5)),
            });
        }

        let body = response
            .text()
            .await
            .map_err(|e: reqwest::Error| TokenError::Retryable(e.to_string()))?;

        if status.is_success() {
            let token_response: TokenResponse =
                serde_json::from_str(&body).map_err(|e| TokenError::Retryable(e.to_string()))?;
            return Ok(TokenGrant {
                access_token: token_response.access_token,
                refresh_token: token_response.refresh_token,
                expires_in: Duration::from_secs(token_response.expires_in),
                scopes: token_response
                    .scope
                    .unwrap_or_default()
                    .split(' ')
                    .map(str::to_owned)
                    .collect(),
            });
        }

        let error_response: ErrorResponse = serde_json::from_str(&body).unwrap_or(ErrorResponse {
            error: format!("HTTP {}", status.as_u16()),
            error_description: Some(body.chars().take(300).collect()),
            error_codes: None,
        });

        Err(classify_error(&error_response, status))
    }

    /// Exchange an authorization code for tokens (used after the OAuth login redirect).
    pub async fn exchange_code(
        &self,
        code: &str,
        redirect_uri: &str,
        client_id: &str,
        code_verifier: &str,
        tenant: &str,
    ) -> Result<TokenGrant, TokenError> {
        let _permit = self.rate.acquire().await.expect("semaphore closed");

        let url = TOKEN_ENDPOINT_TEMPLATE.replace("{tenant}", tenant);

        let form_body = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("client_id", client_id)
            .append_pair("grant_type", "authorization_code")
            .append_pair("code", code)
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("code_verifier", code_verifier)
            .finish();

        let response = self
            .http
            .post(&url)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(form_body)
            .send()
            .await
            .map_err(|e: reqwest::Error| TokenError::Retryable(e.to_string()))?;

        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|e: reqwest::Error| TokenError::Retryable(e.to_string()))?;

        if status.is_success() {
            let token_response: TokenResponse =
                serde_json::from_str(&body).map_err(|e| TokenError::Retryable(e.to_string()))?;
            return Ok(TokenGrant {
                access_token: token_response.access_token,
                refresh_token: token_response.refresh_token,
                expires_in: Duration::from_secs(token_response.expires_in),
                scopes: token_response
                    .scope
                    .unwrap_or_default()
                    .split(' ')
                    .map(str::to_owned)
                    .collect(),
            });
        }

        let error_response: ErrorResponse = serde_json::from_str(&body).unwrap_or(ErrorResponse {
            error: format!("HTTP {}", status.as_u16()),
            error_description: Some(body.chars().take(300).collect()),
            error_codes: None,
        });

        Err(classify_error(&error_response, status))
    }

    /// Start the device code flow: request a device code from Microsoft.
    pub async fn device_code_request(
        &self,
        client_id: &str,
        tenant: &str,
    ) -> Result<DeviceCodeResponse, TokenError> {
        let url = DEVICE_CODE_ENDPOINT_TEMPLATE.replace("{tenant}", tenant);
        let form_body = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("client_id", client_id)
            .append_pair("scope", "openid profile offline_access")
            .finish();

        let response = self
            .http
            .post(&url)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(form_body)
            .send()
            .await
            .map_err(|e: reqwest::Error| TokenError::Retryable(e.to_string()))?;

        let body = response
            .text()
            .await
            .map_err(|e: reqwest::Error| TokenError::Retryable(e.to_string()))?;

        serde_json::from_str(&body)
            .map_err(|e| TokenError::Retryable(format!("device code parse: {e}: {body}")))
    }

    /// Poll the token endpoint until the user completes the device code sign-in.
    pub async fn device_code_poll(
        &self,
        client_id: &str,
        device_code: &str,
        tenant: &str,
        interval: u64,
        expires_in: u64,
    ) -> Result<TokenGrant, TokenError> {
        let deadline = Instant::now() + Duration::from_secs(expires_in);
        let poll_interval = Duration::from_secs(interval.max(5));

        loop {
            tokio::time::sleep(poll_interval).await;

            if Instant::now() > deadline {
                return Err(TokenError::PermanentRefusal(
                    "device code expired before sign-in completed".into(),
                ));
            }

            let url = TOKEN_ENDPOINT_TEMPLATE.replace("{tenant}", tenant);
            let form_body = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("client_id", client_id)
                .append_pair("grant_type", "urn:ietf:params:oauth:grant-type:device_code")
                .append_pair("device_code", device_code)
                .finish();

            let response = self
                .http
                .post(&url)
                .header("Content-Type", "application/x-www-form-urlencoded")
                .body(form_body)
                .send()
                .await
                .map_err(|e: reqwest::Error| TokenError::Retryable(e.to_string()))?;

            let status = response.status();
            let body = response
                .text()
                .await
                .map_err(|e: reqwest::Error| TokenError::Retryable(e.to_string()))?;

            if status.is_success() {
                let token_response: TokenResponse = serde_json::from_str(&body)
                    .map_err(|e| TokenError::Retryable(e.to_string()))?;
                return Ok(TokenGrant {
                    access_token: token_response.access_token,
                    refresh_token: token_response.refresh_token,
                    expires_in: Duration::from_secs(token_response.expires_in),
                    scopes: token_response
                        .scope
                        .unwrap_or_default()
                        .split(' ')
                        .map(str::to_owned)
                        .collect(),
                });
            }

            let error: ErrorResponse = serde_json::from_str(&body).unwrap_or(ErrorResponse {
                error: format!("HTTP {}", status.as_u16()),
                error_description: Some(body.chars().take(300).collect()),
                error_codes: None,
            });

            match error.error.as_str() {
                "authorization_pending" => continue,
                "slow_down" => {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    continue;
                }
                "expired_token" => {
                    return Err(TokenError::PermanentRefusal("device code expired".into()));
                }
                "authorization_declined" => {
                    return Err(TokenError::PermanentRefusal("user declined sign-in".into()));
                }
                _ => return Err(classify_error(&error, status)),
            }
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct DeviceCodeResponse {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in: u64,
    pub interval: u64,
    pub message: String,
}

fn classify_error(response: &ErrorResponse, status: reqwest::StatusCode) -> TokenError {
    let description = response
        .error_description
        .as_deref()
        .unwrap_or("")
        .split('\n')
        .next()
        .unwrap_or("");
    let detail = format!("{}: {}", response.error, description);
    let codes = response.error_codes.as_deref().unwrap_or(&[]);

    // AADSTS700016 — Application not found (client ID changed).
    if codes.contains(&700016) || description.contains("AADSTS700016") {
        return TokenError::ConfigStale(detail);
    }
    // AADSTS7000218 — Request must include client_assertion (app requirements changed).
    if codes.contains(&7000218) || description.contains("AADSTS7000218") {
        return TokenError::ConfigStale(detail);
    }
    // AADSTS50076 — MFA required.
    if codes.contains(&50076) || description.contains("AADSTS50076") {
        return TokenError::InteractionRequired(detail);
    }
    // AADSTS70043 — Refresh token expired.
    if codes.contains(&70043) || description.contains("AADSTS70043") {
        return TokenError::InteractionRequired(detail);
    }
    // AADSTS50173 — Password changed.
    if codes.contains(&50173) || description.contains("AADSTS50173") {
        return TokenError::InteractionRequired(detail);
    }
    // AADSTS65001 — Consent required.
    if codes.contains(&65001) || description.contains("AADSTS65001") {
        return TokenError::InteractionRequired(detail);
    }
    // interaction_required or invalid_grant without a specific code we handle above.
    if response.error == "interaction_required"
        || (response.error == "invalid_grant"
            && (description.contains("interaction_required") || description.contains("AADSTS50")))
    {
        return TokenError::InteractionRequired(detail);
    }
    // AADSTS9002332 — Consumer account on a work-only resource.
    if codes.contains(&9002332) || description.contains("AADSTS9002332") {
        return TokenError::PermanentRefusal(detail);
    }

    if status.is_server_error() {
        return TokenError::Retryable(detail);
    }

    // Other 4xx that we don't specifically handle — not retryable.
    TokenError::PermanentRefusal(detail)
}

/// Generate a PKCE code verifier (43-128 chars, URL-safe random bytes).
pub fn pkce_verifier() -> String {
    let mut bytes = [0u8; 32];
    ring::rand::SystemRandom::new()
        .fill(&mut bytes)
        .expect("system random");
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Compute the S256 code challenge from a code verifier.
pub fn pkce_challenge(verifier: &str) -> String {
    use ring::digest;
    let hash = digest::digest(&digest::SHA256, verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(hash.as_ref())
}

/// Generate a random state parameter for CSRF protection.
pub fn random_state() -> String {
    let mut bytes = [0u8; 32];
    ring::rand::SystemRandom::new()
        .fill(&mut bytes)
        .expect("system random");
    hex_encode(&bytes)
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// Add ±20% jitter to a duration.
fn jittered(base: Duration) -> Duration {
    let mut bytes = [0u8; 4];
    let _ = ring::rand::SystemRandom::new().fill(&mut bytes);
    let factor = u32::from_le_bytes(bytes) as f64 / u32::MAX as f64;
    let jitter = 0.8 + (factor * 0.4); // 0.8 to 1.2
    Duration::from_secs_f64(base.as_secs_f64() * jitter)
}

fn token_usable_until(token: &str, margin: Duration) -> Option<Instant> {
    let payload = token.split('.').nth(1)?;
    let claims: serde_json::Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?)
            .ok()?;
    let exp = claims.get("exp")?.as_u64()?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let left = exp.checked_sub(now)?.checked_sub(margin.as_secs())?;
    Some(Instant::now() + Duration::from_secs(left))
}

/// Extract the account's object ID from an id_token or access token's JWT claims.
pub fn account_id_from_token(token: &str) -> Option<String> {
    let payload = token.split('.').nth(1)?;
    let claims: serde_json::Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?)
            .ok()?;
    claims
        .get("oid")
        .or_else(|| claims.get("sub"))
        .and_then(|v| v.as_str())
        .map(str::to_owned)
}

/// Extract the tenant ID from a JWT token's claims.
pub fn tenant_from_token(token: &str) -> Option<String> {
    let payload = token.split('.').nth(1)?;
    let claims: serde_json::Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?)
            .ok()?;
    claims
        .get("tid")
        .and_then(|v| v.as_str())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_verifier_has_correct_length() {
        let verifier = pkce_verifier();
        assert!(verifier.len() >= 43 && verifier.len() <= 128);
    }

    #[test]
    fn pkce_challenge_is_url_safe_base64() {
        let verifier = pkce_verifier();
        let challenge = pkce_challenge(&verifier);
        assert!(URL_SAFE_NO_PAD.decode(&challenge).is_ok());
        assert_eq!(URL_SAFE_NO_PAD.decode(&challenge).unwrap().len(), 32);
    }

    #[test]
    fn random_state_is_64_hex_chars() {
        let state = random_state();
        assert_eq!(state.len(), 64);
        assert!(state.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn jitter_stays_within_range() {
        let base = Duration::from_secs(10);
        for _ in 0..100 {
            let j = jittered(base);
            assert!(j >= Duration::from_secs(8));
            assert!(j <= Duration::from_secs(12));
        }
    }

    #[test]
    fn classify_unknown_client_as_config_stale() {
        let error = ErrorResponse {
            error: "unauthorized_client".into(),
            error_description: Some("AADSTS700016: Application was not found".into()),
            error_codes: Some(vec![700016]),
        };
        let classified = classify_error(&error, reqwest::StatusCode::BAD_REQUEST);
        assert!(matches!(classified, TokenError::ConfigStale(_)));
    }

    #[test]
    fn classify_mfa_as_interaction_required() {
        let error = ErrorResponse {
            error: "interaction_required".into(),
            error_description: Some("AADSTS50076: MFA required".into()),
            error_codes: Some(vec![50076]),
        };
        let classified = classify_error(&error, reqwest::StatusCode::BAD_REQUEST);
        assert!(matches!(classified, TokenError::InteractionRequired(_)));
    }

    #[test]
    fn classify_expired_refresh_as_interaction_required() {
        let error = ErrorResponse {
            error: "invalid_grant".into(),
            error_description: Some(
                "AADSTS70043: The refresh token has expired due to inactivity".into(),
            ),
            error_codes: Some(vec![70043]),
        };
        let classified = classify_error(&error, reqwest::StatusCode::BAD_REQUEST);
        assert!(matches!(classified, TokenError::InteractionRequired(_)));
    }

    #[test]
    fn classify_consumer_rejection_as_permanent() {
        let error = ErrorResponse {
            error: "invalid_request".into(),
            error_description: Some("AADSTS9002332: do not use /consumers".into()),
            error_codes: Some(vec![9002332]),
        };
        let classified = classify_error(&error, reqwest::StatusCode::BAD_REQUEST);
        assert!(matches!(classified, TokenError::PermanentRefusal(_)));
    }

    #[test]
    fn classify_server_error_as_retryable() {
        let error = ErrorResponse {
            error: "server_error".into(),
            error_description: None,
            error_codes: None,
        };
        let classified = classify_error(&error, reqwest::StatusCode::INTERNAL_SERVER_ERROR);
        assert!(matches!(classified, TokenError::Retryable(_)));
    }

    #[test]
    fn token_usable_until_respects_margin() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let token = format!(
            "e30.{}.sig",
            URL_SAFE_NO_PAD.encode(format!("{{\"exp\":{}}}", now + 3600))
        );
        let until = token_usable_until(&token, Duration::from_secs(300)).unwrap();
        let left = until.saturating_duration_since(Instant::now()).as_secs();
        assert!((3290..=3310).contains(&left), "left={left}");
    }

    #[test]
    fn token_usable_until_none_when_expired() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let token = format!(
            "e30.{}.sig",
            URL_SAFE_NO_PAD.encode(format!("{{\"exp\":{}}}", now + 60))
        );
        assert!(token_usable_until(&token, Duration::from_secs(300)).is_none());
    }

    #[test]
    fn account_id_extracts_oid() {
        let claims = serde_json::json!({
            "oid": "abc-123",
            "tid": "tenant-456",
            "exp": 9999999999u64,
        });
        let token = format!("e30.{}.sig", URL_SAFE_NO_PAD.encode(claims.to_string()));
        assert_eq!(account_id_from_token(&token).as_deref(), Some("abc-123"));
    }

    #[test]
    fn tenant_extracts_tid() {
        let claims = serde_json::json!({
            "oid": "abc-123",
            "tid": "tenant-456",
            "exp": 9999999999u64,
        });
        let token = format!("e30.{}.sig", URL_SAFE_NO_PAD.encode(claims.to_string()));
        assert_eq!(tenant_from_token(&token).as_deref(), Some("tenant-456"));
    }

    #[test]
    fn circuit_breaker_opens_after_threshold() {
        let mut circuit = CircuitState::default();
        assert!(!circuit.is_open());
        circuit.record_failure();
        assert!(!circuit.is_open());
        circuit.record_failure();
        assert!(!circuit.is_open());
        circuit.record_failure();
        assert!(circuit.is_open());
    }

    #[test]
    fn circuit_breaker_resets_on_success() {
        let mut circuit = CircuitState::default();
        circuit.record_failure();
        circuit.record_failure();
        circuit.record_failure();
        assert!(circuit.is_open());
        circuit.record_success();
        assert!(!circuit.is_open());
        assert_eq!(circuit.consecutive_failures, 0);
    }

    #[test]
    fn msal_client_creates() {
        assert!(MsalClient::new().is_some());
    }
}
