//! The settlement service inside a host process (`sub2ops-server`): background
//! jobs, the web routes and the API calls the host makes for the App.
use crate::{
    config::Config,
    error::{Error, Result},
    http::{App, Reply},
    key_requests::KeyRequests,
};
use futures_util::{FutureExt, future::BoxFuture};
use serde_json::Value;
use std::{panic::AssertUnwindSafe, sync::Arc, time::Duration};
use tokio::{sync::watch, task::JoinSet};

/// What the settlement service asks of its host.
pub trait Hooks: Send + Sync {
    /// Every API Key account that has an upstream address and key, or a short
    /// error code for the operations page.
    fn upstream_accounts(
        &self,
    ) -> BoxFuture<'_, std::result::Result<Vec<UpstreamAccount>, &'static str>>;
    /// One page of the upstream request IDs that failed requests recorded, from
    /// the error-log rows after ID `after` in ID order; or a short error code
    /// when the log cannot be read right now.
    fn failed_attempts(
        &self,
        after: i64,
    ) -> BoxFuture<'_, std::result::Result<FailedAttempts, &'static str>>;
    /// The requests this host itself made to upstream accounts since the last
    /// call. Their deductions are no user's.
    fn own_requests(&self) -> Vec<OwnRequest>;
    /// The host's count of its requests to the sites' key endpoints; settlement
    /// adds its own.
    fn key_requests(&self) -> Arc<KeyRequests>;
    /// Delete a Sub2API account for the App's administrator.
    fn delete_account(&self, account_id: i64) -> BoxFuture<'_, Deletion>;
}

/// An API Key account with its effective upstream credentials.
#[derive(Clone)]
pub struct UpstreamAccount {
    pub account_id: i64,
    pub base_url: String,
    pub api_key: String,
    /// The saved new-api access token.
    pub access_token: Option<String>,
}

/// A request to an upstream account that failed locally, with the request ID the
/// upstream gave it.
#[derive(Clone)]
pub struct FailedAttempt {
    pub account_id: i64,
    pub user_id: i64,
    pub upstream_request_id: String,
    pub created_at: String,
}

/// A request of the host to an upstream account, with the request ID the upstream
/// gave it.
#[derive(Clone)]
pub struct OwnRequest {
    pub account_id: i64,
    pub upstream_request_id: String,
    pub created_at: String,
}

pub enum FailedAttempts {
    /// The source has no error log, or one without the user or the upstream IDs.
    Unsupported,
    Page {
        attempts: Vec<FailedAttempt>,
        /// The last error-log row looked at, or `after` when there was none.
        last_id: i64,
        /// Whether further rows may follow.
        more: bool,
    },
}

/// Outcome of a deletion request. The source database decides either way; this
/// tells what to record while it still lists the account.
pub enum Deletion {
    Confirmed,
    /// The account was not deleted, for this reason.
    Failed(String),
    /// The request may have taken effect: the task waits for a later check.
    Unknown,
}

/// One settlement API request made by the host for its App administrator.
pub struct Call<'a> {
    pub method: &'a str,
    /// The API path without a leading slash, e.g. `cycles/12/bill-previews`.
    pub path: &'a str,
    /// The raw query string, without the `?`.
    pub query: Option<&'a str>,
    pub idempotency_key: Option<&'a str>,
    /// The JSON body of a write.
    pub body: Option<Value>,
}

/// A running settlement service; see [`start`].
pub struct Embedded {
    pub app: App,
    cancel: watch::Sender<bool>,
    tasks: tokio::sync::Mutex<JoinSet<()>>,
}

async fn wait_stop(mut rx: watch::Receiver<bool>) {
    let _ = rx.wait_for(|stopped| *stopped).await;
}

/// Open the ledger, check the source database, recover interrupted work and
/// start the background jobs. The first full sync runs in the background, so
/// the host can listen at once; a new ledger's `/settlement/healthz` is not ready
/// before it is done.
/// Without hooks there is no upstream discovery and no deletion for the App.
pub async fn start(config: Config, hooks: Option<Arc<dyn Hooks>>) -> Result<Embedded> {
    let app = App::with_hooks(config, hooks).await?;
    app.recover_deletions().await?;
    app.reminders.recover(&app).await?;
    let (cancel, cancelled) = watch::channel(false);
    let mut tasks = JoinSet::new();
    if app.config.background {
        app.service.inventory.set_background_running(true);
    }
    for kind in [
        "sync",
        "accounts",
        "deletions",
        "reminders",
        "upstream",
        "discovery",
        "attempts",
    ] {
        if kind == "reminders" && !app.reminders.enabled() {
            continue;
        }
        if matches!(kind, "upstream" | "discovery") && (app.config.read_only || app.config.test) {
            continue;
        }
        if kind == "discovery" && !app.service.upstream.discovers() {
            continue;
        }
        if kind == "attempts" && !app.service.upstream.reads_attempts() {
            continue;
        }
        // Without background jobs the ledger still gets its first full sync.
        if !matches!(kind, "sync" | "deletions") && !app.config.background {
            continue;
        }
        tasks.spawn(run(kind, app.clone(), cancelled.clone()));
    }
    Ok(Embedded {
        app,
        cancel,
        tasks: tokio::sync::Mutex::new(tasks),
    })
}

async fn run(kind: &'static str, app: App, cancel: watch::Receiver<bool>) {
    // The first sync is a full one, and stays so until it succeeds.
    let mut full = kind == "sync";
    let mut failures = 0;
    loop {
        if kind == "deletions" {
            tokio::select! {
                _ = wait_stop(cancel.clone()) => break,
                _ = app.deletion_wake.notified() => {},
                _ = tokio::time::sleep(Duration::from_secs(60)), if app.config.background => {},
            }
        }
        let began = std::time::Instant::now();
        let tick = AssertUnwindSafe(async {
            match kind {
                // It can take minutes; stopping it only rolls its transaction back.
                "sync" if full => tokio::select! {
                    _ = wait_stop(cancel.clone()) => Ok(()),
                    result = app.service.sync(true) => result,
                },
                "sync" => app.service.sync(false).await,
                "accounts" => {
                    if app.service.inventory.refresh_background().await["error"].is_null() {
                        Ok(())
                    } else {
                        Err(Error::unavailable())
                    }
                }
                "reminders" => app.reminders.tick(&app).await,
                "upstream" => app.service.upstream_tick().await,
                "discovery" => app.service.upstream_discover().await,
                "attempts" => app.service.sync_attempts().await,
                _ => app.pending_deletions().await,
            }
        })
        .catch_unwind()
        .await;
        let ok = matches!(tick, Ok(Ok(())));
        if tick.is_err() {
            tracing::error!(task = kind, status = "restarting");
            if kind == "deletions"
                && let Err(err) = app.recover_deletions().await
            {
                tracing::warn!(error = %err, "recover_deletions after panic failed");
            }
        }
        if kind == "sync" {
            if !app.config.background {
                break;
            }
            full &= !ok;
        }
        failures = if ok { 0 } else { (failures + 1).min(4) };
        tracing::debug!(
            task = kind,
            failures,
            request_capacity = app.requests.available_permits(),
            calculation_capacity = app.service.cpu.available_permits()
        );
        if kind != "deletions" {
            let delay = match kind {
                "sync" | "reminders" | "attempts" => 60 + failures * 5,
                // Sources keep their own schedules and backoff.
                "upstream" => 10,
                // Upstream credentials are read at start-up and then every five
                // minutes counted from each start (a long probing round does not
                // push the next one back); a failed read is retried sooner.
                "discovery" => {
                    if failures == 0 {
                        300_u64.saturating_sub(began.elapsed().as_secs()).max(1)
                    } else {
                        30 * failures
                    }
                }
                _ => 5,
            };
            tokio::select! {
                _ = wait_stop(cancel.clone()) => break,
                _ = app.discovery_wake.notified(), if kind == "discovery" => {},
                _ = tokio::time::sleep(Duration::from_secs(delay)) => {},
            }
        }
    }
}

impl Embedded {
    /// The web app and its API under `/settlement/`. Serve it with
    /// `ConnectInfo<SocketAddr>`: the sign-in limit counts client addresses.
    pub fn router(&self) -> axum::Router {
        self.app.router()
    }

    /// Run one API request as the Sub2API administrator `admin_id`.
    pub async fn call(&self, admin_id: i64, call: Call<'_>) -> Result<Reply> {
        self.app.call(admin_id, call).await
    }

    /// Stop the background jobs, let running API requests finish, save the sync
    /// state and release the ledger.
    pub async fn shutdown(&self) {
        self.cancel.send_replace(true);
        let mut tasks = self.tasks.lock().await;
        while let Some(result) = tasks.join_next().await {
            if result.is_err() {
                tracing::error!(task = "background", status = "stopped");
            }
        }
        self.app.close().await;
    }
}
