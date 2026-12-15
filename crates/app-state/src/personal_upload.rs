//! Files sent from a personal account: they go to the sender's OneDrive, as in Teams, and the
//! message carries a sharing link (Teams Free has no Graph engine).

use std::time::Duration;

use graph::{CHAT_FILES_FOLDER, UploadedFile, chunk_range_at, numbered_name, percent_done};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::{Value, json};
use session::{Method, Session};
use teams_core::FileReference;

use crate::notice::short_error;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const CHUNK_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_NAME_ATTEMPTS: usize = 50;
const FILE_TYPE: &str = "http://schema.skype.com/File";

fn segment(text: &str) -> String {
    utf8_percent_encode(text, NON_ALPHANUMERIC).to_string()
}

fn item_path(file_name: &str) -> String {
    format!(
        "root:/{}/{}",
        segment(CHAT_FILES_FOLDER),
        segment(file_name)
    )
}

/// The account's drive refused or did not answer; names the step and the status only.
fn refused(step: &str, status: u16) -> String {
    format!("{step}: HTTP {status}")
}

async fn free_name(session: &Session, file_name: &str) -> Result<String, String> {
    for number in 0..MAX_NAME_ATTEMPTS {
        let candidate = numbered_name(file_name, number);
        let path = format!("{}?$select=id", item_path(&candidate));
        let answer = chatsvc::personal::drive_request(session, Method::Get, &path, None)
            .await
            .map_err(|error| short_error(&error))?;
        if answer.status == 404 {
            return Ok(candidate);
        }
        if !answer.is_success() {
            return Err(refused("look up", answer.status));
        }
    }
    Err("no free file name".to_owned())
}

pub async fn upload(
    session: &Session,
    file_name: &str,
    bytes: &[u8],
    progress: impl Fn(u8),
) -> Result<UploadedFile, String> {
    if bytes.is_empty() {
        return Err("the file is empty".to_owned());
    }
    progress(0);
    let stored_name = free_name(session, file_name).await?;
    let created = chatsvc::personal::drive_request(
        session,
        Method::Post,
        &format!("{}:/createUploadSession", item_path(&stored_name)),
        Some(json!({"item": {"@microsoft.graph.conflictBehavior": "fail"}})),
    )
    .await
    .map_err(|error| short_error(&error))?;
    let upload_url = created.body["uploadUrl"]
        .as_str()
        .filter(|url| url.starts_with("https://"))
        .ok_or_else(|| refused("upload session", created.status))?;
    let client = reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(CHUNK_TIMEOUT)
        .https_only(true)
        .build()
        .map_err(|error| short_error(&error))?;
    // The upload address itself grants access, so it must not end up in an error text.
    let fail = |error: reqwest::Error| short_error(&error.without_url());
    let total = bytes.len() as u64;
    let mut offset = 0;
    while offset < total {
        let (start, end) = chunk_range_at(offset, total);
        let response = client
            .put(upload_url)
            .header("Content-Range", format!("bytes {start}-{end}/{total}"))
            .body(bytes[start as usize..=end as usize].to_vec())
            .send()
            .await
            .map_err(fail)?;
        let status = response.status().as_u16();
        match status {
            200 | 201 => {
                let text = response.text().await.map_err(fail)?;
                let item: Value =
                    serde_json::from_str(&text).map_err(|error| short_error(&error))?;
                progress(100);
                return uploaded_file(&item, file_name)
                    .ok_or_else(|| "the uploaded file has no id".to_owned());
            }
            202 => {
                offset = end + 1;
                progress(percent_done(offset, total).min(99));
            }
            _ => return Err(refused("upload", status)),
        }
    }
    Err("the last part did not finish the upload".to_owned())
}

fn uploaded_file(item: &Value, shown_name: &str) -> Option<UploadedFile> {
    let text = |pointer: &str| item.pointer(pointer).and_then(Value::as_str);
    Some(UploadedFile {
        drive_id: text("/parentReference/driveId")?.to_owned(),
        item_id: text("/id")?.to_owned(),
        name: shown_name.to_owned(),
        web_url: text("/webUrl").unwrap_or_default().to_owned(),
        web_dav_url: None,
        etag: text("/eTag").unwrap_or_default().to_owned(),
        home_drive: false,
    })
}

/// Read access for whoever has the link, which only the chat gets. Personal accounts have no
/// directory to grant access in, so Teams uses such a link too.
pub async fn share(session: &Session, file: &UploadedFile) -> Result<String, String> {
    let answer = chatsvc::personal::drive_request(
        session,
        Method::Post,
        &format!("items/{}/createLink", segment(&file.item_id)),
        Some(json!({"type": "view", "scope": "anonymous"})),
    )
    .await
    .map_err(|error| short_error(&error))?;
    answer
        .body
        .pointer("/link/webUrl")
        .and_then(Value::as_str)
        .filter(|url| url.starts_with("https://"))
        .map(str::to_owned)
        .ok_or_else(|| refused("share", answer.status))
}

pub async fn discard(session: &Session, file: &UploadedFile) {
    let path = format!("items/{}", segment(&file.item_id));
    let _ = chatsvc::personal::drive_request(session, Method::Delete, &path, None).await;
}

/// What the message needs to know about the file; the link is filled in once it is shared.
pub fn reference(file: &UploadedFile) -> FileReference {
    FileReference {
        attachment_id: file.item_id.clone(),
        content_url: file.web_url.clone(),
        name: file.name.clone(),
    }
}

/// The `files` property as the Teams Free web client writes it.
pub(crate) fn files_property(files: &[FileReference]) -> Value {
    let files: Vec<Value> = files
        .iter()
        .map(|file| {
            let file_type = file
                .name
                .rsplit_once('.')
                .map(|(_, extension)| extension.to_ascii_lowercase())
                .unwrap_or_default();
            json!({
                "@type": FILE_TYPE,
                "version": 2,
                "id": file.attachment_id,
                "itemid": file.attachment_id,
                "baseUrl": file.content_url,
                "objectUrl": file.content_url,
                "type": file_type,
                "fileType": file_type,
                "title": file.name,
                "fileName": file.name,
                "state": "active",
                "fileInfo": {
                    "itemId": file.attachment_id,
                    "fileUrl": file.content_url,
                    "siteUrl": file.content_url,
                    "serverRelativeUrl": "",
                    "shareUrl": file.content_url,
                    "shareId": graph::share_id(&file.content_url),
                },
                "fileChicletState": {"serviceName": "p2p", "state": "active"},
                "providerData": "",
                "botFileProperties": {},
                "filePreview": {"previewUrl": "", "previewHeight": 0, "previewWidth": 0},
            })
        })
        .collect();
    Value::Array(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shared_file_carries_its_link_and_type() {
        let files = files_property(&[FileReference {
            attachment_id: "A!1".into(),
            content_url: "https://1drv.ms/b/c/1/x".into(),
            name: "Plan.PDF".into(),
        }]);
        assert_eq!(files[0]["fileType"], "pdf");
        assert_eq!(files[0]["fileName"], "Plan.PDF");
        assert_eq!(files[0]["fileInfo"]["shareUrl"], "https://1drv.ms/b/c/1/x");
        assert!(
            files[0]["fileInfo"]["shareId"]
                .as_str()
                .unwrap()
                .starts_with("u!")
        );
    }

    #[test]
    fn the_upload_answer_becomes_a_file_under_its_shown_name() {
        let item = json!({"id": "A!1", "eTag": "x", "webUrl": "https://onedrive.live.com/x",
            "parentReference": {"driveId": "d"}});
        let file = uploaded_file(&item, "plan.pdf").unwrap();
        assert_eq!(
            (file.item_id.as_str(), file.name.as_str()),
            ("A!1", "plan.pdf")
        );
        assert_eq!(reference(&file).attachment_id, "A!1");
        assert!(uploaded_file(&json!({}), "plan.pdf").is_none());
    }

    #[test]
    fn names_are_encoded_in_the_path() {
        assert_eq!(
            item_path("a b#1.txt"),
            "root:/Microsoft%20Teams%20Chat%20Files/a%20b%231%2Etxt"
        );
    }
}
