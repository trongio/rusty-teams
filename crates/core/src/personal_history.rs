//! Older messages of a personal (Teams Free) chat, which has no [`crate::SyncEngine`].

use chatsvc::ChatListing;
use chatsvc::messages::MessageTransport;
use chrono::DateTime;
use store::{MessageRecord, Store, SyncState};

use crate::error::Result;
use crate::mapping::message_record;
use crate::native::graph_message;

const PAGE_SIZE: usize = 50;
/// Pages that only repeat cached messages or hold hidden events are walked up to this many at once.
const MAX_PAGES: usize = 5;

/// Loads the next older page with something new into the store and returns what was new. Empty at
/// the start of the chat, or when the pages read held nothing to show.
pub async fn load_older_personal<T: MessageTransport>(
    transport: T,
    store: &Store,
    conversation_id: &str,
) -> Result<Vec<MessageRecord>> {
    let listing = ChatListing::for_personal(transport);
    for _ in 0..MAX_PAGES {
        let state = store.sync_state(conversation_id)?.unwrap_or_default();
        if !state.has_more {
            return Ok(Vec::new());
        }
        let page = match &state.older_cursor {
            Some(link) => listing.messages_at(conversation_id, link).await?,
            None => listing.messages(conversation_id, PAGE_SIZE).await?,
        };
        let records: Vec<MessageRecord> = page
            .messages
            .iter()
            .filter_map(|native| {
                message_record(conversation_id, &graph_message(conversation_id, native)?)
            })
            .collect();
        let ids: Vec<String> = records
            .iter()
            .map(|record| record.message_id.clone())
            .collect();
        let known = store.messages_by_id(conversation_id, &ids)?;
        store.upsert_messages(&records)?;
        let covered = page
            .covered_from_ms
            .and_then(DateTime::from_timestamp_millis);
        let newest = records.iter().map(|record| record.created_at).max();
        let has_more = page.older_link.is_some();
        store.set_sync_state(
            conversation_id,
            &SyncState {
                newest_seen: state.newest_seen.max(newest),
                // At the start of the chat nothing is left out any more.
                oldest_loaded: [state.oldest_loaded, covered]
                    .into_iter()
                    .flatten()
                    .min()
                    .filter(|_| has_more),
                has_more,
                older_cursor: page.older_link,
                delta_link: None,
            },
        )?;
        let fresh: Vec<MessageRecord> = records
            .into_iter()
            .filter(|record| !known.contains_key(&record.message_id))
            .collect();
        if !fresh.is_empty() {
            return Ok(fresh);
        }
    }
    Ok(Vec::new())
}

/// Call before storing the `newest` messages of a chat. When they no longer touch the cached ones,
/// messages are missing in between: the next older load then starts from the newest page again.
pub fn note_personal_gap(
    store: &Store,
    conversation_id: &str,
    newest: &[MessageRecord],
) -> Result<()> {
    let Some(state) = store.sync_state(conversation_id)? else {
        return Ok(());
    };
    let ids: Vec<String> = newest
        .iter()
        .map(|record| record.message_id.clone())
        .collect();
    let Some(oldest) = newest.iter().map(|record| record.created_at).min() else {
        return Ok(());
    };
    if !store.messages_by_id(conversation_id, &ids)?.is_empty() {
        return Ok(());
    }
    store.set_sync_state(
        conversation_id,
        &SyncState {
            newest_seen: state.newest_seen,
            oldest_loaded: Some(oldest),
            has_more: true,
            older_cursor: None,
            delta_link: None,
        },
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use serde_json::{Value, json};
    use session::{ApiResponse, Request};

    use super::*;

    const CHAT: &str = "19:chat@thread.v2";

    /// Two pages: the newest with messages 3 and 2, the older one with message 1.
    struct Pages(Mutex<Vec<String>>);

    fn native(id: i64) -> Value {
        json!({
            "id": id.to_string(), "version": id.to_string(), "messagetype": "RichText/Html",
            "contenttype": "text", "content": format!("<p>{id}</p>"),
            "from": "https://x/v1/users/ME/contacts/8:live:ada", "imdisplayname": "Ada",
            "originalarrivaltime": "2026-12-01T10:00:00.000Z", "properties": {},
        })
    }

    impl MessageTransport for &Pages {
        async fn send(&self, request: Request) -> chatsvc::Result<ApiResponse> {
            assert!(request.url.starts_with(
                "https://teams.live.com/api/chatsvc/consumer/v1/users/ME/conversations/"
            ));
            self.0.lock().unwrap().push(request.url.clone());
            let body = if request.url.contains("syncState=older") {
                json!({"messages": [native(1)], "_metadata": {}})
            } else {
                json!({
                    "messages": [native(3), native(2)],
                    "_metadata": {"backwardLink": "https://msgapi.teams.live.com/v1/users/ME/conversations/19:chat@thread.v2/messages?syncState=older&view=msnp24Equivalent"},
                })
            };
            Ok(ApiResponse {
                status: 200,
                body,
                retry_after: None,
            })
        }
    }

    fn ids(records: &[MessageRecord]) -> Vec<&str> {
        records
            .iter()
            .map(|record| record.message_id.as_str())
            .collect()
    }

    #[tokio::test]
    async fn older_pages_load_until_the_start_of_the_chat() {
        let (pages, store) = (Pages(Mutex::default()), Store::open_in_memory().unwrap());
        let first = load_older_personal(&pages, &store, CHAT).await.unwrap();
        assert_eq!(ids(&first), ["3", "2"]);
        assert!(store.sync_state(CHAT).unwrap().unwrap().has_more);
        let second = load_older_personal(&pages, &store, CHAT).await.unwrap();
        assert_eq!(ids(&second), ["1"]);
        assert!(!store.sync_state(CHAT).unwrap().unwrap().has_more);
        assert!(
            load_older_personal(&pages, &store, CHAT)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(pages.0.lock().unwrap().len(), 2, "the end is remembered");
    }

    #[tokio::test]
    async fn a_page_of_cached_messages_goes_on_to_the_next() {
        let (pages, store) = (Pages(Mutex::default()), Store::open_in_memory().unwrap());
        load_older_personal(&pages, &store, CHAT).await.unwrap();
        store.set_sync_state(CHAT, &SyncState::default()).unwrap();
        let next = load_older_personal(&pages, &store, CHAT).await.unwrap();
        assert_eq!(ids(&next), ["1"]);
    }

    #[tokio::test]
    async fn messages_missed_in_between_reopen_the_history() {
        let (pages, store) = (Pages(Mutex::default()), Store::open_in_memory().unwrap());
        load_older_personal(&pages, &store, CHAT).await.unwrap();
        let touching = store.messages(CHAT, None, 10).unwrap();
        load_older_personal(&pages, &store, CHAT).await.unwrap();
        note_personal_gap(&store, CHAT, &touching).unwrap();
        assert!(!store.sync_state(CHAT).unwrap().unwrap().has_more);
        let later = message_record(CHAT, &graph_message(CHAT, &native(9)).unwrap()).unwrap();
        note_personal_gap(&store, CHAT, &[later]).unwrap();
        let state = store.sync_state(CHAT).unwrap().unwrap();
        assert!(state.has_more && state.older_cursor.is_none());
    }
}
