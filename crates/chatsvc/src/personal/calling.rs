//! Personal calling: the consumer client uses the same call controller and relay hosts as work
//! accounts, with `X-Skypetoken` instead of an IC3 bearer (ADR 0031). The token stays in the page.

use serde_json::{Value, json};
use session::trusted_url::{HostRule, trusted_https_url};
use session::{ApiResponse, App, Request, Session};

use super::cookie_fetch::PERSONAL_COOKIE_FETCH;
use crate::error::{Error, Result};
use crate::pins::transport::{skype_fetch_answer, skype_fetch_args};

const CALL_HOSTS: &[HostRule] = &[
    HostRule::Domain("teams.microsoft.com"),
    HostRule::Exact("api.flightproxy.skype.com"),
];

fn is_call_url(url: &str) -> bool {
    session::trusted_url::may_carry_credentials(url) && trusted_https_url(url, CALL_HOSTS).is_some()
}

/// One request to the call controller, its broker or the relay's token service.
pub async fn send_call_request(session: &Session, request: &Request) -> Result<ApiResponse> {
    if !is_call_url(&request.url) {
        return Err(Error::UnexpectedAnswer(
            "refusing a personal call request to another host".into(),
        ));
    }
    let answer = session
        .run_page_script(
            App::Personal,
            PERSONAL_COOKIE_FETCH,
            &skype_fetch_args(request),
        )
        .await
        .map_err(|error| Error::UnexpectedAnswer(error.to_string()))?;
    Ok(skype_fetch_answer(answer))
}

/// The account's own MRI, e.g. `8:live:name`, as its SkypeToken names it.
pub async fn own_mri(session: &Session) -> Result<String> {
    let answer = session
        .run_page_script(
            App::Personal,
            PERSONAL_COOKIE_FETCH,
            &json!({"authMode": "identity"}),
        )
        .await
        .map_err(|error| Error::UnexpectedAnswer(error.to_string()))?;
    mri_from_answer(&answer)
        .ok_or_else(|| Error::UnexpectedAnswer("no account id on the personal page".into()))
}

fn mri_from_answer(answer: &Value) -> Option<String> {
    let id = answer.pointer("/body/skypeId")?.as_str()?.trim();
    (!id.is_empty()).then(|| format!("8:{}", id.trim_start_matches("8:")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_goes_to_the_call_hosts_only() {
        assert!(is_call_url(
            "https://api.flightproxy.teams.microsoft.com/api/v2/epconv"
        ));
        assert!(is_call_url("https://teams.microsoft.com/trap/tokens"));
        assert!(is_call_url("https://api.flightproxy.skype.com/api/v2/cp/x"));
        for url in [
            "http://teams.microsoft.com/trap/tokens",
            "https://teams.microsoft.com.example/trap/tokens",
            "https://api.conv.skype.com/conv/1",
        ] {
            assert!(!is_call_url(url), "{url}");
        }
    }

    #[test]
    fn the_own_mri_gets_its_prefix_once() {
        let answer = |id: &str| json!({"status": 200, "body": {"skypeId": id}});
        assert_eq!(
            mri_from_answer(&answer("live:example")).as_deref(),
            Some("8:live:example")
        );
        assert_eq!(
            mri_from_answer(&answer("8:live:example")).as_deref(),
            Some("8:live:example")
        );
        assert_eq!(mri_from_answer(&answer("")), None);
        assert_eq!(mri_from_answer(&json!({"status": 0, "body": "x"})), None);
    }
}
