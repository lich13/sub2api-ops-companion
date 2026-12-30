use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use settlement::{
    Deletion, FailedAttempt, FailedAttempts, Hooks, OwnRequest, UpstreamAccount,
    key_requests::KeyRequests,
};

type Delete = Box<dyn FnMut(i64) -> Deletion + Send>;

/// Sub2Ops stand-in: its upstream credential list and its account deletion.
#[derive(Default)]
pub struct FakeHost {
    pub accounts: Mutex<Vec<UpstreamAccount>>,
    pub listing_error: Mutex<Option<&'static str>>,
    /// The error log as `(row ID, attempt)`, one attempt a row; without it the
    /// source does not support failed attempts.
    pub attempts: Mutex<Option<Vec<(i64, FailedAttempt)>>>,
    pub attempts_error: Mutex<Option<&'static str>>,
    /// Its own requests that were not asked for yet.
    pub own_requests: Mutex<Vec<OwnRequest>>,
    pub key_requests: Arc<KeyRequests>,
    /// Accounts whose deletion was requested, in order.
    pub deletions: Mutex<Vec<i64>>,
    /// Carries out a deletion; without it the outcome stays unknown.
    pub delete: Mutex<Option<Delete>>,
}

/// Error-log rows a page looks at.
const ATTEMPT_PAGE: usize = 2;

impl FakeHost {
    pub fn on_delete(&self, delete: impl FnMut(i64) -> Deletion + Send + 'static) {
        *self.delete.lock().unwrap() = Some(Box::new(delete));
    }
}

impl Hooks for FakeHost {
    fn upstream_accounts(&self) -> BoxFuture<'_, Result<Vec<UpstreamAccount>, &'static str>> {
        Box::pin(async {
            match *self.listing_error.lock().unwrap() {
                Some(code) => Err(code),
                None => Ok(self.accounts.lock().unwrap().clone()),
            }
        })
    }

    fn failed_attempts(&self, after: i64) -> BoxFuture<'_, Result<FailedAttempts, &'static str>> {
        Box::pin(async move {
            if let Some(code) = *self.attempts_error.lock().unwrap() {
                return Err(code);
            }
            let log = self.attempts.lock().unwrap();
            let Some(log) = log.as_ref() else {
                return Ok(FailedAttempts::Unsupported);
            };
            let mut rows: Vec<_> = log.iter().filter(|(id, _)| *id > after).cloned().collect();
            rows.sort_by_key(|(id, _)| *id);
            let more = rows.len() > ATTEMPT_PAGE;
            rows.truncate(ATTEMPT_PAGE);
            Ok(FailedAttempts::Page {
                last_id: rows.last().map_or(after, |(id, _)| *id),
                attempts: rows.into_iter().map(|(_, attempt)| attempt).collect(),
                more,
            })
        })
    }

    fn own_requests(&self) -> Vec<OwnRequest> {
        std::mem::take(&mut *self.own_requests.lock().unwrap())
    }

    fn key_requests(&self) -> Arc<KeyRequests> {
        self.key_requests.clone()
    }

    fn delete_account(&self, account_id: i64) -> BoxFuture<'_, Deletion> {
        Box::pin(async move {
            self.deletions.lock().unwrap().push(account_id);
            match self.delete.lock().unwrap().as_mut() {
                Some(delete) => delete(account_id),
                None => Deletion::Unknown,
            }
        })
    }
}
