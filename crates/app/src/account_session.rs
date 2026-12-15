//! One Teams account's session: its context, orgs, cache, sign-in browser and backend, and how
//! it is handed to the window's `AppState`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use app_base::account_context::{AccountContext, TeamsContext};
use app_base::orgs::Orgs;
use app_base::presence_link;
use app_base::user_activity;
use gpui_kit::*;
use store::Store;
use store::account::Account;
use tokio::sync::mpsc;

use crate::Arguments;
use crate::app_state::{AppState, Mode};
use crate::backend::{self, BackendEvent};

const STORE_OPEN_ATTEMPTS: u32 = 20;
const STORE_OPEN_INTERVAL: std::time::Duration = std::time::Duration::from_millis(500);

pub struct AccountSession {
    pub account: Account,
    pub mode: Mode,
    pub store: Arc<Store>,
    context: TeamsContext,
    orgs: Orgs,
    /// The guest org the window showed when the app last ran; the home org is always loaded first.
    start_org: Option<app_base::orgs::Org>,
    database: Option<PathBuf>,
    presence: presence_link::Unregister,
    events: Option<mpsc::UnboundedReceiver<BackendEvent>>,
}

/// The session's backend events on their way into the window's `AppState`.
pub struct SessionEvents {
    receiver: mpsc::UnboundedReceiver<BackendEvent>,
}

impl AccountSession {
    /// Reads the account's context and orgs and opens its cache. Nothing connects yet.
    pub fn open(account: Account, arguments: &Arguments) -> AccountSession {
        let mut needs_email_prompt = false;
        let account_context = if arguments.demo {
            AccountContext {
                context: if arguments.demo_personal {
                    TeamsContext::Personal
                } else {
                    TeamsContext::Work
                },
                account_key: String::new(),
            }
        } else if arguments.personal {
            app_base::account_context::adopt_personal(&account, "")
        } else if arguments.endpoint.is_some() {
            app_base::account_context::load_or_assume_work_for_external_endpoint(&account)
        } else {
            match app_base::account_context::load_or_detect_existing(&account) {
                Some(account_context) => account_context,
                None => {
                    needs_email_prompt = true;
                    AccountContext::default()
                }
            }
        };
        let context = account_context.context;
        let mode = Mode {
            demo: arguments.demo,
            read_only: arguments.read_only,
            demo_sync: arguments.demo_sync,
            context,
            needs_email_prompt,
            demo_downloads: true,
        };
        let mut orgs = if arguments.demo || context == TeamsContext::Personal {
            Orgs::default()
        } else {
            Orgs::path(&account)
                .map(|path| Orgs::load(&path))
                .unwrap_or_default()
        };
        let start_org = orgs.active_guest().cloned();
        orgs.active = None;
        let store = if arguments.demo {
            let store = Store::open_in_memory().expect("in-memory store");
            if arguments.demo_personal {
                crate::demo::seed_personal(&store);
            } else {
                crate::demo::seed(&store);
            }
            store
        } else {
            let path = arguments.database.clone().unwrap_or_else(|| {
                let file = match context {
                    TeamsContext::Personal => account_context.database_file_name(),
                    TeamsContext::Work => app_base::orgs::HOME_DATABASE.to_owned(),
                };
                data_path(&account, &file)
            });
            open_store(&path)
        };
        AccountSession {
            account,
            mode,
            store: Arc::new(store),
            context,
            orgs,
            start_org,
            database: arguments.database.clone(),
            presence: presence_link::Unregister::default(),
            events: None,
        }
    }

    /// Starts the backend with the native MSAL transport. Not while the demo runs or the cold-start
    /// email prompt is up: nothing is known yet about which path (work/personal) to even try.
    pub fn start(
        &mut self,
        arguments: &Arguments,
        user_input: &Arc<user_activity::UserInput>,
        #[cfg(windows)] _sign_in_title: String,
    ) {
        if self.mode.demo || self.mode.needs_email_prompt {
            return;
        }
        let (ui_events, receiver) = mpsc::unbounded_channel();
        let transport = self.transport(arguments);
        let mut backend_events = backend::start_with_context(
            self.account.clone(),
            self.store.clone(),
            transport,
            !arguments.read_only
                && (self.mode.capabilities().work_presence
                    || self.context == TeamsContext::Personal),
            user_activity::track(user_input.clone()),
            self.context,
            self.presence.clone(),
        );
        app_base::runtime::handle().spawn(async move {
            while let Some(event) = backend_events.recv().await {
                if ui_events.send(event).is_err() {
                    break;
                }
            }
        });
        self.events = Some(receiver);
    }

    fn transport(&self, arguments: &Arguments) -> Arc<dyn session::Transport> {
        if let Some(endpoint) = arguments.endpoint.as_deref() {
            return Arc::new(session::CdpTransport::new(endpoint));
        }
        let client = Arc::new(session::msal::MsalClient::new().expect("MSAL client"));
        if self.context == TeamsContext::Personal {
            let personal =
                session::PersonalClient::new(self.account.name()).expect("personal client");
            return Arc::new(session::NativeMsalTransport::for_personal(client, personal));
        }
        let account_key = self.account.name().unwrap_or("default");
        let credential = session::msal_store::load_refresh_token(account_key)
            .ok()
            .flatten()
            .map(|entry| session::msal::RefreshCredential {
                refresh_token: entry.refresh_token,
                client_id: entry.client_id,
                home_tenant: entry.home_tenant,
            });
        let transport = if let Some(credential) = credential {
            eprintln!("msal: loaded stored credential for {account_key}");
            Arc::new(session::NativeMsalTransport::with_credential(
                client, credential,
            ))
        } else {
            eprintln!("msal: no stored credential for {account_key}, login required");
            let transport = Arc::new(session::NativeMsalTransport::new(client));
            let t = transport.clone();
            let key = account_key.to_owned();
            app_base::runtime::handle().spawn(async move {
                if let Err(e) = run_msal_login(&t, &key).await {
                    eprintln!("msal: login failed: {e}");
                }
            });
            transport
        };
        transport
    }

    /// Unregisters the session's presence endpoint when the app quits.
    pub fn presence(&self) -> presence_link::Unregister {
        self.presence.clone()
    }

    /// What the window needs to open the account's guest orgs beside the home org.
    pub fn guests(&self) -> crate::loaded_orgs::GuestSetup {
        crate::loaded_orgs::GuestSetup {
            account: self.account.clone(),
            mode: self.mode,
            database: self.database.clone(),
            start_org: self.start_org.clone(),
        }
    }

    /// Hands the session's account and orgs to the window's state. The
    /// events, when the backend runs, follow with [`SessionEvents::forward`].
    pub fn connect(self, state: &mut AppState) -> Option<SessionEvents> {
        state.account = self.account;
        state.orgs = self.orgs;
        Some(SessionEvents {
            receiver: self.events?,
        })
    }
}

impl SessionEvents {
    pub fn new(receiver: Option<mpsc::UnboundedReceiver<BackendEvent>>) -> Option<SessionEvents> {
        Some(SessionEvents {
            receiver: receiver?,
        })
    }

    pub fn forward(self, state: Entity<AppState>, cx: &mut App) {
        let SessionEvents { mut receiver } = self;
        cx.spawn(async move |cx| {
            while let Some(event) = receiver.recv().await {
                let kind = event.kind();
                let started = std::time::Instant::now();
                state.update(cx, |state, cx| state.apply(event, cx));
                app_base::diagnostics::record_if_slow(&kind, started.elapsed());
            }
        })
        .detach();
    }
}

pub(crate) fn data_path(account: &Account, name: &str) -> PathBuf {
    account
        .data_local_dir()
        .map(|folder| folder.join(name))
        .unwrap_or_else(|| PathBuf::from(name))
}

async fn run_msal_login(
    transport: &session::NativeMsalTransport,
    account_key: &str,
) -> Result<(), String> {
    let discovery = session::msal_config::ConfigDiscovery::new()
        .ok_or_else(|| "failed to create config discovery client".to_string())?;
    eprintln!("msal: discovering config…");
    let config = discovery.discover().await?;
    eprintln!("msal: discovered client_id={}", &config.client_id);

    let result = session::msal_login::login(transport.msal_client(), &config).await?;
    eprintln!("msal: login succeeded");

    let credential = session::msal::RefreshCredential {
        refresh_token: result
            .grant
            .refresh_token
            .clone()
            .ok_or_else(|| "no refresh token in login response".to_string())?,
        client_id: config.client_id.clone(),
        home_tenant: result.tenant.clone().unwrap_or_default(),
    };

    let entry = session::msal_store::RefreshTokenEntry {
        refresh_token: credential.refresh_token.clone(),
        home_tenant: credential.home_tenant.clone(),
        client_id: credential.client_id.clone(),
        issued_at: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
    };
    session::msal_store::store_refresh_token_async(account_key.to_owned(), entry)
        .await
        .map_err(|e| format!("failed to store refresh token: {e}"))?;
    eprintln!("msal: stored credential for {account_key}");

    transport.set_credential(credential).await;
    eprintln!("msal: credential set on transport, backend should connect");
    Ok(())
}

pub(crate) fn open_store(path: &Path) -> Store {
    for _ in 1..STORE_OPEN_ATTEMPTS {
        match Store::open(path) {
            Ok(store) => return store,
            Err(_) => std::thread::sleep(STORE_OPEN_INTERVAL),
        }
    }
    Store::open(path).expect("cache database")
}

#[cfg(test)]
mod tests {
    use super::{Account, AccountSession, AppState, Arguments, TeamsContext, user_activity};

    #[test]
    fn a_demo_session_stays_out_of_the_account_folder_and_starts_no_backend() {
        let arguments = Arguments {
            demo: true,
            ..Arguments::default()
        };
        let account = Account::named("session-test-demo").unwrap();
        let mut session = AccountSession::open(account.clone(), &arguments);
        #[cfg(windows)]
        session.start(&arguments, &user_activity::UserInput::new(), String::new());
        #[cfg(not(windows))]
        session.start(&arguments, &user_activity::UserInput::new());
        assert_eq!(session.account, account);
        assert!(session.mode.demo && !session.mode.needs_email_prompt);
        assert!(!account.data_local_dir().unwrap().exists());

        let mut state = AppState::new(session.store.clone(), session.mode);
        assert!(session.connect(&mut state).is_none());
        assert_eq!(state.account, account);
    }

    #[test]
    fn a_session_opens_the_cache_the_database_flag_names() {
        let folder = tempfile::tempdir().unwrap();
        let database = folder.path().join("cache.sqlite3");
        let arguments = Arguments {
            endpoint: Some("http://127.0.0.1:1".to_owned()),
            database: Some(database.clone()),
            ..Arguments::default()
        };
        let account = Account::named("session-test-database").unwrap();
        let session = AccountSession::open(account.clone(), &arguments);
        assert_eq!(session.mode.context, TeamsContext::Work);
        assert!(!session.mode.needs_email_prompt);
        assert!(database.is_file());
        assert!(!account.data_local_dir().unwrap().exists());
    }
}
