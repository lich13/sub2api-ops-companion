use crate::{
    embedded::Deletion,
    error::{Error, Result},
    http::App,
    json::{digest, dumps, dumps_typed, flag, int, text, without},
    service::{Db, admin, audit, one, via_app},
    store::{self, all, exec},
    time,
};
use serde_json::{Value, json};

pub(crate) fn public_job(row: Value) -> Value {
    without(row, &["session_id", "account_created_at", "origin"])
}

/// Where a deletion task was sent from. A web task is carried out with its
/// administrator's web session, an App task by the host.
pub(crate) fn origin(actor: &Value) -> &'static str {
    if via_app(actor) { "app" } else { "web" }
}

pub fn scope(aid: i64, rows: Vec<Value>) -> Result<Value> {
    let mut rows = rows
        .into_iter()
        .filter(|a| int(a, "root_id") == aid && !flag(a, "deleted"))
        .collect::<Vec<_>>();
    if !rows.iter().any(|a| int(a, "id") == aid) {
        return Err(Error::conflict("原账号已不存在，请刷新账号状态"));
    }
    rows.sort_by_key(|a| int(a, "id"));
    let targets = rows
        .iter()
        .map(|a| {
            json!({
                "id": a["id"],
                "name": a["name"],
                "created_at": a["created_at"],
                "shadow": int(a, "id") != aid,
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({"account_id":aid,"targets":targets,"digest":digest(&json!([aid,targets]))}))
}

pub async fn scope_from_db(db: &mut Db, aid: i64) -> Result<Value> {
    scope(
        aid,
        all(
            db,
            "SELECT * FROM accounts WHERE root_id=? AND deleted=0 ORDER BY id",
            &[json!(aid)],
        )
        .await?,
    )
}

pub async fn change(
    db: &mut Db,
    actor: &Value,
    jid: i64,
    version: i64,
    action: &str,
    session: Option<&str>,
    scope_digest: Option<&str>,
) -> Result<Value> {
    admin(actor)?;
    let row = one(
        db,
        "SELECT * FROM account_deletions WHERE id=?",
        &[json!(jid)],
    )
    .await?;
    if int(&row, "version") != version {
        return Err(Error::conflict("删除任务已更新，请刷新"));
    }
    if row["status"] != "failed" && row["status"] != "queued" {
        return Err(Error::conflict("删除任务正在核验或已结束，不能修改"));
    }
    if action == "retry" && row["status"] != "failed" {
        return Err(Error::conflict("删除任务已经排队，请勿重复提交"));
    }
    if action == "retry" {
        if let Some(expected) = scope_digest {
            let current = scope_from_db(db, int(&row, "account_id")).await?;
            if Some(expected) != current["digest"].as_str() {
                return Err(Error::conflict("删除范围已变化，请重新确认账号与影子账号"));
            }
            exec(
                db,
                "INSERT INTO rust_deletion_scopes(deletion_id,digest,snapshot) VALUES(?,?,?) ON CONFLICT(deletion_id) DO UPDATE SET digest=excluded.digest,snapshot=excluded.snapshot",
                &[json!(jid), current["digest"].clone(), json!(dumps(&current))],
            )
            .await?;
        } else {
            let parent_alive = store::optional(
                db,
                "SELECT 1 FROM accounts WHERE id=? AND deleted=0",
                &[row["account_id"].clone()],
            )
            .await?
            .is_some();
            if parent_alive {
                exec(
                    db,
                    "DELETE FROM rust_deletion_scopes WHERE deletion_id=?",
                    &[json!(jid)],
                )
                .await?;
            } else {
                exec(
                    db,
                    "UPDATE rust_deletion_scopes SET digest='' WHERE deletion_id=?",
                    &[json!(jid)],
                )
                .await?;
            }
        }
    }
    let target = if action == "retry" {
        "queued"
    } else {
        "cancelled"
    };
    exec(
        db,
        "UPDATE account_deletions SET status=?,actor_id=?,session_id=?,origin=?,error=NULL,version=version+1,updated_at=? WHERE id=?",
        &[
            json!(target),
            actor["id"].clone(),
            json!(if action == "retry" { session } else { None }),
            if action == "retry" {
                json!(origin(actor))
            } else {
                row["origin"].clone()
            },
            json!(time::now()),
            json!(jid),
        ],
    )
    .await?;
    audit(
        db,
        actor,
        if action == "retry" {
            "retry_account_deletion"
        } else {
            "cancel_account_deletion"
        },
        row["account_id"].clone(),
        &json!({"deletion_id":jid}),
    )
    .await?;
    let updated = one(
        db,
        "SELECT * FROM account_deletions WHERE id=?",
        &[json!(jid)],
    )
    .await?;
    Ok(public_job(updated))
}

impl App {
    pub async fn deletion_list(&self, actor: &Value) -> Result<Value> {
        admin(actor)?;
        let mut db = self.service.store.conn().await?;
        let rows = all(
            &mut db,
            "SELECT * FROM account_deletions ORDER BY id DESC",
            &[],
        )
        .await?;
        Ok(json!({"items": rows.into_iter().map(public_job).collect::<Vec<_>>()}))
    }

    pub async fn recover_deletions(&self) -> Result<()> {
        let mut db = self.service.store.write().await?;
        exec(
            &mut db,
            "UPDATE account_deletions SET status='verify',version=version+1,updated_at=? WHERE status='running'",
            &[json!(time::now())],
        )
        .await?;
        db.commit().await?;
        Ok(())
    }

    pub async fn reconcile_before_void(&self, kind: &str, entity_id: i64) -> Result<()> {
        let mut db = self.service.store.conn().await?;
        let jobs = if kind == "void-vendor" {
            all(
                &mut db,
                "SELECT * FROM account_deletions WHERE status IN ('running','verify') AND settlement_id IN (SELECT settlement_id FROM cycles WHERE vendor_period_id=? AND settlement_id IS NOT NULL)",
                &[json!(entity_id)],
            )
            .await?
        } else {
            all(
                &mut db,
                "SELECT * FROM account_deletions WHERE status IN ('running','verify') AND settlement_id=?",
                &[json!(entity_id)],
            )
            .await?
        };
        drop(db);
        for job in jobs {
            match self.probe_deletion(&job).await {
                "deleted" => {
                    self.settle_deletion_state(&job, &["running", "verify"], "done", None)
                        .await?;
                }
                "present" => {
                    self.settle_deletion_state(
                        &job,
                        &["running", "verify"],
                        "failed",
                        Some("账号仍存在，请重试删除"),
                    )
                    .await?;
                }
                "changed" => {
                    self.settle_deletion_state(
                        &job,
                        &["running", "verify"],
                        "failed",
                        Some("账号身份已变化，未执行删除"),
                    )
                    .await?;
                }
                _ => {
                    if job["status"] == "running" {
                        self.settle_deletion_state(
                            &job,
                            &["running"],
                            "verify",
                            Some("删除结果待核验，请勿重复结算"),
                        )
                        .await?;
                    }
                    return Err(Error::new(
                        503,
                        "账号删除结果暂不可核验，请待源库恢复后重试",
                    ));
                }
            }
        }
        Ok(())
    }

    pub async fn pending_deletions(&self) -> Result<()> {
        if !self.config.external_writes {
            return Ok(());
        }
        let mut db = self.service.store.conn().await?;
        let ids = all(
            &mut db,
            "SELECT id FROM account_deletions WHERE status IN ('queued','verify') ORDER BY id LIMIT 16",
            &[],
        )
        .await?;
        drop(db);
        for id in ids {
            self.process_deletion(int(&id, "id")).await?;
        }
        Ok(())
    }

    async fn settle_deletion_state(
        &self,
        job: &Value,
        expected_statuses: &[&str],
        status: &str,
        error: Option<&str>,
    ) -> Result<()> {
        let mut db = self.service.store.write().await?;
        let persisted_seq = if self.service.inventory.needs_persist().await {
            Some(self.service.inventory.persist_seq(&mut db).await?)
        } else {
            None
        };
        let changed = exec(
            &mut db,
            "UPDATE account_deletions SET status=?,error=?,version=version+1,updated_at=? WHERE id=? AND status IN (SELECT value FROM json_each(?))",
            &[
                json!(status),
                json!(error),
                json!(time::now()),
                job["id"].clone(),
                Value::String(dumps_typed(&expected_statuses)),
            ],
        )
        .await?
        .rows_affected();
        if changed != 0 {
            audit(
                &mut db,
                &json!({"id":job["actor_id"],"via":job["origin"]}),
                &format!("account_deletion_{status}"),
                job["account_id"].clone(),
                &json!({"deletion_id":job["id"],"settlement_id":job["settlement_id"],"error":error}),
            )
            .await?;
        }
        db.commit().await?;
        if let Some(seq) = persisted_seq {
            self.service.inventory.mark_persisted(seq).await;
        }
        Ok(())
    }

    async fn probe_deletion(&self, job: &Value) -> &'static str {
        let state = self.service.inventory.refresh(true).await;
        if !state["error"].is_null() {
            return "unknown";
        }
        let recorded_targets = {
            let Ok(mut conn) = self.service.store.conn().await else {
                return "unknown";
            };
            let Ok(saved) = store::optional(
                &mut conn,
                "SELECT snapshot FROM rust_deletion_scopes WHERE deletion_id=?",
                &[job["id"].clone()],
            )
            .await
            else {
                return "unknown";
            };
            match saved {
                Some(row) => {
                    let Ok(parsed) = serde_json::from_str::<Value>(text(&row, "snapshot")) else {
                        return "unknown";
                    };
                    parsed["targets"].as_array().cloned().unwrap_or_default()
                }
                None => Vec::new(),
            }
        };
        let snapshot = self.service.inventory.state.read().await;
        let aid = int(job, "account_id");
        let root = snapshot.rows.get(&aid);
        let has_children = snapshot
            .rows
            .values()
            .any(|a| int(a, "root_id") == aid && !flag(a, "deleted"));
        let has_recorded_targets = recorded_targets.iter().any(|t| {
            snapshot
                .rows
                .get(&int(t, "id"))
                .is_some_and(|a| !flag(a, "deleted") && a["created_at"] == t["created_at"])
        });
        if root.is_none_or(|a| flag(a, "deleted")) && !has_children && !has_recorded_targets {
            return "deleted";
        }
        if root.is_some_and(|a| {
            !flag(a, "deleted")
                && (a["created_at"] != job["account_created_at"] || int(a, "root_id") != aid)
        }) {
            return "changed";
        }
        "present"
    }

    pub async fn process_deletion(&self, jid: i64) -> Result<()> {
        if !self.config.external_writes {
            return Err(Error::new(403, "当前实例禁止外部写操作"));
        }
        let _guard = self.deletion_lock.lock().await;
        let mut conn = self.service.store.conn().await?;
        let job = one(
            &mut conn,
            "SELECT * FROM account_deletions WHERE id=?",
            &[json!(jid)],
        )
        .await?;
        drop(conn);
        if job["status"] != "queued" && job["status"] != "verify" {
            return Ok(());
        }
        match self.probe_deletion(&job).await {
            "deleted" => {
                return self
                    .settle_deletion_state(&job, &["queued", "verify"], "done", None)
                    .await;
            }
            "unknown" => {
                // Keep queued jobs queued when the source DB is transiently unreachable:
                // moving queued -> verify would falsely fail them once the source recovers
                // and would block settlement voiding in the meantime.
                return Ok(());
            }
            "changed" => {
                return self
                    .settle_deletion_state(
                        &job,
                        &["queued", "verify"],
                        "failed",
                        Some("账号身份已变化，未执行删除"),
                    )
                    .await;
            }
            _ => {}
        }
        if job["status"] == "verify" {
            return self
                .settle_deletion_state(&job, &["verify"], "failed", Some("账号仍存在，请重试删除"))
                .await;
        }
        {
            let mut db = self.service.store.read().await?;
            let expected = store::optional(
                &mut db,
                "SELECT digest FROM rust_deletion_scopes WHERE deletion_id=?",
                &[json!(jid)],
            )
            .await?;
            if let Some(expected) = expected.filter(|e| !text(e, "digest").is_empty()) {
                let state = self.service.inventory.state.read().await;
                let current = scope(
                    int(&job, "account_id"),
                    state.rows.values().cloned().collect(),
                );
                let changed = current
                    .as_ref()
                    .map_or(true, |current| current["digest"] != expected["digest"]);
                drop(state);
                if changed {
                    drop(db);
                    return self
                        .settle_deletion_state(
                            &job,
                            &["queued"],
                            "failed",
                            Some("删除范围已变化，请重新确认账号与影子账号"),
                        )
                        .await;
                }
            }
            let s = one(
                &mut db,
                "SELECT status FROM settlements WHERE id=?",
                &[job["settlement_id"].clone()],
            )
            .await?;
            let open = store::optional(
                &mut db,
                "SELECT 1 AS found FROM cycles WHERE account_id=? AND status='open'",
                &[job["account_id"].clone()],
            )
            .await?
            .is_some();
            drop(db);
            if s["status"] != "active" || open {
                return self
                    .settle_deletion_state(
                        &job,
                        &["queued"],
                        "failed",
                        Some("结算或周期已变化，未执行删除"),
                    )
                    .await;
            }
        }
        {
            let target_scope = {
                let state = self.service.inventory.state.read().await;
                let aid = int(&job, "account_id");
                match state.rows.get(&aid) {
                    None => Err("账号删除未完成，可单独重试"),
                    Some(a) if flag(a, "deleted") => Err("账号删除未完成，可单独重试"),
                    Some(a)
                        if a["created_at"] != job["account_created_at"]
                            || int(a, "root_id") != aid =>
                    {
                        Err("账号身份已变化，未执行删除")
                    }
                    Some(_) => scope(aid, state.rows.values().cloned().collect())
                        .map_err(|_| "账号身份已变化，未执行删除"),
                }
            };
            let current_scope = match target_scope {
                Ok(scope) => scope,
                Err(reason) => {
                    return self
                        .settle_deletion_state(&job, &["queued"], "failed", Some(reason))
                        .await;
                }
            };
            let mut db = self.service.store.write().await?;
            let changed = exec(
                &mut db,
                "UPDATE account_deletions SET status='running',version=version+1,updated_at=? WHERE id=? AND status='queued'",
                &[json!(time::now()), json!(jid)],
            )
            .await?
            .rows_affected();
            if changed != 0 {
                exec(
                    &mut db,
                    "INSERT INTO rust_deletion_scopes(deletion_id,digest,snapshot) VALUES(?,?,?) ON CONFLICT(deletion_id) DO NOTHING",
                    &[json!(jid), json!(""), json!(dumps(&current_scope))],
                )
                .await?;
            }
            db.commit().await?;
            if changed == 0 {
                return Ok(());
            }
        }
        let result = async {
            let outcome = if job["origin"] == "app" {
                self.delete_by_host(&job).await
            } else {
                self.delete_upstream(&job).await?
            };
            let error = match &outcome {
                Deletion::Failed(reason) => Some(reason.as_str()),
                _ => None,
            };
            match self.probe_deletion(&job).await {
                "deleted" => {
                    self.settle_deletion_state(&job, &["running"], "done", None)
                        .await
                }
                state if state == "unknown" || matches!(outcome, Deletion::Unknown) => {
                    self.settle_deletion_state(
                        &job,
                        &["running"],
                        "verify",
                        Some("删除结果待核验，请勿重复结算"),
                    )
                    .await
                }
                "changed" => {
                    self.settle_deletion_state(
                        &job,
                        &["running"],
                        "failed",
                        Some(error.unwrap_or("账号身份已变化，未执行删除")),
                    )
                    .await
                }
                _ => {
                    self.settle_deletion_state(
                        &job,
                        &["running"],
                        "failed",
                        Some(error.unwrap_or("账号删除未完成，可单独重试")),
                    )
                    .await
                }
            }
        }
        .await;
        if result.is_err() {
            self.settle_deletion_state(
                &job,
                &["running"],
                "verify",
                Some("删除结果待核验，请勿重复结算"),
            )
            .await?;
        }
        Ok(())
    }

    async fn delete_by_host(&self, job: &Value) -> Deletion {
        // The administrator may have been disabled since the task was queued.
        if let Err(error) = self.app_actor(int(job, "actor_id")).await {
            return Deletion::Failed(error.message);
        }
        match &self.hooks {
            Some(hooks) => hooks.delete_account(int(job, "account_id")).await,
            None => Deletion::Failed("此删除由 App 发起，请在 Sub2Ops 中重试".into()),
        }
    }

    async fn delete_upstream(&self, job: &Value) -> Result<Deletion> {
        let mut conn = self.service.store.conn().await?;
        let mut candidates = Vec::new();
        if !job["session_id"].is_null()
            && let Some(primary) = store::optional(
                &mut conn,
                "SELECT * FROM sessions WHERE id=? AND user_id=?",
                &[job["session_id"].clone(), job["actor_id"].clone()],
            )
            .await?
        {
            candidates.push(primary);
        }
        let fallbacks = all(
            &mut conn,
            "SELECT * FROM sessions WHERE user_id=? AND expires_at>? ORDER BY expires_at DESC LIMIT 8",
            &[job["actor_id"].clone(), json!(time::epoch())],
        )
        .await?;
        drop(conn);
        for s in fallbacks {
            if !candidates.iter().any(|c| c["id"] == s["id"]) {
                candidates.push(s);
            }
        }
        let active: Vec<Value> = candidates
            .into_iter()
            .filter(|s| !time::is_expired(&s["expires_at"]))
            .collect();
        if active.is_empty() {
            return Ok(Deletion::Failed("登录已失效，请重新进入后重试删除".into()));
        }
        let mut valid_token = None;
        let mut last_reason = "管理员校验未通过，请重新登录后重试删除";
        for session in active {
            let Ok(token) = self.decrypt(text(&session, "token")) else {
                continue;
            };
            let actor = match self.validate(&token).await {
                Ok(actor) => actor,
                Err(err) => {
                    if err.status >= 500 {
                        last_reason = "登录校验暂不可用，请稍后重试删除";
                        break;
                    }
                    continue;
                }
            };
            if actor["id"] != job["actor_id"] || actor["id"] != session["user_id"] {
                last_reason = "管理员身份已变化，请重新登录后重试删除";
                continue;
            }
            if admin(&actor).is_err() {
                last_reason = "管理员权限已失效，请重新登录后重试删除";
                continue;
            }
            valid_token = Some(token);
            break;
        }
        let Some(token) = valid_token else {
            return Ok(Deletion::Failed(last_reason.into()));
        };
        let response = self
            .client
            .delete(format!(
                "{}/api/v1/admin/accounts/{}",
                self.config.verify_url,
                int(job, "account_id")
            ))
            .bearer_auth(token)
            .send()
            .await;
        let Ok(response) = response else {
            return Ok(Deletion::Failed(
                "删除请求未得到确认，请核对账号状态后重试".into(),
            ));
        };
        if [401, 403].contains(&response.status().as_u16()) {
            return Ok(Deletion::Failed(
                "管理员权限已失效，请重新登录后重试删除".into(),
            ));
        }
        if !response.status().is_success() {
            return Ok(Deletion::Failed(
                "Sub2API 未确认删除，请核对账号状态后重试".into(),
            ));
        }
        match response.json::<Value>().await {
            Ok(v) if v["code"] == 0 => Ok(Deletion::Confirmed),
            Ok(_) => Ok(Deletion::Failed(
                "Sub2API 未确认删除，请核对账号状态后重试".into(),
            )),
            Err(_) => Ok(Deletion::Failed(
                "删除请求未得到确认，请核对账号状态后重试".into(),
            )),
        }
    }
}
