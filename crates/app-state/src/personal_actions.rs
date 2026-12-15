//! Account writes of a personal (Teams Free) account, which has no engine to carry them.

use std::future::Future;

use chatsvc::personal::PersonalCookieTransport;
use gpui_kit::Context;
use teams_core::{
    ForcedAvailability, PersonalFolderChange, PersonalSetting, PresenceStatus, StatusNote,
};

use crate::app_state::{AppEvent, AppState};
use crate::data;

const META_USER_ID: &str = "me_user_id";

impl AppState {
    /// The personal session when the app may write with it.
    pub fn writable_personal_session(&self) -> Option<session::Session> {
        self.personal_session
            .clone()
            .filter(|_| self.engine.is_none() && !self.mode.read_only && !self.mode.demo)
    }

    pub(crate) fn personal_folder_write(
        &self,
        session: session::Session,
        change: PersonalFolderChange,
    ) -> impl Future<Output = teams_core::Result<()>> + Send + 'static {
        let store = self.store.clone();
        async move { teams_core::change_personal_folders(&session, &store, change).await }
    }

    pub(crate) fn personal_setting_write(
        &self,
        session: session::Session,
        setting: PersonalSetting,
    ) -> impl Future<Output = teams_core::Result<()>> + Send + 'static {
        let store = self.store.clone();
        async move {
            let transport = PersonalCookieTransport::new(&session);
            teams_core::save_personal_setting(transport, &store, setting).await
        }
    }

    pub(crate) fn personal_availability_write(
        &self,
        session: session::Session,
        forced: Option<ForcedAvailability>,
    ) -> impl Future<Output = teams_core::Result<()>> + Send + 'static {
        async move {
            let service = chatsvc::personal::presence_service(&session);
            Ok(service.set_availability(forced.as_ref()).await?)
        }
    }

    pub(crate) fn personal_note_write(
        &self,
        session: session::Session,
        note: Option<StatusNote>,
    ) -> impl Future<Output = teams_core::Result<()>> + Send + 'static {
        async move {
            let service = chatsvc::personal::presence_service(&session);
            Ok(service.set_note(note.as_ref()).await?)
        }
    }

    /// The own status, also when it was set on another device.
    pub(crate) fn refresh_personal_status(
        &self,
        session: session::Session,
        cx: &mut Context<Self>,
    ) {
        let Some(user_id) = self.store.meta(META_USER_ID).ok().flatten() else {
            return;
        };
        let mri = chatsvc::personal::mri_for_user_id(&user_id);
        let read = app_base::runtime::spawn(async move {
            chatsvc::personal::presence_service(&session)
                .status_of(&mri)
                .await
        });
        cx.spawn(async move |this, cx| {
            let status: PresenceStatus = match read.await {
                Ok(Ok(status)) => status,
                Ok(Err(error)) => {
                    crate::diagnostics::record(format!("personal status: {error}"));
                    return;
                }
                Err(_) => return,
            };
            this.update(cx, |state, cx| {
                let kind = data::presence_kind_of(teams_core::Availability::from_service(
                    &status.availability,
                ));
                state.directory.set_presence(&user_id, kind);
                state.apply_own_status(status, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Reads who read how far in an opened personal chat.
    pub fn refresh_personal_receipts(&self, conversation_id: &str, cx: &mut Context<Self>) {
        let Some(session) = self.personal_session.clone() else {
            return;
        };
        let (store, conversation) = (self.store.clone(), conversation_id.to_owned());
        let target = conversation.clone();
        let read = app_base::runtime::spawn(async move {
            let transport = PersonalCookieTransport::new(&session);
            teams_core::refresh_personal_receipts(transport, &store, &target).await
        });
        cx.spawn(async move |this, cx| {
            if matches!(read.await, Ok(Ok(true))) {
                this.update(cx, |_, cx| cx.emit(AppEvent::Messages(conversation)))
                    .ok();
            }
        })
        .detach();
    }
}
