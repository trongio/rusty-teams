//! Personal Teams Free chat mute. Teams mutes a chat by turning off its `alerts` property, as
//! for work accounts: `PUT …/users/ME/conversations/{id}/properties?name=alerts` with
//! `{"alerts":"false"}` to mute and `{"alerts":"true"}` to unmute, on the consumer chatsvc host.
//! The conversation list (`view=msnp24Equivalent`) returns the same property, so a mute set on
//! another device reads back on the next pass.

use session::{Method, Request, Session};

use super::cookie_fetch::PersonalCookieTransport;
use super::hosts::conversation_properties_url;
use super::protocol::{PersonalOperation, PersonalProtocol};
use crate::conversations::alerts_body;
use crate::error::Result;
use crate::messages::{MessageTransport, ensure_success};

/// Mutes (`muted == true`) or unmutes one consumer conversation.
pub async fn set_chat_muted(session: &Session, conversation_id: &str, muted: bool) -> Result<()> {
    PersonalProtocol::new().ensure_researched(PersonalOperation::MuteChat)?;
    let answer = PersonalCookieTransport::new(session)
        .send(set_chat_muted_request(conversation_id, muted))
        .await?;
    ensure_success(&answer)
}

pub fn set_chat_muted_request(conversation_id: &str, muted: bool) -> Request {
    Request::with_body(
        Method::Put,
        format!(
            "{}?name=alerts",
            conversation_properties_url(conversation_id)
        ),
        alerts_body(!muted),
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn muting_turns_the_alerts_property_off_on_the_consumer_host() {
        let request = set_chat_muted_request("48:notes", true);
        assert_eq!(request.method, Method::Put);
        assert_eq!(
            request.url,
            "https://teams.live.com/api/chatsvc/consumer/v1/users/ME/conversations/48%3Anotes/properties?name=alerts"
        );
        assert_eq!(request.body, Some(json!({"alerts": "false"})));
    }

    #[test]
    fn unmuting_turns_the_alerts_property_on() {
        let request = set_chat_muted_request("19:uni01_a@thread.v2", false);
        assert_eq!(request.body, Some(json!({"alerts": "true"})));
    }
}
