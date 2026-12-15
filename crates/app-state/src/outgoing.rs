use std::sync::Arc;

use chrono::{DateTime, Utc};
use gpui_kit::Image;
use serde::{Deserialize, Serialize};
use teams_core::{
    AnnouncementBanner, Draft, FileKind, FileReference, HostedImage, LinkPreview, MentionInput,
    MessageExtras, OBJECT_MARK, UploadedFile,
};

use store::MessageImportance;

use crate::remote_image::RemoteImage;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineImage {
    pub name: String,
    pub image: Arc<Image>,
    pub dimensions: Option<(u32, u32)>,
}

/// One object in the text: uploaded bytes or a GIF or sticker the message links to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutgoingImage {
    Inline(InlineImage),
    Remote(RemoteImage),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutgoingFile {
    pub name: String,
    pub size: u64,
    pub kind: FileKind,
    /// Without an address while the upload still runs.
    pub reference: FileReference,
    pub uploaded: Option<UploadedFile>,
    #[serde(skip)]
    pub pending: Option<PendingUpload>,
}

/// How an upload ended: the file the message names, or a failure.
pub type UploadEnd = Result<(FileReference, Option<UploadedFile>), ()>;

/// An upload that a message was sent ahead of. The bytes stay for another try.
#[derive(Clone)]
pub struct PendingUpload {
    pub bytes: Arc<Vec<u8>>,
    pub end: tokio::sync::watch::Receiver<Option<UploadEnd>>,
}

impl PendingUpload {
    /// The upload ended without a file, or its task is gone.
    pub fn has_failed(&self) -> bool {
        match &*self.end.borrow() {
            Some(end) => end.is_err(),
            None => self.end.has_changed().is_err(),
        }
    }
}

impl std::fmt::Debug for PendingUpload {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("PendingUpload")
    }
}

impl PartialEq for PendingUpload {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.bytes, &other.bytes)
    }
}

impl Eq for PendingUpload {}

impl OutgoingFile {
    pub fn is_uploaded(&self) -> bool {
        !self.reference.content_url.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplyPreview {
    pub message_id: String,
    pub author: String,
    pub excerpt: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditPreview {
    pub message_id: String,
    pub excerpt: String,
    pub scheduled: Option<DateTime<Utc>>,
    /// The edit shows the subject field of a channel post and saves its value.
    pub post: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    pub draft: Draft,
    pub subject: Option<String>,
    pub mentions: Vec<MentionInput>,
    pub reply: Option<ReplyPreview>,
    pub edit: Option<EditPreview>,
    pub images: Vec<OutgoingImage>,
    pub files: Vec<OutgoingFile>,
    pub link_preview: Option<LinkPreview>,
    pub importance: MessageImportance,
    pub banner: Option<AnnouncementBanner>,
}

/// Teams shows a code block's language and Copy button only when a marker paragraph links to it.
/// The server adds the `x_` that Teams' own messages show on the marker's id.
fn link_code_blocks(html: &str) -> String {
    let mut linked = String::with_capacity(html.len());
    for (index, part) in html.split("<pre ").enumerate() {
        if index > 0 {
            // Derived from the body, so every html() of one message gives the same text.
            let id = code_block_id(html, index);
            linked.push_str(&format!(
                "<p itemtype=\"{}\" id=\"codeBlockEditor-{id}\">&nbsp;</p><pre itemid=\"codeBlockEditor-{id}\" ",
                teams_core::CODE_BLOCK_ITEMTYPE
            ));
        }
        linked.push_str(part);
    }
    linked
}

fn code_block_id(html: &str, index: usize) -> uuid::Uuid {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::hash::DefaultHasher::new();
    (html, index).hash(&mut hasher);
    let high = hasher.finish();
    high.hash(&mut hasher);
    uuid::Uuid::from_u64_pair(high, hasher.finish())
}

impl Outgoing {
    /// Without list and quote markers, for previews.
    pub fn text(&self) -> String {
        self.draft.plain_text()
    }

    /// The body before mentions become `<at>` tags.
    pub fn html(&self) -> String {
        let mut html = String::new();
        let mut objects = self.images.iter();
        let mut uploaded = 0;
        for character in self.draft.to_html().chars() {
            if character != OBJECT_MARK {
                html.push(character);
                continue;
            }
            match objects.next() {
                Some(OutgoingImage::Inline(_)) => {
                    uploaded += 1;
                    html.push_str(&format!(
                        "<img src=\"../hostedContents/{uploaded}/$value\">"
                    ));
                }
                Some(OutgoingImage::Remote(remote)) => html.push_str(&remote.html()),
                None => {}
            }
        }
        link_code_blocks(&teams_core::emoticon_tags(
            &html,
            crate::emoticons::send_tag,
        ))
    }

    pub fn waits_for_uploads(&self) -> bool {
        self.files.iter().any(|file| !file.is_uploaded())
    }

    /// Fills in the files that were still uploading when the message was sent. An upload that
    /// failed, or that ended with the app, fails the message: it never goes out without its file.
    pub async fn finish_uploads(&mut self) -> teams_core::Result<()> {
        for file in self.files.iter_mut().filter(|file| !file.is_uploaded()) {
            let end = match &mut file.pending {
                Some(pending) => match pending.end.wait_for(Option::is_some).await {
                    Ok(end) => end.clone(),
                    Err(_) => None,
                },
                None => None,
            };
            let Some(Ok((reference, uploaded))) = end else {
                return Err(teams_core::Error::Unsupported("the file was not uploaded"));
            };
            file.reference = reference;
            file.uploaded = uploaded;
            file.pending = None;
        }
        Ok(())
    }

    pub fn has_attachments(&self) -> bool {
        !self.images.is_empty() || !self.files.is_empty()
    }

    pub fn extras(&self) -> MessageExtras {
        MessageExtras {
            importance: self.importance.stored(),
            kept: Vec::new(),
            images: self
                .images
                .iter()
                .filter_map(|outgoing| match outgoing {
                    OutgoingImage::Inline(inline) => Some(HostedImage {
                        content_type: inline.image.format.mime_type().to_owned(),
                        bytes: Arc::new(inline.image.bytes.clone()),
                    }),
                    OutgoingImage::Remote(_) => None,
                })
                .collect(),
            files: self
                .files
                .iter()
                .map(|file| file.reference.clone())
                .collect(),
            links_json: self.link_preview.as_ref().map(LinkPreview::links_json),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn waiting_file(end: tokio::sync::watch::Receiver<Option<UploadEnd>>) -> Outgoing {
        Outgoing {
            draft: Draft::plain("see this"),
            subject: None,
            mentions: Vec::new(),
            reply: None,
            edit: None,
            images: Vec::new(),
            files: vec![OutgoingFile {
                name: "plan.pdf".into(),
                size: 4,
                kind: FileKind::Pdf,
                reference: FileReference {
                    attachment_id: String::new(),
                    content_url: String::new(),
                    name: "plan.pdf".into(),
                },
                uploaded: None,
                pending: Some(PendingUpload {
                    bytes: Arc::new(b"%PDF".to_vec()),
                    end,
                }),
            }],
            link_preview: None,
            importance: Default::default(),
            banner: None,
        }
    }

    #[tokio::test]
    async fn a_message_waits_for_its_upload_and_then_names_the_file() {
        let (sender, end) = tokio::sync::watch::channel(None);
        let mut outgoing = waiting_file(end);
        assert!(outgoing.waits_for_uploads());
        let waiting = tokio::spawn(async move {
            outgoing.finish_uploads().await.unwrap();
            outgoing
        });
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished());
        let reference = FileReference {
            attachment_id: "A".into(),
            content_url: "https://files.example/plan.pdf".into(),
            name: "plan.pdf".into(),
        };
        sender.send_replace(Some(Ok((reference.clone(), None))));
        let outgoing = waiting.await.unwrap();
        assert!(!outgoing.waits_for_uploads());
        assert_eq!(outgoing.extras().files, [reference]);
    }

    #[tokio::test]
    async fn a_failed_or_lost_upload_fails_the_message() {
        let (sender, end) = tokio::sync::watch::channel(None);
        let mut failed = waiting_file(end);
        sender.send_replace(Some(Err(())));
        assert!(failed.files[0].pending.as_ref().unwrap().has_failed());
        assert!(failed.finish_uploads().await.is_err());
        let (sender, end) = tokio::sync::watch::channel(None);
        let mut lost = waiting_file(end);
        drop(sender);
        assert!(lost.files[0].pending.as_ref().unwrap().has_failed());
        assert!(lost.finish_uploads().await.is_err());
        // What the store keeps of it has no upload to wait for.
        lost.files[0].pending = None;
        assert!(lost.finish_uploads().await.is_err());
    }

    #[test]
    fn each_code_block_gets_its_own_teams_marker() {
        let html = "<p>a</p><pre class=\"language-rs\"><code>x</code></pre><pre class=\"language-py\"><code>&lt;pre y</code></pre>";
        let linked = link_code_blocks(html);
        let ids: Vec<&str> = linked
            .split("itemid=\"codeBlockEditor-")
            .skip(1)
            .map(|rest| &rest[..36])
            .collect();
        assert_eq!(ids.len(), 2);
        assert_ne!(ids[0], ids[1]);
        for id in &ids {
            assert!(linked.contains(&format!(
                "<p itemtype=\"{}\" id=\"codeBlockEditor-{id}\">&nbsp;</p><pre itemid=\"codeBlockEditor-{id}\" class=",
                teams_core::CODE_BLOCK_ITEMTYPE
            )));
        }
        assert!(linked.contains("&lt;pre y"));
        assert_eq!(link_code_blocks(html), linked);
        assert_eq!(link_code_blocks("<p>no code</p>"), "<p>no code</p>");
    }
}
