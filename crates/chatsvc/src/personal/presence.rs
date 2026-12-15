//! Consumer presence read for personal Teams Free.
//!
//! Proven live: `POST https://presence.teams.live.com/v1/presence/getpresence/`
//! (`regionGtms.unifiedPresence`) with `X-Skypetoken` (attached by [`PersonalCookieTransport`])
//! and `x-ms-client-consumer-type: teams4life` answers 200 with the same
//! `[{mri, presence: {availability, activity, …}}]` shape the work client parses.
//! The enterprise host `presence.teams.microsoft.com` answers 401 for the consumer token, so
//! personal presence must stay on this host.

use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value, json};
use session::{ApiResponse, Method, Request};

use super::cookie_fetch::PersonalCookieTransport;
use super::protocol::{PersonalOperation, PersonalProtocol};
use crate::error::Result as ChatResult;
use crate::messages::{MessageTransport, ensure_success};
use crate::presence::{MAX_PRESENCE_IDS, UserPresence};

pub const PERSONAL_PRESENCE_URL: &str = "https://presence.teams.live.com/v1/presence/getpresence/";
/// The global host redirects an account to its region, and a browser refuses that redirect for a
/// request with these headers (`PreflightMissingAllowOriginHeader`). The region is then asked directly.
const PRESENCE_URLS: [&str; 4] = [
    PERSONAL_PRESENCE_URL,
    "https://noam.presence.teams.live.com/v1/presence/getpresence/",
    "https://emea.presence.teams.live.com/v1/presence/getpresence/",
    "https://apac.presence.teams.live.com/v1/presence/getpresence/",
];
/// Index of the host that answered last, tried first the next time.
static ANSWERING_HOST: AtomicUsize = AtomicUsize::new(0);
/// The consumer web client sends this; the service answers 400 with
/// «Consumer client type header must not be empty» when it is missing.
pub const CONSUMER_CLIENT_TYPE_HEADER: &str = "x-ms-client-consumer-type";
pub const CONSUMER_CLIENT_TYPE: &str = "teams4life";
const LIVE_PREFIX: &str = "8:live:";
const ORGID_PREFIX: &str = "8:orgid:";
const OUT_OF_OFFICE: &str = "OutOfOffice";

/// Chatsvc user ids are bare; consumer accounts address people as `8:live:…` mris.
/// Values that already carry an mri prefix are passed through untouched.
pub fn mri_for_user_id(user_id: &str) -> String {
    if user_id.contains(':') {
        user_id.to_owned()
    } else {
        format!("{LIVE_PREFIX}{user_id}")
    }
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
    let mris: Vec<String> = user_ids.iter().map(|id| mri_for_user_id(id)).collect();
    let mut found = Vec::new();
    for chunk in mris.chunks(MAX_PRESENCE_IDS) {
        let answer = ask_presence(transport, chunk).await?;
        ensure_success(&answer)?;
        found.extend(parse_presences(&answer.body));
    }
    Ok(found)
}

/// Asks the host that answered last, then the others while the browser blocks the request
/// (status 0). Any real answer, also an error, ends the search.
async fn ask_presence<T: MessageTransport>(
    transport: &T,
    mris: &[String],
) -> ChatResult<ApiResponse> {
    let first = ANSWERING_HOST.load(Ordering::Relaxed);
    let mut blocked = None;
    for step in 0..PRESENCE_URLS.len() {
        let index = (first + step) % PRESENCE_URLS.len();
        let request = Request {
            url: PRESENCE_URLS[index].to_owned(),
            ..getpresence_request(mris)
        };
        let answer = transport.send(request).await?;
        if answer.status != 0 {
            if answer.is_success() {
                ANSWERING_HOST.store(index, Ordering::Relaxed);
            }
            return Ok(answer);
        }
        blocked.get_or_insert(answer);
    }
    Ok(blocked.expect("at least one host was asked"))
}

pub fn parse_presences(body: &Value) -> Vec<UserPresence> {
    body.as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let mri = entry.get("mri")?.as_str()?;
            let presence = entry.get("presence")?;
            Some(UserPresence {
                user_id: mri
                    .strip_prefix(ORGID_PREFIX)
                    .or_else(|| mri.strip_prefix(LIVE_PREFIX))
                    .or_else(|| mri.strip_prefix("8:"))
                    .unwrap_or(mri)
                    .to_owned(),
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
}
