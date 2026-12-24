use std::sync::Arc;

use crate::error::Result;
use crate::msal::{MsalClient, RefreshCredential};
use crate::personal_client::PersonalClient;
use crate::transport::{BoxFuture, Diagnosis, OpenedTab, Transport};

/// A Transport that needs no browser: tokens come from the native MSAL client.
/// The page-based operations (`open`, `wake`) are no-ops; token acquisition happens
/// in `NativeHttp` through the `MsalClient` instead.
pub struct NativeMsalTransport {
    client: Arc<MsalClient>,
    credential: Arc<tokio::sync::RwLock<Option<RefreshCredential>>>,
    personal: Option<Arc<PersonalClient>>,
}

impl NativeMsalTransport {
    pub fn new(client: Arc<MsalClient>) -> Self {
        NativeMsalTransport {
            client,
            credential: Arc::new(tokio::sync::RwLock::new(None)),
            personal: None,
        }
    }

    pub fn for_personal(client: Arc<MsalClient>, personal: Arc<PersonalClient>) -> Self {
        NativeMsalTransport {
            personal: Some(personal),
            ..NativeMsalTransport::new(client)
        }
    }

    pub fn with_credential(client: Arc<MsalClient>, credential: RefreshCredential) -> Self {
        NativeMsalTransport {
            client,
            credential: Arc::new(tokio::sync::RwLock::new(Some(credential))),
            personal: None,
        }
    }

    pub async fn set_credential(&self, credential: RefreshCredential) {
        *self.credential.write().await = Some(credential);
    }

    pub fn msal_client(&self) -> &Arc<MsalClient> {
        &self.client
    }

    pub async fn credential(&self) -> Option<RefreshCredential> {
        self.credential.read().await.clone()
    }
}

impl Transport for NativeMsalTransport {
    fn check(&self) -> BoxFuture<'_, Result<()>> {
        Box::pin(async {
            // With native MSAL there is no browser to check. The transport is always "ready";
            // token acquisition errors surface at request time, not at startup.
            Ok(())
        })
    }

    fn open(
        &self,
        _app: crate::app::App,
        _with_events: bool,
    ) -> BoxFuture<'_, Result<Option<OpenedTab>>> {
        // No browser page to open — the native path gets tokens from MsalClient directly.
        Box::pin(async { Ok(None) })
    }

    fn wake(&self, _app: crate::app::App) -> BoxFuture<'_, Result<()>> {
        // No page to reload. Token refresh happens through MsalClient.
        Box::pin(async { Ok(()) })
    }

    fn diagnose(&self, _apps: &'static [crate::app::App]) -> BoxFuture<'_, Result<Diagnosis>> {
        let credential = self.credential.clone();
        Box::pin(async move {
            let has_credential = credential.read().await.is_some();
            Ok(Diagnosis {
                // If we have no refresh credential at all, login is pending.
                login_pending: !has_credential,
                // There is never a browser tab.
                app_tab_open: false,
            })
        })
    }

    fn supports_cdp(&self) -> bool {
        false
    }

    fn supports_cookie_storage(&self) -> bool {
        false
    }

    fn personal_client(&self) -> Option<Arc<PersonalClient>> {
        self.personal.clone()
    }

    fn msal_client(&self) -> Option<Arc<MsalClient>> {
        Some(self.client.clone())
    }

    fn msal_credential_lock(&self) -> Option<Arc<tokio::sync::RwLock<Option<RefreshCredential>>>> {
        Some(self.credential.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn check_always_succeeds() {
        let client = Arc::new(MsalClient::new().unwrap());
        let transport = NativeMsalTransport::new(client);
        assert!(transport.check().await.is_ok());
    }

    #[tokio::test]
    async fn open_returns_none() {
        let client = Arc::new(MsalClient::new().unwrap());
        let transport = NativeMsalTransport::new(client);
        let result = transport.open(crate::app::App::Teams, false).await.unwrap();
        assert!(result.is_none());
    }

    #[tokio::test]
    async fn diagnose_reports_login_pending_without_credential() {
        let client = Arc::new(MsalClient::new().unwrap());
        let transport = NativeMsalTransport::new(client);
        let diag = transport.diagnose(&[crate::app::App::Teams]).await.unwrap();
        assert!(diag.login_pending);
        assert!(!diag.app_tab_open);
    }

    #[tokio::test]
    async fn diagnose_reports_ready_with_credential() {
        let client = Arc::new(MsalClient::new().unwrap());
        let credential = RefreshCredential {
            refresh_token: "rt".into(),
            client_id: "cid".into(),
            home_tenant: "tid".into(),
        };
        let transport = NativeMsalTransport::with_credential(client, credential);
        let diag = transport.diagnose(&[crate::app::App::Teams]).await.unwrap();
        assert!(!diag.login_pending);
        assert!(!diag.app_tab_open);
    }

    #[tokio::test]
    async fn set_credential_updates_state() {
        let client = Arc::new(MsalClient::new().unwrap());
        let transport = NativeMsalTransport::new(client);
        assert!(transport.credential().await.is_none());
        transport
            .set_credential(RefreshCredential {
                refresh_token: "rt".into(),
                client_id: "cid".into(),
                home_tenant: "tid".into(),
            })
            .await;
        assert!(transport.credential().await.is_some());
    }

    #[test]
    fn no_cdp_support() {
        let client = Arc::new(MsalClient::new().unwrap());
        let transport = NativeMsalTransport::new(client);
        assert!(!transport.supports_cdp());
        assert!(!transport.supports_cookie_storage());
    }
}
