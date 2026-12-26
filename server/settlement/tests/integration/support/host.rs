use std::sync::Mutex;

use futures_util::future::BoxFuture;
use settlement::{Deletion, Hooks, UpstreamAccount};

type Delete = Box<dyn FnMut(i64) -> Deletion + Send>;

/// Sub2Ops stand-in: its upstream credential list and its account deletion.
#[derive(Default)]
pub struct FakeHost {
    pub accounts: Mutex<Vec<UpstreamAccount>>,
    pub listing_error: Mutex<Option<&'static str>>,
    /// Accounts whose deletion was requested, in order.
    pub deletions: Mutex<Vec<i64>>,
    /// Carries out a deletion; without it the outcome stays unknown.
    pub delete: Mutex<Option<Delete>>,
}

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
