use crate::msal::{self, MsalClient, TokenError, TokenGrant};
use crate::msal_config::MsalConfig;

pub struct LoginResult {
    pub grant: TokenGrant,
    pub account_id: Option<String>,
    pub tenant: Option<String>,
}

/// Run the device code login flow:
/// 1. Request a device code from Microsoft
/// 2. Show the user the code and open the verification URL
/// 3. Poll until the user completes sign-in
pub async fn login(client: &MsalClient, config: &MsalConfig) -> Result<LoginResult, String> {
    let dc = client
        .device_code_request(&config.client_id, "organizations")
        .await
        .map_err(|e: TokenError| format!("device code request failed: {e}"))?;

    eprintln!();
    eprintln!("  {}", dc.message);
    eprintln!();

    open_browser(&dc.verification_uri);

    let grant = client
        .device_code_poll(
            &config.client_id,
            &dc.device_code,
            "organizations",
            dc.interval,
            dc.expires_in,
        )
        .await
        .map_err(|e: TokenError| format!("device code sign-in failed: {e}"))?;

    let account_id = msal::account_id_from_token(&grant.access_token);
    let tenant = msal::tenant_from_token(&grant.access_token);

    Ok(LoginResult {
        grant,
        account_id,
        tenant,
    })
}

fn open_browser(url: &str) {
    #[cfg(target_os = "linux")]
    let result = std::process::Command::new("xdg-open").arg(url).spawn();
    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("open").arg(url).spawn();
    #[cfg(target_os = "windows")]
    let result = std::process::Command::new("cmd")
        .args(["/C", "start", "", url])
        .spawn();
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    let result: Result<std::process::Child, std::io::Error> = Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "unsupported platform",
    ));

    if let Err(e) = result {
        eprintln!("msal: could not open browser: {e}");
    }
}
