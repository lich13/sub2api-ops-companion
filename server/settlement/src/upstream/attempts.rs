//! Requests that failed locally although the upstream charged for them.
//!
//! Sub2Ops, the host, lists the upstream request IDs its error log holds. They
//! are copied into the ledger continuously, because the log is only kept for a
//! while. A deduction whose request ID belongs to exactly one user's failed
//! request, and to no successful local request, is charged to that user before
//! any other matching. Request IDs never reach the logs.
//!
//! The host's own requests to an account are kept with them, under no user.
use super::*;
use crate::embedded::{FailedAttempts, OwnRequest};

/// Error-log rows below the watermark that are read again each time: rows get
/// their ID before their transaction commits.
const REREAD_ROWS: i64 = 2000;

/// Stands for the host among the users of `upstream_attempts`.
pub(super) const OWN_REQUESTS: i64 = 0;

/// How far the failed requests are known, for the settlement gate.
pub(crate) enum AttemptFeed {
    /// There is no host, or its source has no usable error log.
    Off,
    /// Read up to this instant; `None` before the first complete read.
    Until(Option<String>),
}

impl AttemptFeed {
    pub(super) fn covers(&self, end: &str, grace: i64) -> Result<bool> {
        Ok(match self {
            Self::Off => true,
            Self::Until(None) => false,
            Self::Until(Some(until)) => micros(until)? + grace * 1_000_000 >= micros(end)?,
        })
    }
}

/// Failed requests that concern one cycle window.
#[derive(Default)]
pub(crate) struct Attempts {
    /// The user of each deduction that one user's failed requests explain, or
    /// `OWN_REQUESTS`.
    pub(super) users: HashMap<String, i64>,
    /// Request IDs of successful requests up to an hour outside the cycle; the
    /// cycle's own come with its details.
    pub(super) succeeded: HashSet<String>,
    /// The latest failed request inside the cycle.
    pub(super) last_at: Option<String>,
}

/// Failed requests for the current-generation records of a new-api source. A
/// child account's requests count for its root.
pub(super) async fn load(
    db: &mut Db,
    root_id: i64,
    generation: i64,
    start: &str,
    end: &str,
) -> Result<Attempts> {
    let last_at = sqlx::query_scalar::<_, Option<String>>(
        "SELECT MAX(t.created_at) FROM accounts a JOIN upstream_attempts t ON t.account_id=a.id \
         WHERE a.root_id=? AND t.created_at>=? AND t.created_at<? AND t.user_id<>?",
    )
    .bind(root_id)
    .bind(start)
    .bind(end)
    .bind(OWN_REQUESTS)
    .fetch_one(&mut *db)
    .await?;
    let users: HashMap<String, i64> = sqlx::query_as::<_, (String, i64)>(
        "SELECT r.request_id,MIN(t.user_id) FROM upstream_records r \
         CROSS JOIN upstream_attempts t ON t.request_id=r.request_id \
         JOIN accounts a ON a.id=t.account_id AND a.root_id=? \
         WHERE r.generation=? AND r.created_at>=? AND r.created_at<? \
         GROUP BY r.request_id HAVING COUNT(DISTINCT t.user_id)=1",
    )
    .bind(root_id)
    .bind(generation)
    .bind(shift(start, -PAIR_SLACK)?)
    .bind(shift(end, PAIR_SLACK)?)
    .fetch_all(&mut *db)
    .await?
    .into_iter()
    .collect();
    let mut succeeded = HashSet::new();
    if !users.is_empty() {
        // A long request is charged on one side of a boundary and logged on the other.
        for (from, to) in [
            (shift(start, -3600)?, start.to_owned()),
            (end.to_owned(), shift(end, 3600)?),
        ] {
            let payloads: Vec<String> = sqlx::query_scalar(
                "SELECT d.payload FROM usage u JOIN usage_details d ON d.usage_id=u.id \
                 WHERE u.root_id=? AND u.created_at>=? AND u.created_at<?",
            )
            .bind(root_id)
            .bind(from)
            .bind(to)
            .fetch_all(&mut *db)
            .await?;
            for payload in payloads {
                let detail: RequestDetail = serde_json::from_str(&payload)?;
                succeeded.extend(detail.unique_request_ids().map(str::to_owned));
            }
        }
    }
    Ok(Attempts {
        users,
        succeeded,
        last_at,
    })
}

/// Save one page. New evidence raises the fetch version of the sources it may
/// change, in the same transaction: cached results expire, and a settlement
/// under way is refused.
async fn save(store: &Store, attempts: &[FailedAttempt]) -> Result<()> {
    let page: Vec<_> = attempts
        .iter()
        .map(|a| (&a.upstream_request_id, a.account_id, a.user_id))
        .collect();
    let mut db = store.read().await?;
    let news: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM json_each(?) page WHERE NOT EXISTS(SELECT 1 FROM upstream_attempts t \
         WHERE t.request_id=page.value->>0 AND t.account_id=page.value->>1 AND t.user_id=page.value->>2))",
    )
    .bind(serde_json::to_string(&page)?)
    .fetch_one(&mut *db)
    .await?;
    db.commit().await?;
    // Most of what is read again each minute is known: leave the writer alone.
    if !news {
        return Ok(());
    }
    let mut db = store.write().await?;
    let mut accounts = BTreeSet::new();
    for attempt in attempts {
        let added = sqlx::query(
            "INSERT OR IGNORE INTO upstream_attempts(request_id,account_id,user_id,created_at) VALUES(?,?,?,?)",
        )
        .bind(&attempt.upstream_request_id)
        .bind(attempt.account_id)
        .bind(attempt.user_id)
        .bind(time::instant(&attempt.created_at)?)
        .execute(&mut *db)
        .await?
        .rows_affected();
        if added > 0 {
            accounts.insert(attempt.account_id);
        }
    }
    if !accounts.is_empty() {
        sqlx::query(
            "UPDATE upstream_state SET version=version+1 WHERE generation IN ( \
               SELECT s.generation FROM upstream_sources s JOIN accounts a ON a.root_id=s.account_id \
               WHERE s.kind='new_api' AND a.id IN (SELECT value FROM json_each(?)))",
        )
        .bind(serde_json::to_string(&accounts)?)
        .execute(&mut *db)
        .await?;
    }
    db.commit().await?;
    Ok(())
}

async fn state(db: &mut Db) -> Result<Option<(bool, i64, Option<String>)>> {
    Ok(sqlx::query_as(
        "SELECT supported,watermark,covered_until FROM upstream_attempt_state WHERE id=1",
    )
    .fetch_optional(&mut *db)
    .await?)
}

impl Upstream {
    /// Also read the failed requests of this host.
    pub fn with_attempts(mut self, hooks: Option<Arc<dyn Hooks>>) -> Self {
        self.attempts = hooks;
        self
    }

    pub(crate) fn reads_attempts(&self) -> bool {
        self.attempts.is_some()
    }

    pub(crate) async fn attempt_feed(&self, db: &mut Db) -> Result<AttemptFeed> {
        if !self.reads_attempts() {
            return Ok(AttemptFeed::Off);
        }
        Ok(match state(db).await? {
            Some((false, ..)) => AttemptFeed::Off,
            Some((true, _, until)) => AttemptFeed::Until(until),
            None => AttemptFeed::Until(None),
        })
    }

    /// Read the error log up to now. Calls run one at a time, and a later caller
    /// skips what an earlier one already covered. Coverage moves only once the
    /// whole log was read; a failed read leaves it for the next call. The host's
    /// own requests are taken over first.
    pub(crate) async fn sync_attempts(&self, store: &Store) -> Result<()> {
        let Some(hooks) = &self.attempts else {
            return Ok(());
        };
        let asked = time::now();
        let mut unsaved = self.reading_attempts.lock().await;
        unsaved.extend(
            hooks
                .own_requests()
                .into_iter()
                .map(|request: OwnRequest| FailedAttempt {
                    account_id: request.account_id,
                    user_id: OWN_REQUESTS,
                    upstream_request_id: request.upstream_request_id,
                    created_at: request.created_at,
                }),
        );
        save(store, &unsaved).await?;
        unsaved.clear();
        let mut db = store.read().await?;
        let known = state(&mut db).await?;
        db.commit().await?;
        let (_, watermark, covered) = known.unwrap_or((true, 0, None));
        if covered.is_some_and(|until| until >= asked) {
            return Ok(());
        }
        let began = time::now();
        let mut after = (watermark - REREAD_ROWS).max(0);
        let supported = loop {
            match hooks.failed_attempts(after).await {
                Ok(FailedAttempts::Page {
                    attempts,
                    last_id,
                    more,
                }) => {
                    save(store, &attempts).await?;
                    after = last_id;
                    if !more {
                        break true;
                    }
                }
                Ok(FailedAttempts::Unsupported) => break false,
                Err(code) => {
                    tracing::warn!(code, "failed request log read failed");
                    return Err(Error::new(503, "失败请求记录读取失败"));
                }
            }
        };
        let mut db = store.write().await?;
        sqlx::query(
            "INSERT INTO upstream_attempt_state(id,supported,watermark,covered_until) VALUES(1,?,?,?) \
             ON CONFLICT(id) DO UPDATE SET supported=excluded.supported, \
             watermark=MAX(upstream_attempt_state.watermark,excluded.watermark), \
             covered_until=coalesce(excluded.covered_until,upstream_attempt_state.covered_until)",
        )
        .bind(supported)
        .bind(if supported { after } else { 0 })
        .bind(supported.then_some(began))
        .execute(&mut *db)
        .await?;
        db.commit().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_page_already_saved_needs_no_write() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(&directory.path().join("settlement.sqlite3"))
            .await
            .unwrap();
        let attempt = |request: &str, user_id| FailedAttempt {
            account_id: 100,
            user_id,
            upstream_request_id: request.into(),
            created_at: "2026-01-01T00:00:00Z".into(),
        };
        let page = [attempt("a", 2), attempt("b", OWN_REQUESTS)];
        save(&store, &page).await.unwrap();

        let writer = store.write().await.unwrap();
        save(&store, &[]).await.unwrap();
        save(&store, &page).await.unwrap();
        // The same request by another user is new, and has to wait for the writer.
        let other = [attempt("a", 3)];
        let mut waiting = Box::pin(save(&store, &other));
        let blocked = tokio::time::timeout(Duration::from_millis(50), &mut waiting).await;
        assert!(blocked.is_err());
        drop(writer);
        waiting.await.unwrap();

        let mut db = store.read().await.unwrap();
        let saved: Vec<(String, i64)> =
            sqlx::query_as("SELECT request_id,user_id FROM upstream_attempts ORDER BY 1,2")
                .fetch_all(&mut *db)
                .await
                .unwrap();
        assert_eq!(saved, [("a".into(), 2), ("a".into(), 3), ("b".into(), 0)]);
    }
}
