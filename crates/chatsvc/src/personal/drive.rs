//! The account's own OneDrive, through the page's Graph token (ADR 0031).

use serde_json::{Value, json};
use session::{ApiResponse, App, Method, Session};

use super::cookie_fetch::PERSONAL_COOKIE_FETCH;
use crate::error::{Error, Result};
use crate::pins::transport::skype_fetch_answer;

const DRIVE: &str = "https://graph.microsoft.com/v1.0/me/drive/";

/// One JSON request below `/me/drive/`. The token stays in the page.
pub async fn drive_request(
    session: &Session,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> Result<ApiResponse> {
    let args = json!({
        "url": format!("{DRIVE}{path}"),
        "method": method.as_str(),
        "headers": {},
        "body": body,
        "authMode": "graph",
    });
    session
        .run_page_script(App::Personal, PERSONAL_COOKIE_FETCH, &args)
        .await
        .map(skype_fetch_answer)
        .map_err(|error| Error::UnexpectedAnswer(error.to_string()))
}
