//! Consumer presence read for personal Teams Free.
//!
//! Proven live: `POST https://presence.teams.live.com/v1/presence/getpresence/`
//! (`regionGtms.unifiedPresence`) with `X-Skypetoken` (attached by [`PersonalCookieTransport`])
//! and `x-ms-client-consumer-type: teams4life` answers 200 with the same
//! `[{mri, presence: {availability, activity, …}}]` shape the work client parses.
//! The enterprise host `presence.teams.microsoft.com` answers 401 for the consumer token, so
//! personal presence must stay on this host.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};

use serde_json::{Value, json};
use session::{ApiResponse, Method, Request, Scope, Session};

use super::cookie_fetch::PersonalCookieTransport;
use super::protocol::{PersonalOperation, PersonalProtocol};
use crate::cards::CardTransport;
use crate::error::{Error, Result as ChatResult};
use crate::messages::{MessageTransport, ensure_success};
use crate::presence::{MAX_PRESENCE_IDS, PresenceService, UserPresence, non_empty_str};

pub const PERSONAL_PRESENCE_URL: &str = "https://presence.teams.live.com/v1/presence/getpresence/";
/// The global host redirects an account to its region, and a browser refuses that redirect for a
/// request with these headers (`PreflightMissingAllowOriginHeader`). The region is then asked directly.
const PRESENCE_HOSTS: [&str; 4] = [
    "https://presence.teams.live.com",
    "https://noam.presence.teams.live.com",
    "https://emea.presence.teams.live.com",
    "https://apac.presence.teams.live.com",
];
/// Where [`PresenceService`] sends without a discovered endpoint; [`PersonalPresenceTransport`]
/// moves its requests to the personal hosts.
const WORK_HOST: &str = "https://presence.teams.microsoft.com";
/// Index of the host that answered last, tried first the next time.
static ANSWERING_HOST: AtomicUsize = AtomicUsize::new(0);
/// The consumer web client sends this; the service answers 400 with
/// «Consumer client type header must not be empty» when it is missing.
pub const CONSUMER_CLIENT_TYPE_HEADER: &str = "x-ms-client-consumer-type";
pub const CONSUMER_CLIENT_TYPE: &str = "teams4life";
const LIVE_PREFIX: &str = "8:live:";
const ORGID_PREFIX: &str = "8:orgid:";
const OUT_OF_OFFICE: &str = "OutOfOffice";

/// The service's code next to the presence of an account that exists. For an mri without an
/// account it answers `Offline` with another code (40401).
const ACCOUNT_FOUND: i64 = 20000;
/// Bare user id -> its full mri, from a chat's member list or a presence lookup.
static KNOWN_MRIS: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Mutex::default);

/// Chatsvc user ids are bare; consumer accounts address people as `8:live:…` mris, and accounts
/// that began as a Skype name as `8:…`. The presence service tells the two apart.
/// Values that already carry an mri prefix are passed through untouched.
pub fn mri_for_user_id(user_id: &str) -> String {
    if user_id.contains(':') {
        return user_id.to_owned();
    }
    let found = KNOWN_MRIS.lock().expect("mri lock").get(user_id).cloned();
    found.unwrap_or_else(|| format!("{LIVE_PREFIX}{user_id}"))
}

/// The mri each of `mris` has an account under, asking the presence service about unknown ones.
pub async fn account_mris(session: &Session, mris: &[String]) -> Vec<String> {
    let person = |mri: &String| mri.starts_with("8:") && !mri.starts_with(ORGID_PREFIX);
    let unknown: Vec<String> = mris
        .iter()
        .filter(|mri| person(mri))
        .map(|mri| bare_id(mri).to_owned())
        .filter(|id| possible_mris(id).len() > 1)
        .collect();
    if !unknown.is_empty() {
        let _ = presences(&PersonalCookieTransport::new(session), &unknown).await;
    }
    mris.iter()
        .map(|mri| match person(mri) {
            true => {
                let id = bare_id(mri);
                let found = KNOWN_MRIS.lock().expect("mri lock").get(id).cloned();
                found.unwrap_or_else(|| mri.clone())
            }
            false => mri.clone(),
        })
        .collect()
}

/// Every mri the bare `user_id` may stand for, until one is known.
fn possible_mris(user_id: &str) -> Vec<String> {
    let known = KNOWN_MRIS.lock().expect("mri lock").contains_key(user_id);
    if known || user_id.contains(':') || user_id.starts_with(".cid.") {
        return vec![mri_for_user_id(user_id)];
    }
    let mut mris = vec![format!("{LIVE_PREFIX}{user_id}"), format!("8:{user_id}")];
    if uuid::Uuid::try_parse(user_id).is_ok() {
        mris.push(format!("{ORGID_PREFIX}{user_id}"));
    }
    mris
}

/// One answer per person. The same id can name two accounts, `8:live:x` and `8:x`: an account that
/// exists wins over one that does not, then the form the caller asked for first (`8:live:`).
fn existing_accounts(asked: &[String], entries: Vec<Value>) -> Vec<Value> {
    let mri_of = |entry: &Value| {
        let mri = entry.get("mri").and_then(Value::as_str);
        mri.unwrap_or_default().to_owned()
    };
    let rank = |entry: &Value| {
        let mri = mri_of(entry);
        let asked_at = asked.iter().position(|asked| *asked == mri);
        (!exists(entry), asked_at.unwrap_or(usize::MAX))
    };
    let mut best: HashMap<String, Value> = HashMap::new();
    let mut order = Vec::new();
    for entry in entries {
        let id = bare_id(&mri_of(&entry)).to_owned();
        match best.get(&id) {
            Some(kept) if rank(kept) <= rank(&entry) => {}
            Some(_) => {
                best.insert(id, entry);
            }
            None => {
                order.push(id.clone());
                best.insert(id, entry);
            }
        }
    }
    order.iter().filter_map(|id| best.remove(id)).collect()
}

/// Only an explicit success names an account; other codes also come with a placeholder presence.
fn exists(entry: &Value) -> bool {
    entry.get("status").and_then(Value::as_i64) == Some(ACCOUNT_FOUND)
}

fn remember_found(entries: &[Value]) {
    let mut known = KNOWN_MRIS.lock().expect("mri lock");
    for entry in entries.iter().filter(|entry| exists(entry)) {
        if let Some(mri) = entry.get("mri").and_then(Value::as_str) {
            known
                .entry(bare_id(mri).to_owned())
                .or_insert_with(|| mri.to_owned());
        }
    }
}

/// Remembers the full mri of a chat member. It is exact, so it replaces what a lookup found.
pub fn remember_mri(mri: &str) {
    if mri.starts_with("8:") {
        let mut known = KNOWN_MRIS.lock().expect("mri lock");
        known.insert(bare_id(mri).to_owned(), mri.to_owned());
    }
}

fn bare_id(mri: &str) -> &str {
    [ORGID_PREFIX, LIVE_PREFIX, "8:"]
        .iter()
        .find_map(|prefix| mri.strip_prefix(prefix))
        .unwrap_or(mri)
}

pub fn getpresence_request(mris: &[String]) -> Request {
    let body: Vec<Value> = mris.iter().map(|mri| json!({ "mri": mri })).collect();
    Request {
        method: Method::Post,
        headers: vec![(
            CONSUMER_CLIENT_TYPE_HEADER.to_owned(),
            CONSUMER_CLIENT_TYPE.to_owned(),
        )],
        body: Some(Value::Array(body)),
        ..Request::get(PERSONAL_PRESENCE_URL)
    }
}

/// Reads presence for the given chatsvc user ids, chunked the way the work client chunks.
pub async fn presences(
    transport: &PersonalCookieTransport,
    user_ids: &[String],
) -> ChatResult<Vec<UserPresence>> {
    PersonalProtocol::new().ensure_researched(PersonalOperation::Presence)?;
    let mris: Vec<String> = user_ids.iter().flat_map(|id| possible_mris(id)).collect();
    let mut entries = Vec::new();
    for chunk in mris.chunks(MAX_PRESENCE_IDS) {
        let answer = ask_presence(transport, chunk).await?;
        ensure_success(&answer)?;
        entries.extend(answer.body.as_array().cloned().unwrap_or_default());
    }
    let entries = existing_accounts(&mris, entries);
    remember_found(&entries);
    Ok(parse_presences(&Value::Array(entries)))
}

async fn ask_presence<T: MessageTransport>(
    transport: &T,
    mris: &[String],
) -> ChatResult<ApiResponse> {
    ask_region(transport, getpresence_request(mris)).await
}

/// Asks the host that answered last, then the others while the page gets no answer (status 0): a
/// blocked redirect, but also no network or sign-in. Any real answer, also an error, ends it.
async fn ask_region<T: MessageTransport>(
    transport: &T,
    request: Request,
) -> ChatResult<ApiResponse> {
    let Some(path) = request.url.strip_prefix(PRESENCE_HOSTS[0]) else {
        return Err(Error::UnexpectedAnswer("not a presence request".into()));
    };
    let first = ANSWERING_HOST.load(Ordering::Relaxed);
    let mut blocked = None;
    for step in 0..PRESENCE_HOSTS.len() {
        let index = (first + step) % PRESENCE_HOSTS.len();
        let request = Request {
            url: format!("{}{path}", PRESENCE_HOSTS[index]),
            ..request.clone()
        };
        let answer = transport.send(request).await?;
        if answer.status != 0 {
            // After an error the next lookup starts at the global host again.
            let next = if answer.is_success() { index } else { 0 };
            ANSWERING_HOST.store(next, Ordering::Relaxed);
            return Ok(answer);
        }
        blocked.get_or_insert(answer);
    }
    Ok(blocked.expect("at least one host was asked"))
}

/// Carries [`PresenceService`] requests (own status, endpoint, activity) for a personal account.
pub struct PersonalPresenceTransport {
    transport: PersonalCookieTransport,
}

pub fn presence_service(session: &Session) -> PresenceService<PersonalPresenceTransport> {
    PresenceService::with_transport(PersonalPresenceTransport {
        transport: PersonalCookieTransport::new(session),
    })
}

impl CardTransport for PersonalPresenceTransport {
    async fn send(&self, request: Request, _scope: Scope) -> ChatResult<ApiResponse> {
        ask_region(&self.transport, personal_request(request)?).await
    }
}

fn personal_request(mut request: Request) -> ChatResult<Request> {
    let path = request
        .url
        .strip_prefix(WORK_HOST)
        .ok_or_else(|| Error::UnexpectedAnswer("not a presence request".into()))?;
    request.url = format!("{}{path}", PRESENCE_HOSTS[0]);
    request.headers.push((
        CONSUMER_CLIENT_TYPE_HEADER.to_owned(),
        CONSUMER_CLIENT_TYPE.to_owned(),
    ));
    Ok(request)
}

pub fn parse_presences(body: &Value) -> Vec<UserPresence> {
    body.as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let mri = entry.get("mri")?.as_str()?;
            let presence = entry.get("presence")?;
            Some(UserPresence {
                user_id: bare_id(mri).to_owned(),
                availability: presence.get("availability")?.as_str()?.to_owned(),
                activity: if presence
                    .pointer("/calendarData/isOutOfOffice")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    Some(OUT_OF_OFFICE.to_owned())
                } else {
                    presence
                        .get("activity")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                },
                last_active_at: non_empty_str(presence, "lastActiveTime"),
                device_type: non_empty_str(presence, "deviceType"),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only the host with this name reaches a server, as for an account of that region.
    struct Region(&'static str);

    impl MessageTransport for Region {
        async fn send(&self, request: Request) -> ChatResult<ApiResponse> {
            let reached = request.url.contains(self.0);
            Ok(ApiResponse {
                status: if reached { 200 } else { 0 },
                retry_after: None,
                body: json!([]),
            })
        }
    }

    #[tokio::test]
    async fn a_blocked_redirect_falls_back_to_the_accounts_region() {
        for region in ["//noam.", "//apac.", "//emea."] {
            let answer = ask_presence(&Region(region), &["8:live:a".to_owned()])
                .await
                .unwrap();
            assert_eq!(answer.status, 200, "{region}");
        }
        let nowhere = ask_presence(&Region("//nowhere."), &["8:live:a".to_owned()])
            .await
            .unwrap();
        assert_eq!(nowhere.status, 0);
    }

    #[test]
    fn own_status_requests_move_to_the_personal_host() {
        let request = personal_request(Request::get(
            "https://presence.teams.microsoft.com/v1/me/forceavailability/",
        ))
        .unwrap();
        assert_eq!(
            request.url,
            "https://presence.teams.live.com/v1/me/forceavailability/"
        );
        assert!(request.headers.contains(&(
            CONSUMER_CLIENT_TYPE_HEADER.to_owned(),
            CONSUMER_CLIENT_TYPE.to_owned()
        )));
        assert!(personal_request(Request::get("https://evil.example/v1/me/")).is_err());
    }

    #[test]
    fn getpresence_request_carries_consumer_header_and_mris() {
        let request = getpresence_request(&["8:live:example".into()]);
        assert_eq!(request.method, Method::Post);
        assert_eq!(request.url, PERSONAL_PRESENCE_URL);
        assert!(request.headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case(CONSUMER_CLIENT_TYPE_HEADER) && value == CONSUMER_CLIENT_TYPE
        }));
        assert_eq!(request.body, Some(json!([{ "mri": "8:live:example" }])));
    }

    #[test]
    fn bare_ids_become_live_mris_and_mris_pass_through() {
        assert_eq!(mri_for_user_id("example"), "8:live:example");
        assert_eq!(mri_for_user_id("8:orgid:abc"), "8:orgid:abc");
    }

    #[test]
    fn a_skype_name_account_is_found_under_its_own_mri() {
        assert_eq!(
            possible_mris("old.skype.name"),
            ["8:live:old.skype.name", "8:old.skype.name"]
        );
        assert_eq!(possible_mris(".cid.1"), ["8:live:.cid.1"]);
        let entry = |mri: &str, availability: &str, status: i64| json!({"mri": mri, "presence": {"availability": availability}, "status": status});
        let asked: Vec<String> = ["old.skype.name", "nobody"]
            .iter()
            .flat_map(|id| possible_mris(id))
            .collect();
        let entries = existing_accounts(
            &asked,
            vec![
                entry("8:live:old.skype.name", "Offline", 40401),
                entry("8:old.skype.name", "Available", 20000),
                entry("8:live:nobody", "Offline", 40401),
                entry("8:nobody", "Offline", 40401),
            ],
        );
        remember_found(&entries);
        let parsed = parse_presences(&Value::Array(entries));
        let seen: Vec<_> = parsed
            .iter()
            .map(|presence| (presence.user_id.as_str(), presence.availability.as_str()))
            .collect();
        assert_eq!(
            seen,
            [("old.skype.name", "Available"), ("nobody", "Offline")]
        );
        assert_eq!(mri_for_user_id("old.skype.name"), "8:old.skype.name");
        assert_eq!(mri_for_user_id("nobody"), "8:live:nobody");
    }

    #[test]
    fn two_accounts_with_one_name_are_not_mixed_up() {
        let entry = |mri: &str, availability: &str| json!({"mri": mri, "presence": {"availability": availability}, "status": 20000});
        let asked = possible_mris("twin.name");
        // The service answers in any order; the `8:live:` account is the one asked for first.
        for answers in [
            vec![
                entry("8:live:twin.name", "Busy"),
                entry("8:twin.name", "Available"),
            ],
            vec![
                entry("8:twin.name", "Available"),
                entry("8:live:twin.name", "Busy"),
            ],
        ] {
            let kept = existing_accounts(&asked, answers);
            assert_eq!(kept.len(), 1);
            assert_eq!(kept[0]["mri"], "8:live:twin.name");
            remember_found(&kept);
        }
        assert_eq!(mri_for_user_id("twin.name"), "8:live:twin.name");
        // The chat's member list says which of the two it is.
        remember_mri("8:twin.name");
        assert_eq!(possible_mris("twin.name"), ["8:twin.name"]);
    }

    #[test]
    fn parse_presences_reads_availability_and_activity() {
        let parsed = parse_presences(&json!([
            {
                "mri": "8:live:example",
                "presence": {"availability": "Available", "activity": "Available", "deviceType": "Web"},
                "status": 20000
            },
            {"mri": "8:live:away", "presence": {"availability": "Away", "activity": "Away"}},
            {"mri": "8:live:missing"}
        ]));
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].user_id, "example");
        assert_eq!(parsed[0].availability, "Available");
        assert_eq!(parsed[0].activity.as_deref(), Some("Available"));
        assert_eq!(parsed[1].user_id, "away");
    }

    #[test]
    fn out_of_office_calendar_data_wins_over_activity() {
        let parsed = parse_presences(&json!([{
            "mri": "8:live:example",
            "presence": {
                "availability": "Offline",
                "activity": "OffWork",
                "calendarData": {"isOutOfOffice": true}
            }
        }]));
        assert_eq!(parsed[0].activity.as_deref(), Some("OutOfOffice"));
    }

    #[test]
    fn parse_presences_reads_last_active_and_off_work() {
        let parsed = parse_presences(&json!([
            {
                "mri": "8:live:offwork",
                "presence": {
                    "availability": "Offline",
                    "activity": "OffWork",
                    "deviceType": "Mobile",
                    "lastActiveTime": "2026-12-21T09:30:00Z"
                },
                "status": 20000
            },
            {
                "mri": "8:live:offline",
                "presence": {"availability": "Offline", "activity": "Offline"},
                "status": 20000
            }
        ]));
        assert_eq!(parsed.len(), 2);
        assert!(parsed[0].is_off_work());
        assert_eq!(parsed[0].device_type.as_deref(), Some("Mobile"));
        assert_eq!(
            parsed[0].last_active_at.as_deref(),
            Some("2026-12-21T09:30:00Z")
        );
        assert!(!parsed[1].is_off_work());
        assert_eq!(parsed[1].last_active_at, None);
    }
}
