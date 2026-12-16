//! A running call after the callback socket reconnected. Teams still calls the addresses it was
//! given at the start, so nothing arrives any more: no mute change, no renegotiation, no end.
//! Teams web gives the call leg and the conversation new addresses then (`updateLinksToTrouter` in
//! its calling package) and takes the roster from the answer when it has one. Not every answer has:
//! what changed while the socket was away then shows with that person's next change.

use super::setup::DriveState;
use super::*;

const ATTEMPT_WAITS: [Duration; 4] = [
    Duration::ZERO,
    Duration::from_secs(2),
    Duration::from_secs(6),
    Duration::from_secs(20),
];

/// Stops with the call, so no address is handed out for one that has ended.
pub(super) struct LinkMove(JoinHandle<()>);

impl Drop for LinkMove {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(super) fn start(s: &mut DriveState, inner: &Inner, timeline: &Timeline) {
    s.links = inner.moved_links(s.links.call_id());
    timeline.record("callback links", "socket is back, giving Teams the address");
    let (remote, links) = (s.remote.clone(), s.links.clone());
    let (call_leg, rosters) = (s.keep_alive_link.clone(), s.moved_roster_tx.clone());
    s.link_move = Some(LinkMove(tokio::spawn(async move {
        let leg = async {
            let Some(url) = call_leg else { return };
            for wait in ATTEMPT_WAITS {
                tokio::time::sleep(wait).await;
                if remote.signaling.move_call_links(&url, &links).await.is_ok() {
                    return;
                }
            }
        };
        let conversation = async {
            if remote.conversation.link("notificationLinks").is_err() {
                return;
            }
            for wait in ATTEMPT_WAITS {
                tokio::time::sleep(wait).await;
                let moved = remote.signaling.move_conversation_links(
                    &remote.conversation,
                    &remote.participant,
                    &links,
                );
                let Ok(roster) = moved.await else { continue };
                if let Some(roster) = roster {
                    let _ = rosters.send(roster);
                }
                return;
            }
        };
        tokio::join!(leg, conversation);
    })));
}

/// Takes a full list of the people present. One without ourselves is no full list, so it removes
/// nobody.
pub(super) fn apply(roster: &mut Roster, own_mri: &str, answer: &Value) -> bool {
    match answer["participants"].get(own_mri) {
        Some(_) => roster.apply_snapshot(answer),
        None => roster.apply(answer),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn person(version: u64, muted: bool) -> Value {
        json!({
            "version": version, "state": "active", "details": {"displayName": "x"},
            "endpoints": {"ep": {
                "call": {"mediaStreams": []}, "endpointState": {"state": {"isMuted": muted}},
            }},
        })
    }

    #[test]
    fn the_answer_replaces_the_roster_unless_it_is_not_a_full_one() {
        let mut roster = Roster::default();
        roster.apply_snapshot(&json!({"sequenceNumber": 3, "participants": {
            "8:me": person(1, true), "8:ada": person(2, true), "8:bo": person(3, false),
        }}));
        let muted = |roster: &Roster, mri: &str| {
            let member = roster.members().iter().find(|member| member.mri == mri);
            member.map(|member| member.muted)
        };
        let partial = json!({"sequenceNumber": 5, "participants": {"8:ada": person(5, true)}});
        apply(&mut roster, "8:me", &partial);
        assert_eq!(muted(&roster, "8:bo"), Some(false));
        // Ada unmuted and Bo left while the socket was away.
        let full = json!({"sequenceNumber": 9, "participants": {
            "8:me": person(1, true), "8:ada": person(8, false),
        }});
        assert!(apply(&mut roster, "8:me", &full));
        assert_eq!(muted(&roster, "8:bo"), None);
        assert_eq!(muted(&roster, "8:ada"), Some(false));
    }
}
