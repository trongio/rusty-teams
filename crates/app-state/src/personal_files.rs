//! Downloads of files shared from a personal OneDrive (Teams Free has no Graph engine).

use std::time::Duration;

use teams_core::FileCard;

use crate::notice::short_error;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// Longest silence of the server; a large file may take as long as it needs.
const READ_TIMEOUT: Duration = Duration::from_secs(60);

/// Streams the file behind `card` into `write`. The page only looks the file up; the bytes come
/// from the short-lived download link, which needs no token.
pub async fn download_personal_file(
    session: &session::Session,
    card: &FileCard,
    write: impl FnMut(&[u8]) -> std::io::Result<()>,
    progress: impl Fn(u8),
) -> Result<(), String> {
    progress(0);
    let item = chatsvc::personal::shared_file_item(
        session,
        card.share_url.as_deref().unwrap_or(&card.open_url),
    )
    .await
    .map_err(|error| short_error(&error))?;
    stream_item(item, write, progress).await
}

/// The whole picture at `item_url`, for the image viewer.
pub async fn load_personal_picture(
    session: &session::Session,
    item_url: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let item = chatsvc::personal::item_at(session, item_url)
        .await
        .map_err(|error| short_error(&error))?;
    let mut bytes = Vec::new();
    let write = |chunk: &[u8]| {
        if bytes.len() + chunk.len() > max_bytes {
            return Err(std::io::ErrorKind::FileTooLarge.into());
        }
        bytes.extend_from_slice(chunk);
        Ok(())
    };
    stream_item(item, write, |_| {}).await?;
    Ok(bytes)
}

async fn stream_item(
    item: serde_json::Value,
    mut write: impl FnMut(&[u8]) -> std::io::Result<()>,
    progress: impl Fn(u8),
) -> Result<(), String> {
    let file = graph::shared_file(item).map_err(|error| short_error(&error))?;
    if !file.download_url.starts_with("https://") {
        return Err("the file has no secure download link".to_owned());
    }
    let client = reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        .https_only(true)
        .build()
        .map_err(|error| short_error(&error))?;
    // The link itself grants access, so it must not end up in an error text.
    let fail = |error: reqwest::Error| short_error(&error.without_url());
    let mut response = client
        .get(&file.download_url)
        .send()
        .await
        .map_err(fail)?
        .error_for_status()
        .map_err(fail)?;
    let mut received = 0u64;
    while let Some(chunk) = response.chunk().await.map_err(fail)? {
        write(&chunk).map_err(|error| short_error(&error))?;
        received += chunk.len() as u64;
        progress(graph::percent_done(received, file.size).min(99));
    }
    if received != file.size {
        return Err(format!("expected {} bytes, got {received}", file.size));
    }
    progress(100);
    Ok(())
}
