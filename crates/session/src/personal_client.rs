//! Teams Free without a browser: sign-in by device code, then the requests of `teams.live.com`.
//!
//! [`PersonalClient::fetch`] takes the arguments of `personal_cookie_fetch.js` and answers in the
//! same shape, so callers do not care which of the two runs. Access tokens stay in memory; the
//! refresh token is kept in the OS keyring only.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use tokio::sync::{Notify, watch};

use crate::msal_store::{self, RefreshTokenEntry};
use crate::token_plane::CONSUMER_TENANT_ID;
use crate::trusted_url::{HostRule, may_carry_credentials, trusted_https_url};

/// The personal Teams desktop client. The web client's id does not allow a device code.
const CLIENT_ID: &str = "8ec6bc83-69c8-4392-8f08-b3c986009232";
const LOGIN: &str = "https://login.microsoftonline.com";
const AUTHZ_URL: &str = "https://teams.live.com/api/auth/v2.0/authz/consumer";
const IMAGE_AUTH_URL: &str = "https://teams.live.com/api/mt/beta/imageauth/cookie";
const ORIGIN: &str = "https://teams.live.com";
const ORIGIN_HOST: &str = "teams.live.com";
const TEAMS_SCOPE: &str = "https://auth.fl.teams.microsoft.com/.default";
const MIDDLE_TIER_SCOPE: &str = "https://mtsvc.fl.teams.microsoft.com/teams.mt.readwrite";
const GRAPH_SCOPE: &str = "https://graph.microsoft.com/Files.ReadWrite";
const AMS_CLIENT_VERSION: &str = "1415/1.0.0.2018090100";

const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const EXPIRY_MARGIN: Duration = Duration::from_secs(60);
const IMAGE_COOKIE_LIFETIME: Duration = Duration::from_secs(30 * 60);
const FAILURE_WAIT: Duration = Duration::from_secs(5);
const MAX_OFFLINE_WAIT: Duration = Duration::from_secs(30);
const UNREACHABLE_WAIT: Duration = Duration::from_secs(2);
const MAX_FAILURE_WAIT: Duration = Duration::from_secs(300);
const MAX_REDIRECTS: usize = 4;
const MAX_BYTES: usize = 60 * 1024 * 1024;

const AMS_HOSTS: &[HostRule] = &[HostRule::Domain("asm.skype.com")];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceCode {
    pub user_code: String,
    pub page: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PersonalSignIn {
    /// Reading the keyring.
    Starting,
    /// Asking Microsoft for a code.
    Requesting,
    AwaitingUser(DeviceCode),
    /// No code is valid; a new one is fetched when the user asks with [`PersonalClient::restart`].
    Stopped,
    SignedIn,
}

/// `until` is wall-clock time: `Instant` stands still while Linux sleeps, and a token would look
/// valid after its time.
struct Held {
    token: String,
    until: SystemTime,
}

struct Skype {
    token: String,
    ams: Option<String>,
    until: SystemTime,
}

/// After a refused lookup everyone else gets the same answer until `until`, so many callers never
/// become many requests to the sign-in service.
struct Failure {
    until: Instant,
    wait: Duration,
    answer: Value,
}

pub struct PersonalClient {
    http: reqwest::Client,
    keyring_key: String,
    refresh_token: Mutex<Option<String>>,
    tokens: tokio::sync::Mutex<HashMap<&'static str, Held>>,
    skype: tokio::sync::Mutex<Option<Skype>>,
    image_cookie: tokio::sync::Mutex<Option<SystemTime>>,
    cookies: Mutex<HashMap<String, String>>,
    failures: Mutex<HashMap<&'static str, Failure>>,
    state: watch::Sender<PersonalSignIn>,
    restart: Notify,
}

impl PersonalClient {
    pub fn new(account: Option<&str>) -> Option<Arc<Self>> {
        crate::native::ensure_crypto_provider();
        let http = reqwest::Client::builder()
            // Our headers would travel to the new address; see `follow_bare`.
            .redirect(reqwest::redirect::Policy::none())
            .timeout(REQUEST_TIMEOUT)
            .build()
            .ok()?;
        Some(Arc::new(PersonalClient {
            http,
            keyring_key: keyring_key(account),
            refresh_token: Mutex::new(None),
            tokens: Default::default(),
            skype: Default::default(),
            image_cookie: Default::default(),
            cookies: Default::default(),
            failures: Default::default(),
            state: watch::channel(PersonalSignIn::Starting).0,
            restart: Notify::new(),
        }))
    }

    pub fn sign_in_state(&self) -> watch::Receiver<PersonalSignIn> {
        self.state.subscribe()
    }

    /// Asks for a new code after the last one expired.
    pub fn restart(&self) {
        self.restart.notify_one();
    }

    pub async fn signed_in(&self) {
        let mut state = self.state.subscribe();
        let _ = state
            .wait_for(|state| *state == PersonalSignIn::SignedIn)
            .await;
    }

    /// Keeps the account signed in for the life of the process: reads the saved login, and shows a
    /// code whenever there is none or Microsoft no longer accepts it.
    pub async fn supervise(self: Arc<Self>) {
        // A locked keyring is not a missing login: a new sign-in would replace the saved one, so
        // that takes the user's click.
        if let Err(error) = self.load_saved().await {
            eprintln!("personal sign-in: keyring not readable: {error}");
            self.state.send_replace(PersonalSignIn::Stopped);
            self.restart.notified().await;
            if let Err(error) = self.load_saved().await {
                eprintln!("personal sign-in: keyring still not readable: {error}");
            }
        }
        let mut state = self.state.subscribe();
        loop {
            if self.has_refresh_token() {
                self.state.send_replace(PersonalSignIn::SignedIn);
                let _ = state
                    .wait_for(|state| *state != PersonalSignIn::SignedIn)
                    .await;
            }
            self.state.send_replace(PersonalSignIn::Requesting);
            if let Err(error) = self.sign_in().await {
                eprintln!("personal sign-in: {error}");
                self.state.send_replace(PersonalSignIn::Stopped);
                self.restart.notified().await;
            }
        }
    }

    async fn load_saved(&self) -> Result<(), String> {
        let entry = msal_store::load_refresh_token_async(self.keyring_key.clone()).await?;
        if let Some(entry) = entry {
            *self.refresh_token.lock().expect("refresh token") = Some(entry.refresh_token);
        }
        Ok(())
    }

    /// Another process of this account may have renewed the login since this one read it.
    async fn load_newer(&self, refused: &str) -> bool {
        self.load_saved().await.is_ok()
            && self
                .refresh_token
                .lock()
                .expect("refresh token")
                .as_deref()
                .is_some_and(|token| token != refused)
    }

    fn has_refresh_token(&self) -> bool {
        self.refresh_token.lock().expect("refresh token").is_some()
    }

    async fn sign_in(&self) -> Result<(), String> {
        let scope = format!("{TEAMS_SCOPE} openid profile offline_access");
        let form = [("client_id", CLIENT_ID), ("scope", scope.as_str())];
        let mut wait = FAILURE_WAIT;
        let (status, code) = loop {
            match self.login("devicecode", &form).await {
                Ok(answer) => break answer,
                // No connection yet, e.g. right after the computer started.
                Err(_) => tokio::time::sleep(wait).await,
            }
            wait = (wait * 2).min(MAX_OFFLINE_WAIT);
        };
        let text = |name: &str| code.get(name).and_then(Value::as_str).map(str::to_owned);
        let (Some(device_code), Some(user_code), Some(page)) = (
            text("device_code"),
            text("user_code"),
            text("verification_uri"),
        ) else {
            return Err(format!("no code: {}", login_error(status, &code)));
        };
        if !may_carry_credentials(&page) {
            return Err("the sign-in page is not a Microsoft address".into());
        }
        let number = |name: &str, fallback| {
            Duration::from_secs(code.get(name).and_then(Value::as_u64).unwrap_or(fallback))
        };
        let deadline = Instant::now() + number("expires_in", 900);
        let mut interval = number("interval", 5).max(Duration::from_secs(5));
        self.state
            .send_replace(PersonalSignIn::AwaitingUser(DeviceCode { user_code, page }));
        loop {
            tokio::time::sleep(interval).await;
            if Instant::now() >= deadline {
                return Err("the code expired".into());
            }
            let form = [
                ("client_id", CLIENT_ID),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ("device_code", &device_code),
            ];
            // A lost connection does not end the sign-in; the code stays valid.
            let Ok((status, answer)) = self.login("token", &form).await else {
                continue;
            };
            if status == 200 {
                let refresh_token = answer
                    .get("refresh_token")
                    .and_then(Value::as_str)
                    .ok_or("the sign-in has no refresh token")?;
                self.forget_tokens().await;
                self.keep_access_token(TEAMS_SCOPE, &answer, &mut *self.tokens.lock().await);
                self.save_refresh_token(refresh_token).await;
                return Ok(());
            }
            match answer.get("error").and_then(Value::as_str) {
                Some("authorization_pending") => {}
                Some("slow_down") => interval += Duration::from_secs(5),
                _ if status == 429 || status >= 500 => interval += Duration::from_secs(5),
                _ => return Err(login_error(status, &answer)),
            }
        }
    }

    fn keep_access_token(
        &self,
        scope: &'static str,
        answer: &Value,
        tokens: &mut HashMap<&'static str, Held>,
    ) -> Option<String> {
        let token = answer.get("access_token").and_then(Value::as_str)?;
        let lifetime = answer
            .get("expires_in")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        tokens.insert(
            scope,
            Held {
                token: token.to_owned(),
                until: expiry(lifetime),
            },
        );
        Some(token.to_owned())
    }

    async fn forget_tokens(&self) {
        self.tokens.lock().await.clear();
        *self.skype.lock().await = None;
        *self.image_cookie.lock().await = None;
        self.cookies.lock().expect("cookies").clear();
        self.failures.lock().expect("failures").clear();
    }

    async fn save_refresh_token(&self, token: &str) {
        *self.refresh_token.lock().expect("refresh token") = Some(token.to_owned());
        let entry = RefreshTokenEntry {
            refresh_token: token.to_owned(),
            home_tenant: CONSUMER_TENANT_ID.to_owned(),
            client_id: CLIENT_ID.to_owned(),
            issued_at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_secs()),
        };
        if let Err(error) =
            msal_store::store_refresh_token_async(self.keyring_key.clone(), entry).await
        {
            eprintln!("personal sign-in: not saved, it lasts until the app closes: {error}");
        }
    }

    async fn login(&self, path: &str, form: &[(&str, &str)]) -> Result<(u16, Value), String> {
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(form)
            .finish();
        let response = self
            .http
            .post(format!("{LOGIN}/{CONSUMER_TENANT_ID}/oauth2/v2.0/{path}"))
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await
            .map_err(|error| error.without_url().to_string())?;
        let status = response.status().as_u16();
        let retry_after = retry_after(&response);
        let text = response
            .text()
            .await
            .map_err(|error| error.without_url().to_string())?;
        let mut answer = serde_json::from_str(&text).unwrap_or(Value::Null);
        if !answer.is_object() {
            answer = json!({});
        }
        answer["retryAfter"] = json!(retry_after);
        Ok((status, answer))
    }

    fn recent_failure(&self, what: &'static str) -> Option<Value> {
        let failures = self.failures.lock().expect("failures");
        let failure = failures.get(what)?;
        (Instant::now() < failure.until).then(|| failure.answer.clone())
    }

    fn failed(&self, what: &'static str, answer: Value) -> Value {
        let mut failures = self.failures.lock().expect("failures");
        let asked = answer
            .get("retryAfter")
            .and_then(Value::as_str)
            .and_then(|seconds| seconds.trim().parse().ok())
            .map(Duration::from_secs);
        let wait = failures
            .get(what)
            .map_or(FAILURE_WAIT, |failure| failure.wait * 2)
            .min(MAX_FAILURE_WAIT)
            .max(asked.unwrap_or_default());
        failures.insert(
            what,
            Failure {
                until: Instant::now() + wait,
                wait,
                answer: answer.clone(),
            },
        );
        answer
    }

    /// A lost connection is no refusal: the wait stays short, so the app is back soon after it.
    fn unreachable(&self, what: &'static str, answer: Value) -> Value {
        self.failures.lock().expect("failures").insert(
            what,
            Failure {
                until: Instant::now() + UNREACHABLE_WAIT,
                wait: UNREACHABLE_WAIT,
                answer: answer.clone(),
            },
        );
        answer
    }

    fn worked(&self, what: &'static str) {
        self.failures.lock().expect("failures").remove(what);
    }

    /// `used` is a token the service just refused; `None` takes the one in memory.
    async fn access_token(&self, scope: &'static str, used: Option<&str>) -> Result<String, Value> {
        // Held over the request: callers that arrive meanwhile get its token.
        let mut tokens = self.tokens.lock().await;
        if let Some(held) = tokens.get(scope)
            && SystemTime::now() < held.until
            && used != Some(held.token.as_str())
        {
            return Ok(held.token.clone());
        }
        if let Some(failure) = self.recent_failure(scope) {
            return Err(failure);
        }
        let scopes = format!("{scope} openid profile offline_access");
        loop {
            let saved = self.refresh_token.lock().expect("refresh token").clone();
            let Some(refresh_token) = saved else {
                return Err(refusal(0, "sign-in required"));
            };
            let form = [
                ("client_id", CLIENT_ID),
                ("grant_type", "refresh_token"),
                ("refresh_token", &refresh_token),
                ("scope", &scopes),
            ];
            let (status, answer) = self.login("token", &form).await.map_err(|error| {
                self.unreachable(scope, refusal(0, &format!("sign-in unreachable: {error}")))
            })?;
            let token = match status {
                200 => self.keep_access_token(scope, &answer, &mut tokens),
                _ => None,
            };
            let Some(token) = token else {
                // Only the main scope decides about the sign-in: a service the account may not use
                // must not sign it out of everything else.
                if scope == TEAMS_SCOPE
                    && answer.get("error").and_then(Value::as_str) == Some("invalid_grant")
                {
                    if self.load_newer(&refresh_token).await {
                        continue;
                    }
                    *self.refresh_token.lock().expect("refresh token") = None;
                    self.state.send_replace(PersonalSignIn::Requesting);
                }
                let mut refused = refusal(0, &login_error(status, &answer));
                refused["retryAfter"] = answer["retryAfter"].clone();
                return Err(self.failed(scope, refused));
            };
            self.worked(scope);
            if let Some(renewed) = answer.get("refresh_token").and_then(Value::as_str)
                && renewed != refresh_token
            {
                self.save_refresh_token(renewed).await;
            }
            return Ok(token);
        }
    }

    /// The SkypeToken and the account's AMS host. `used` as in [`Self::access_token`].
    async fn skype(&self, used: Option<&str>) -> Result<(String, Option<String>), Value> {
        let mut held = self.skype.lock().await;
        if let Some(skype) = held.as_ref()
            && SystemTime::now() < skype.until
            && used != Some(skype.token.as_str())
        {
            return Ok((skype.token.clone(), skype.ams.clone()));
        }
        if let Some(failure) = self.recent_failure(AUTHZ_URL) {
            return Err(failure);
        }
        let mut bearer = self.access_token(TEAMS_SCOPE, None).await?;
        let mut answer = self.authz(&bearer).await;
        if status_of(&answer) == 401 {
            bearer = self.access_token(TEAMS_SCOPE, Some(&bearer)).await?;
            answer = self.authz(&bearer).await;
        }
        let status = status_of(&answer);
        if status == 0 {
            return Err(self.unreachable(AUTHZ_URL, answer));
        }
        if status != 200 {
            let mut refused = refusal(status, &format!("authz_http_{status}"));
            refused["retryAfter"] = answer["retryAfter"].clone();
            return Err(self.failed(AUTHZ_URL, refused));
        }
        let Some(token) = answer
            .pointer("/body/skypeToken/skypetoken")
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty())
        else {
            return Err(self.failed(AUTHZ_URL, refusal(0, "authz_no_skypetoken")));
        };
        self.worked(AUTHZ_URL);
        let lifetime = answer
            .pointer("/body/skypeToken/expiresIn")
            .and_then(Value::as_u64)
            .unwrap_or(3600);
        let ams = answer
            .pointer("/body/regionGtms/ams")
            .and_then(Value::as_str)
            .map(str::to_owned);
        *held = Some(Skype {
            token: token.to_owned(),
            ams: ams.clone(),
            until: expiry(lifetime),
        });
        Ok((token.to_owned(), ams))
    }

    pub async fn skype_token(&self, used: Option<&str>) -> Result<String, String> {
        match self.skype(used).await {
            Ok((token, _)) => Ok(token),
            Err(answer) => Err(answer["body"].as_str().unwrap_or("no token").to_owned()),
        }
    }

    async fn authz(&self, bearer: &str) -> Value {
        let request = self
            .http
            .post(AUTHZ_URL)
            .bearer_auth(bearer)
            .header("Content-Type", "application/json")
            .header("x-ms-client-type", "desktop")
            .header("x-ms-client-version", "27/24010100000")
            .body("{}");
        self.answer(AUTHZ_URL, request, false, false).await
    }

    async fn prime_image_cookie(&self, skype: &str, force: bool) -> Result<(), Value> {
        let mut primed = self.image_cookie.lock().await;
        if !force && primed.is_some_and(|until| SystemTime::now() < until) {
            return Ok(());
        }
        if let Some(failure) = self.recent_failure(IMAGE_AUTH_URL) {
            return Err(failure);
        }
        let bearer = self.access_token(MIDDLE_TIER_SCOPE, None).await?;
        let request = self
            .http
            .post(IMAGE_AUTH_URL)
            .bearer_auth(bearer)
            .header("X-Skypetoken", skype)
            .header("x-ms-client-type", "web")
            // Without it the service answers 403 and sets no cookie.
            .header("Origin", ORIGIN)
            .header("Content-Length", "0");
        let answer = self.answer(IMAGE_AUTH_URL, request, false, false).await;
        let status = status_of(&answer);
        if status == 0 {
            return Err(self.unreachable(IMAGE_AUTH_URL, answer));
        }
        if !(200..300).contains(&status) {
            let mut refused = refusal(status, &format!("imageauth_http_{status}"));
            refused["retryAfter"] = answer["retryAfter"].clone();
            return Err(self.failed(IMAGE_AUTH_URL, refused));
        }
        self.worked(IMAGE_AUTH_URL);
        *primed = Some(SystemTime::now() + IMAGE_COOKIE_LIFETIME);
        Ok(())
    }

    /// Answers `{status, retryAfter, body}`; status 0 when the request got no usable answer.
    /// `extra` is time on top of the usual timeout, for a large file.
    pub async fn fetch(&self, args: &Value, extra: Duration) -> Value {
        self.try_fetch(args, extra)
            .await
            .unwrap_or_else(|refused| refused)
    }

    async fn try_fetch(&self, args: &Value, extra: Duration) -> Result<Value, Value> {
        let mode = args.get("authMode").and_then(Value::as_str).unwrap_or("");
        if mode == "identity" {
            let (token, _) = self.skype(None).await?;
            return Ok(json!({"status": 200, "body": {"skypeId": skype_id(&token)}}));
        }
        if let Some(upload) = args.get("upload") {
            let (token, ams) = self.skype(None).await?;
            let answer = self
                .upload_image(&token, ams.as_deref(), upload, extra)
                .await;
            if status_of(&answer) != 401 {
                return Ok(answer);
            }
            let (token, ams) = self.skype(Some(&token)).await?;
            return Ok(self
                .upload_image(&token, ams.as_deref(), upload, extra)
                .await);
        }
        let url = args.get("url").and_then(Value::as_str).unwrap_or("");
        if !may_carry_credentials(url) {
            return Err(refusal(0, "untrusted_host"));
        }
        crate::request_count::note(url);
        if mode == "graph" {
            let token = self.access_token(GRAPH_SCOPE, None).await?;
            let answer = self.send(args, url, mode, &token, None, extra).await;
            if status_of(&answer) != 401 {
                return Ok(answer);
            }
            let token = self.access_token(GRAPH_SCOPE, Some(&token)).await?;
            return Ok(self.send(args, url, mode, &token, None, extra).await);
        }
        let middle_tier = mode.is_empty() && url.contains("/api/mt/");
        let (token, _) = self.skype(None).await?;
        if mode == "cookie" {
            self.prime_image_cookie(&token, false).await?;
        }
        let bearer = match middle_tier {
            true => Some(self.access_token(MIDDLE_TIER_SCOPE, None).await?),
            false => None,
        };
        let answer = self
            .send(args, url, mode, &token, bearer.as_deref(), extra)
            .await;
        if status_of(&answer) != 401 {
            return Ok(answer);
        }
        let (token, _) = self.skype(Some(&token)).await?;
        if mode == "cookie" {
            self.prime_image_cookie(&token, true).await?;
        }
        let bearer = match bearer {
            Some(used) => Some(self.access_token(MIDDLE_TIER_SCOPE, Some(&used)).await?),
            None => None,
        };
        Ok(self
            .send(args, url, mode, &token, bearer.as_deref(), extra)
            .await)
    }

    async fn send(
        &self,
        args: &Value,
        url: &str,
        mode: &str,
        token: &str,
        bearer: Option<&str>,
        extra: Duration,
    ) -> Value {
        let method = args.get("method").and_then(Value::as_str).unwrap_or("GET");
        let Ok(method) = reqwest::Method::from_bytes(method.as_bytes()) else {
            return refusal(0, "unknown_method");
        };
        let bodyless = args.get("body").is_none_or(Value::is_null);
        let wants_length = bodyless && method != reqwest::Method::GET;
        let redirects = method == reqwest::Method::GET && matches!(mode, "graph" | "skype_token");
        let mut headers = headers_of(args);
        let mut set = |name: &str, value: &str, replace: bool| {
            let known = headers
                .iter()
                .position(|(known, _)| known.eq_ignore_ascii_case(name));
            match known {
                Some(index) if replace => headers[index].1 = value.to_owned(),
                Some(_) => {}
                None => headers.push((name.to_owned(), value.to_owned())),
            }
        };
        set("Origin", ORIGIN, false);
        match mode {
            "cookie" => {}
            "graph" => set("Authorization", &format!("Bearer {token}"), true),
            "skype_token" => {
                set("Authorization", &format!("skype_token {token}"), true);
                set("x-ms-client-version", AMS_CLIENT_VERSION, false);
            }
            _ => {
                set("X-Skypetoken", token, true);
                // Without both, chatsvc and CSA hide the chats that came from Skype.
                if url.contains("/api/csa/") || url.contains("/api/chatsvc/") {
                    set("ms-ic3-product", "tfl", false);
                    set("ms-ic3-additional-product", "Sfl", false);
                }
                if let Some(bearer) = bearer {
                    set("Authorization", &format!("Bearer {bearer}"), true);
                }
            }
        }
        if !bodyless {
            set("Content-Type", "application/json", false);
        }
        let mut request = self
            .http
            .request(method, url)
            .timeout(REQUEST_TIMEOUT + extra);
        for (name, value) in &headers {
            request = request.header(name, value);
        }
        if !bodyless && mode != "skype_token" && mode != "cookie" {
            request = request.body(match &args["body"] {
                Value::String(text) if mode != "graph" => text.clone(),
                body => body.to_string(),
            });
        } else if wants_length {
            request = request.header("Content-Length", "0");
        }
        if let Some(cookies) = self.cookies_for(url, mode) {
            request = request.header("Cookie", cookies);
        }
        let binary = args.get("binary").and_then(Value::as_bool) == Some(true);
        self.answer(url, request, binary, redirects).await
    }

    async fn answer(
        &self,
        url: &str,
        request: reqwest::RequestBuilder,
        binary: bool,
        redirects: bool,
    ) -> Value {
        let mut response = match request.send().await {
            Ok(response) => response,
            Err(error) => return refusal(0, &error.without_url().to_string()),
        };
        if url == IMAGE_AUTH_URL {
            self.keep_cookies(&response);
        }
        if response.status().is_redirection() {
            if !redirects {
                return refusal(0, "redirect_not_followed");
            }
            response = match self.follow_bare(response).await {
                Ok(response) => response,
                Err(error) => return refusal(0, &error),
            };
        }
        read_answer(response, binary).await
    }

    /// Follows a download to its storage address, which carries its own permission: none of our
    /// headers go there.
    async fn follow_bare(
        &self,
        mut response: reqwest::Response,
    ) -> Result<reqwest::Response, String> {
        for _ in 0..MAX_REDIRECTS {
            if !response.status().is_redirection() {
                return Ok(response);
            }
            let target = response
                .headers()
                .get("Location")
                .and_then(|value| value.to_str().ok())
                .and_then(|location| response.url().join(location).ok())
                .filter(|target| target.scheme() == "https")
                .ok_or("redirect_without_address")?;
            response = self
                .http
                .get(target)
                .send()
                .await
                .map_err(|error| error.without_url().to_string())?;
        }
        Err("too_many_redirects".into())
    }

    /// Only pictures sign in by cookie. The chat service trusts a `skypetoken` cookie over the
    /// token in the header: with an outdated one it refuses every request (error 911).
    fn cookies_for(&self, url: &str, mode: &str) -> Option<String> {
        let own_host = url::Url::parse(url).is_ok_and(|url| url.host_str() == Some(ORIGIN_HOST));
        let cookies = self.cookies.lock().expect("cookies");
        if mode != "cookie" || !own_host || cookies.is_empty() {
            return None;
        }
        let pairs: Vec<String> = cookies
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect();
        Some(pairs.join("; "))
    }

    fn keep_cookies(&self, response: &reqwest::Response) {
        let mut cookies = self.cookies.lock().expect("cookies");
        for line in response.headers().get_all("Set-Cookie") {
            let Some((name, value)) = line.to_str().ok().and_then(cookie_pair) else {
                continue;
            };
            match value.is_empty() {
                true => cookies.remove(name),
                false => cookies.insert(name.to_owned(), value.to_owned()),
            };
        }
    }

    /// Creates an AMS image that the conversation's members can read, then stores its bytes.
    async fn upload_image(
        &self,
        token: &str,
        ams: Option<&str>,
        upload: &Value,
        extra: Duration,
    ) -> Value {
        let Some(host) = ams.and_then(|ams| trusted_https_url(ams, AMS_HOSTS)) else {
            return refusal(0, "authz_untrusted_ams_host");
        };
        let base = host.origin().ascii_serialization();
        let text = |name: &str| upload.get(name).and_then(Value::as_str).unwrap_or("");
        let Ok(bytes) = STANDARD.decode(text("base64")) else {
            return refusal(0, "upload_not_base64");
        };
        let objects = format!("{base}/v1/objects/");
        let authorized = |request: reqwest::RequestBuilder| {
            request
                .header("Authorization", format!("skype_token {token}"))
                .header("x-ms-client-version", AMS_CLIENT_VERSION)
                .header("Origin", ORIGIN)
        };
        let body = json!({
            "type": "pish/image",
            "permissions": {text("conversationId"): ["read"]},
            "sharingMode": "Inline",
            "filename": text("filename"),
        });
        let create = authorized(self.http.post(&objects))
            .header("Content-Type", "application/json")
            .header("Accept", "application/json")
            .body(body.to_string());
        let created = self.answer(&objects, create, false, false).await;
        if !(200..300).contains(&status_of(&created)) {
            return created;
        }
        let Some(id) = created
            .pointer("/body/id")
            .and_then(Value::as_str)
            .filter(|id| {
                !id.is_empty()
                    && id
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            })
        else {
            return refusal(0, "create_no_id");
        };
        let length = bytes.len();
        let target = format!("{objects}{id}/content/imgpsh");
        let put = authorized(self.http.put(&target))
            .timeout(REQUEST_TIMEOUT + extra)
            .header("Content-Type", "application/octet-stream")
            .header(
                "Content-Range",
                format!("bytes 0-{}/{length}", length.saturating_sub(1)),
            )
            .body(bytes);
        let stored = self.answer(&target, put, false, false).await;
        if !(200..300).contains(&status_of(&stored)) {
            return stored;
        }
        json!({"status": status_of(&stored), "body": {"id": id, "base": base}})
    }
}

fn keyring_key(account: Option<&str>) -> String {
    format!("personal:{}", account.unwrap_or("default"))
}

/// Removes the saved logins of `account`, personal and work, for a sign-out.
pub fn delete_saved_sign_in(account: Option<&str>) -> Result<(), String> {
    let work = msal_store::delete_refresh_token(account.unwrap_or("default"));
    msal_store::delete_refresh_token(&keyring_key(account)).and(work)
}

fn expiry(lifetime_seconds: u64) -> SystemTime {
    SystemTime::now() + Duration::from_secs(lifetime_seconds).saturating_sub(EXPIRY_MARGIN)
}

fn refusal(status: u16, reason: &str) -> Value {
    json!({"status": status, "body": reason})
}

fn status_of(answer: &Value) -> u16 {
    answer
        .get("status")
        .and_then(Value::as_u64)
        .and_then(|status| u16::try_from(status).ok())
        .unwrap_or(0)
}

/// Error name and AADSTS code only: the full text names the account and trace ids.
fn login_error(status: u16, answer: &Value) -> String {
    let name = answer
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or("no_answer");
    let code = answer
        .pointer("/error_codes/0")
        .and_then(Value::as_u64)
        .map(|code| format!(" AADSTS{code}"))
        .unwrap_or_default();
    format!("sign-in HTTP {status}: {name}{code}")
}

fn headers_of(args: &Value) -> Vec<(String, String)> {
    args.get("headers")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_owned())))
        .collect()
}

fn cookie_pair(line: &str) -> Option<(&str, &str)> {
    let (name, value) = line.split(';').next()?.split_once('=')?;
    let name = name.trim();
    (!name.is_empty()).then(|| (name, value.trim()))
}

fn skype_id(token: &str) -> String {
    token
        .split('.')
        .nth(1)
        .and_then(|claims| URL_SAFE_NO_PAD.decode(claims.trim_end_matches('=')).ok())
        .and_then(|claims| serde_json::from_slice::<Value>(&claims).ok())
        .and_then(|claims| claims.get("skypeid")?.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn retry_after(response: &reqwest::Response) -> Option<String> {
    let value = response.headers().get("Retry-After")?;
    value.to_str().ok().map(str::to_owned)
}

async fn read_answer(mut response: reqwest::Response, binary: bool) -> Value {
    let status = response.status();
    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    };
    let retry_after = retry_after(&response);
    let content_type = header("Content-Type").unwrap_or_default();
    let mut bytes = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) if bytes.len() + chunk.len() > MAX_BYTES => {
                return refusal(413, "answer_too_large");
            }
            Ok(Some(chunk)) => bytes.extend_from_slice(&chunk),
            Ok(None) => break,
            Err(error) => return refusal(0, &error.without_url().to_string()),
        }
    }
    let body = if binary && status.is_success() {
        json!({"base64": STANDARD.encode(&bytes), "contentType": content_type})
    } else if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    json!({"status": status.as_u16(), "retryAfter": retry_after, "body": body})
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;

    use super::*;

    fn client() -> Arc<PersonalClient> {
        PersonalClient::new(Some("personal-client-test")).unwrap()
    }

    /// Answers one request and returns what it received.
    async fn serve_once(answer: &'static str) -> (String, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}/", listener.local_addr().unwrap());
        let seen = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buffer = vec![0; 8192];
            let read = stream.read(&mut buffer).await.unwrap();
            stream.write_all(answer.as_bytes()).await.unwrap();
            String::from_utf8_lossy(&buffer[..read]).to_ascii_lowercase()
        });
        (address, seen)
    }

    #[test]
    fn only_picture_requests_carry_the_cookies() {
        let client = client();
        client
            .cookies
            .lock()
            .unwrap()
            .insert("skypetoken".to_owned(), "outdated".to_owned());
        let chat = "https://teams.live.com/api/chatsvc/consumer/v1/x";
        let picture = "https://teams.live.com/api/mt/beta/users/x/profilepicturev2";
        assert_eq!(client.cookies_for(chat, ""), None);
        assert_eq!(
            client.cookies_for(picture, "cookie").as_deref(),
            Some("skypetoken=outdated")
        );
        assert_eq!(
            client.cookies_for("https://other.example/x", "cookie"),
            None
        );
    }

    #[tokio::test]
    async fn chat_requests_carry_the_skype_token_and_both_product_headers() {
        let (address, seen) =
            serve_once("HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\n{\"ok\":true}").await;
        let url = format!("{address}api/chatsvc/consumer/v1/x");
        let args = json!({"method": "POST", "headers": {}, "body": {"content": "hi"}});
        let answer = client()
            .send(&args, &url, "", "skype", None, Duration::ZERO)
            .await;
        assert_eq!(answer["status"], 200);
        assert_eq!(answer["body"], json!({"ok": true}));
        let request = seen.await.unwrap();
        for part in [
            "x-skypetoken: skype",
            "ms-ic3-product: tfl",
            "ms-ic3-additional-product: sfl",
            "content-type: application/json",
            "{\"content\":\"hi\"}",
        ] {
            assert!(request.contains(part), "{part}");
        }
    }

    #[tokio::test]
    async fn a_redirect_never_gets_the_skype_token() {
        let (address, _seen) = serve_once(
            "HTTP/1.1 301 Moved\r\nLocation: https://example.com/\r\nContent-Length: 0\r\n\r\n",
        )
        .await;
        let args = json!({"method": "POST", "headers": {}});
        let answer = client()
            .send(&args, &address, "", "skype", None, Duration::ZERO)
            .await;
        assert_eq!(answer["status"], 0);
        assert_eq!(answer["body"], "redirect_not_followed");
    }

    #[tokio::test]
    async fn credentials_stay_off_other_hosts_and_need_a_sign_in() {
        let client = client();
        let answer = client
            .fetch(&json!({"url": "https://evil.example/"}), Duration::ZERO)
            .await;
        assert_eq!(answer["body"], "untrusted_host");
        let answer = client
            .fetch(
                &json!({"url": "https://teams.live.com/api/csa/x"}),
                Duration::ZERO,
            )
            .await;
        assert_eq!(answer["body"], "sign-in required");
    }

    #[test]
    fn repeated_failures_wait_longer_and_honour_retry_after() {
        let client = client();
        assert!(client.recent_failure(TEAMS_SCOPE).is_none());
        client.failed(TEAMS_SCOPE, refusal(0, "down"));
        assert!(client.recent_failure(TEAMS_SCOPE).is_some());
        client.failed(TEAMS_SCOPE, refusal(0, "down"));
        assert_eq!(
            client.failures.lock().unwrap()[TEAMS_SCOPE].wait,
            FAILURE_WAIT * 2
        );
        client.failed(AUTHZ_URL, json!({"status": 429, "retryAfter": "120"}));
        assert_eq!(
            client.failures.lock().unwrap()[AUTHZ_URL].wait,
            Duration::from_secs(120)
        );
        client.worked(TEAMS_SCOPE);
        assert!(client.recent_failure(TEAMS_SCOPE).is_none());
    }

    #[test]
    fn a_lost_connection_never_waits_longer() {
        let client = client();
        for _ in 0..10 {
            client.unreachable(TEAMS_SCOPE, refusal(0, "offline"));
        }
        assert_eq!(
            client.failures.lock().unwrap()[TEAMS_SCOPE].wait,
            UNREACHABLE_WAIT
        );
    }

    #[test]
    fn errors_for_the_log_leave_the_account_out() {
        let answer = json!({"error": "invalid_grant", "error_codes": [70008],
            "error_description": "AADSTS70008: ada@example.com"});
        assert_eq!(
            login_error(400, &answer),
            "sign-in HTTP 400: invalid_grant AADSTS70008"
        );
    }

    #[test]
    fn reads_cookies_and_the_account_id() {
        assert_eq!(cookie_pair("a=b=c; path=/; secure"), Some(("a", "b=c")));
        assert_eq!(cookie_pair("; path=/"), None);
        let claims = URL_SAFE_NO_PAD.encode(r#"{"skypeid":"live:example"}"#);
        assert_eq!(skype_id(&format!("h.{claims}.s")), "live:example");
        assert_eq!(skype_id("garbage"), "");
    }
}
