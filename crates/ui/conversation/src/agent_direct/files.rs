use super::{Delivery, Link};
use gpui_kit::*;
use mcp::{AgentHub, Proposal};
use teams_core::{FileKind, UploadedFile};

use crate::agent_api;
use crate::app_state::AppState;
use crate::i18n::tr;
use crate::notice::short_error;
use crate::outgoing::OutgoingFile;
use crate::runtime;

pub(super) fn send(
    state: &Entity<AppState>,
    link: Link,
    proposal: Proposal,
    mut delivery: Delivery,
    cx: &mut App,
) {
    let owned = match &link {
        Link::Work(engine) => agent_api::owns_store(engine.store(), cx),
        Link::Personal(_) => agent_api::owns_store(&state.read(cx).store, cx),
    };
    if !owned {
        agent_api::hold_for_review(&proposal.conversation_id, cx);
        return;
    }
    let Some(hub) = agent_api::begin_upload(&proposal, cx) else {
        return;
    };
    let receiver = runtime::spawn({
        let proposal = proposal.clone();
        let link = link.clone();
        async move {
            let mut uploaded = Vec::new();
            let result = prepare(&link, &hub, &proposal, &mut delivery, &mut uploaded).await;
            if result.is_err() {
                for item in uploaded {
                    discard(&link, &item).await;
                }
            }
            result.map(|shared| (delivery, shared))
        }
    });
    let state = state.downgrade();
    cx.spawn(async move |cx| {
        let result = receiver
            .await
            .unwrap_or_else(|error| Err(short_error(&error)));
        cx.update(|cx| match result {
            Ok((delivery, shared)) => {
                if let Some(state) = state.upgrade() {
                    if !shared {
                        state.update(cx, |state, cx| {
                            state.raise_notice(tr("attachments.not_shared"), None, cx)
                        });
                    }
                    super::deliver_queued(&state, link, delivery, cx);
                }
            }
            Err(reason) => agent_api::upload_failed(&proposal, reason, cx),
        });
    })
    .detach();
}

async fn discard(link: &Link, file: &UploadedFile) {
    match link {
        Link::Work(engine) => {
            let _ = engine.discard_attachment(file).await;
        }
        Link::Personal(session) => state::personal_upload::discard(session, file).await,
    }
}

async fn upload(
    link: &Link,
    conversation_id: &str,
    file: &mcp::ProposalFile,
) -> Result<UploadedFile, String> {
    match link {
        Link::Work(engine) => engine
            .upload_attachment_file(conversation_id, &file.name, &file.bytes, |_| {})
            .await
            .map_err(|error| short_error(&error)),
        Link::Personal(session) => {
            state::personal_upload::upload(session, &file.name, &file.bytes, |_| {}).await
        }
    }
}

/// Uploads the files and queues the message. False when some could not be shared.
async fn prepare(
    link: &Link,
    hub: &AgentHub,
    proposal: &Proposal,
    delivery: &mut Delivery,
    uploaded: &mut Vec<UploadedFile>,
) -> Result<bool, String> {
    let mut shared = true;
    let conversation_id = &proposal.conversation_id;
    let check_pending = || {
        if !hub.may_upload(proposal, delivery.target) {
            return Err(tr("proposal.needs_review"));
        }
        Ok(())
    };
    for file in &proposal.files {
        check_pending()?;
        let item = upload(link, conversation_id, file).await?;
        uploaded.push(item.clone());
        check_pending()?;
        let (address, reference) = match link {
            Link::Work(engine) => {
                let address = match engine.share_attachment(conversation_id, &item).await {
                    Ok(address) => address,
                    // The composer sends such a file with a notice. Without a review nobody would
                    // see it.
                    Err(teams_core::Error::Graph(graph::Error::SharingDenied(_)))
                        if !proposal.direct =>
                    {
                        shared = false;
                        None
                    }
                    Err(error) => return Err(short_error(&error)),
                };
                (address, item.reference())
            }
            Link::Personal(session) => (
                Some(state::personal_upload::share(session, &item).await?),
                Some(state::personal_upload::reference(&item)),
            ),
        };
        let mut reference = reference.ok_or_else(|| tr("proposal.not_connected"))?;
        if let Some(address) = address.filter(|address| !address.is_empty()) {
            reference.content_url = address;
        }
        delivery.outgoing.files.push(OutgoingFile {
            name: item.name.clone(),
            size: file.bytes.len() as u64,
            kind: FileKind::from_name(&item.name),
            reference,
            uploaded: Some(item),
            pending: None,
        });
    }
    let record = delivery
        .record()
        .ok_or_else(|| tr("proposal.not_connected"))?;
    if !hub
        .queue_uploaded(proposal, &record)
        .map_err(|error| short_error(&error))?
    {
        return Err(tr("proposal.needs_review"));
    }
    Ok(shared)
}
