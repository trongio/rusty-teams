//! Account settings of a personal (Teams Free) account, which has no [`crate::SyncEngine`].

use chatsvc::messages::MessageTransport;
use chatsvc::settings::{parse_chat_sections, parse_default_reactions, parse_skin_tone};
use chatsvc::{ChatSection, UserSettings};
use store::Store;

use crate::default_reactions::{default_reactions, store_account_default_reactions};
use crate::error::Result;
use crate::folders::{store_section_settings, stored_section_settings};
use crate::skin_tone::{skin_tone, store_account_skin_tone};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PersonalSetting {
    SkinTone(u8),
    DefaultReactions(Vec<String>),
    Section(ChatSection, bool),
}

/// Reads the account's settings into the store; true when something shown changed.
pub async fn refresh_personal_settings<T: MessageTransport>(
    transport: T,
    store: &Store,
) -> Result<bool> {
    let properties = UserSettings::for_personal(transport).properties().await?;
    let before = (
        skin_tone(store),
        default_reactions(store),
        stored_section_settings(store)?,
    );
    if let Some(tone) = parse_skin_tone(&properties) {
        store_account_skin_tone(store, tone)?;
    }
    store_account_default_reactions(store, parse_default_reactions(&properties).as_deref())?;
    store_section_settings(store, &parse_chat_sections(&properties))?;
    let after = (
        skin_tone(store),
        default_reactions(store),
        stored_section_settings(store)?,
    );
    Ok(before != after)
}

pub async fn save_personal_setting<T: MessageTransport>(
    transport: T,
    store: &Store,
    setting: PersonalSetting,
) -> Result<()> {
    let settings = UserSettings::for_personal(transport);
    match setting {
        PersonalSetting::SkinTone(tone) => {
            settings.set_skin_tone(tone).await?;
            store_account_skin_tone(store, tone)
        }
        PersonalSetting::DefaultReactions(ids) => {
            settings.set_default_reactions(&ids).await?;
            store_account_default_reactions(store, Some(&ids))
        }
        PersonalSetting::Section(section, enabled) => {
            settings.set_chat_section(section, enabled).await?;
            let mut stored = stored_section_settings(store)?;
            stored.set(section, enabled);
            store_section_settings(store, &stored)
        }
    }
}
