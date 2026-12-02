use crate::{
    audit,
    bark::{self, Bark},
    compat::{config_revision, datetime, integer, string, text},
    error::{Error, Result},
    oauth_state::OAuthState,
    queries::Queries,
    recovery_rules::{self, CONNECTION_IDS, MODEL_IDS, SEEN_IDS},
    settings::{daily_time, Concurrency, Settings, OAUTH_FIELDS},
    store::{valid_object, Store},
};
use serde_json::{json, Value};
use std::{collections::BTreeSet, sync::Arc};

type CachedCurrent = Option<(u64, Arc<Value>, Concurrency)>;

#[derive(Clone)]
pub struct ConfigService {
    pub settings: Arc<Settings>,
    pub oauth: Store,
    pub bark_store: Store,
    pub bark: Bark,
    pub state: OAuthState,
    pub queries: Queries,
    pub(crate) clock: crate::compat::WallClock,
    pub lock: Arc<tokio::sync::Mutex<()>>,
    cached_current: Arc<std::sync::Mutex<CachedCurrent>>,
}
fn conflict() -> Error {
    Error::new(409, "设置已被其他窗口修改，请刷新后重试")
}
impl ConfigService {
    pub fn new(settings: Arc<Settings>, bark: Bark, queries: Queries) -> Self {
        Self {
            oauth: Store::new(settings.oauth_path.clone(), json!({}), valid_object),
            bark_store: Store::new(settings.bark_path.clone(), json!({}), valid_object),
            state: queries.oauth.clone(),
            settings,
            bark,
            queries,
            clock: Arc::new(chrono::Utc::now),
            lock: Arc::new(tokio::sync::Mutex::new(())),
            cached_current: Arc::new(std::sync::Mutex::new(None)),
        }
    }
    fn oauth_values(&self, raw: &Value) -> Result<Value> {
        self.effective(raw).map(|(value, _)| value)
    }
    fn effective(&self, raw: &Value) -> Result<(Value, Concurrency)> {
        let mut values: Value = OAUTH_FIELDS
            .iter()
            .filter_map(|&key| {
                raw.get(key)
                    .or_else(|| self.settings.oauth.get(key))
                    .map(|value| (key.to_owned(), value.clone()))
            })
            .collect();
        if values["oauth_early_reset_enabled"].is_null() {
            values["oauth_early_reset_enabled"] = false.into();
        }
        if values["oauth_early_reset_interval_seconds"].is_null() {
            values["oauth_early_reset_interval_seconds"] = 60.into();
        }
        values["model_detection_model_id"] =
            crate::settings::detection_model(&values["model_detection_model_id"])
                .map_err(|_| Error::new(503, "自动检测模型配置无效"))?
                .into();
        values["model_detection_platforms"] =
            crate::settings::detection_platforms(&values["model_detection_platforms"])?;
        let retry = crate::recovery_rules::Policy::config(&values)?;
        values["connection_test_retry_interval_seconds"] = retry.interval_seconds.into();
        values["connection_test_max_retries"] = retry.max_retries.into();
        let limits = Concurrency::read(&mut values, 503)?;
        Ok((values, limits))
    }
    pub(crate) fn current_shared(&self) -> Result<Arc<Value>> {
        self.current_with_limits().map(|(v, _)| v)
    }
    pub fn concurrency(&self) -> Result<Concurrency> {
        self.current_with_limits().map(|(_, limits)| limits)
    }
    pub(crate) fn current_with_limits(&self) -> Result<(Arc<Value>, Concurrency)> {
        let (rev, raw) = self.oauth.read_shared_versioned()?;
        if let Some((cached_rev, value, limits)) = self
            .cached_current
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            if *cached_rev == rev {
                return Ok((value.clone(), *limits));
            }
        }
        let (values, limits) = self.effective(&raw)?;
        let computed = Arc::new(values);
        *self
            .cached_current
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some((rev, computed.clone(), limits));
        Ok((computed, limits))
    }
    pub fn current(&self) -> Result<Value> {
        Ok((*self.current_shared()?).clone())
    }
    pub fn snapshot(&self, section: Option<&str>) -> Result<Value> {
        let raw = if section.is_none_or(|s| s == "oauth") {
            self.oauth.read_shared()?
        } else {
            Arc::new(json!({}))
        };
        let oauth = if section.is_none_or(|s| s == "oauth") {
            self.oauth_values(&raw)?
        } else {
            json!({})
        };
        let bark_raw = if section.is_none_or(|s| s == "bark") {
            // Optional Bark config can be invalid while the service keeps
            // displaying its disabled/invalid status. Transactions still use
            // the strict store and cannot overwrite unreadable state.
            self.bark_store
                .read_shared()
                .unwrap_or_else(|_| Arc::new(json!({})))
        } else {
            Arc::new(json!({}))
        };
        let bark = if section.is_none_or(|s| s == "bark") {
            self.bark.panel_with_raw(&bark_raw)
        } else {
            json!({})
        };
        let mut result = json!({"oauth":oauth,"bark":bark});
        result["oauth"]["revision"] = config_revision(&json!([result["oauth"], *raw])).into();
        result["bark"]["revision"] = config_revision(&json!([result["bark"], *bark_raw])).into();
        Ok(result)
    }
    pub async fn reconcile(&self, rows: &[Value]) -> Result<bool> {
        let _guard = self.lock.lock().await;
        let eligible = recovery_rules::eligible_ids(rows);
        let before = self.oauth.read_shared()?;
        let (connection, models) =
            if before.get(CONNECTION_IDS).is_some() || before.get(MODEL_IDS).is_some() {
                (
                    recovery_rules::account_ids(before.get(CONNECTION_IDS).unwrap_or(&json!([])))?,
                    recovery_rules::account_ids(before.get(MODEL_IDS).unwrap_or(&json!([])))?,
                )
            } else {
                (eligible.clone(), BTreeSet::new())
            };
        if !connection.is_disjoint(&models) {
            return Err(Error::new(503, "两类恢复账号不能重复"));
        }
        let seen = if let Some(v) = before.get(SEEN_IDS) {
            recovery_rules::account_ids(v)?
        } else {
            eligible.clone()
        };
        let next_connection = connection
            .union(&eligible.difference(&seen).copied().collect())
            .copied()
            .filter(|id| !models.contains(id))
            .collect::<BTreeSet<_>>();
        let next_seen = seen
            .union(&eligible)
            .copied()
            .chain(connection.iter().copied())
            .chain(models.iter().copied())
            .collect::<BTreeSet<_>>();
        let next_connection_val = json!(next_connection);
        let next_models_val = json!(models);
        let next_seen_val = json!(next_seen);
        if before.get(CONNECTION_IDS) == Some(&next_connection_val)
            && before.get(MODEL_IDS) == Some(&next_models_val)
            && before.get(SEEN_IDS) == Some(&next_seen_val)
        {
            return Ok(false);
        }
        let mut next = (*before).clone();
        next[CONNECTION_IDS] = next_connection_val;
        next[MODEL_IDS] = next_models_val;
        next[SEEN_IDS] = next_seen_val;
        if next == *before {
            return Ok(false);
        }
        self.oauth.transaction(|raw| {
            if *raw != *before {
                return Err(conflict());
            }
            *raw = next;
            Ok(())
        })?;
        Ok(true)
    }
    pub async fn save(
        &self,
        section: &str,
        changes: &Value,
        user: &str,
        expected: Option<&str>,
    ) -> Result<Value> {
        let _guard = self.lock.lock().await;
        if !matches!(section, "oauth" | "bark") {
            return Err(Error::new(422, "未知设置分区"));
        }
        match section {
            "oauth" => {
                let raw = self.oauth.read_shared()?;
                let current_oauth = self.oauth_values(&raw)?;
                let revision = config_revision(&json!([current_oauth, *raw]));
                if expected.is_some_and(|v| v != revision) {
                    return Err(conflict());
                }
                let changes = changes.as_object().ok_or_else(Error::invalid)?;
                let stamp = datetime((self.clock)());
                if changes
                    .keys()
                    .any(|key| !OAUTH_FIELDS.contains(&key.as_str()))
                {
                    return Err(Error::new(422, "未知 OAuth 设置"));
                }
                let mut values = current_oauth.clone();
                for (key, value) in changes {
                    if key == "model_detection_platforms" {
                        if !value.is_object() {
                            return Err(Error::new(422, "检测源平台配置无效"));
                        }
                        values[key] = merge_json_objects(&values[key], value);
                    } else {
                        values[key] = value.clone();
                    }
                }
                for key in [
                    "oauth_recovery_monitor_enabled",
                    "oauth_daily_test_enabled",
                    "oauth_auto_reset_credit_enabled",
                    "oauth_early_reset_enabled",
                ] {
                    if !values[key].is_boolean() {
                        return Err(Error::new(422, "开关必须为布尔值"));
                    }
                }
                values["oauth_daily_test_time"] =
                    daily_time(&values["oauth_daily_test_time"])?.into();
                Concurrency::read(&mut values, 422)?;
                for (key, low, high) in [
                    ("connection_test_retry_interval_seconds", 1, 3600),
                    ("connection_test_max_retries", 0, 10),
                    ("oauth_early_reset_interval_seconds", 2, i64::MAX / 1000),
                ] {
                    if !values[key].is_i64()
                        || !integer(&values[key]).is_some_and(|v| (low..=high).contains(&v))
                    {
                        return Err(Error::new(422, format!("{key} 必须在 {low}–{high} 之间")));
                    }
                }
                values["model_detection_model_id"] =
                    crate::settings::detection_model(&values["model_detection_model_id"])?.into();
                values["model_detection_platforms"] =
                    crate::settings::detection_platforms(&values["model_detection_platforms"])?;
                let model = text(&values["oauth_recovery_test_model_id"])
                    .trim()
                    .to_owned();
                if model.is_empty() || model.chars().count() > 160 {
                    return Err(Error::new(422, "测活模型无效"));
                }
                values["oauth_recovery_test_model_id"] = model.into();
                for field in [CONNECTION_IDS, MODEL_IDS] {
                    let value = if values[field].is_null() {
                        json!([])
                    } else {
                        values[field].clone()
                    };
                    values[field] = json!(recovery_rules::account_ids(&value)?);
                }
                let connection = recovery_rules::account_ids(&values[CONNECTION_IDS])?;
                let models = recovery_rules::account_ids(&values[MODEL_IDS])?;
                if !connection.is_disjoint(&models) {
                    return Err(Error::new(422, "账号只能选择一种恢复验证方式"));
                }
                let selected = connection.union(&models).copied().collect::<BTreeSet<_>>();
                let selection_changed =
                    changes.contains_key(CONNECTION_IDS) || changes.contains_key(MODEL_IDS);
                let previous = current_oauth[CONNECTION_IDS]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .chain(current_oauth[MODEL_IDS].as_array().into_iter().flatten())
                    .filter_map(integer)
                    .collect::<BTreeSet<_>>();
                if selection_changed && !selected.is_empty() {
                    let eligible =
                        recovery_rules::eligible_ids(&self.queries.accounts_metadata().await?);
                    if selected
                        .difference(&previous)
                        .any(|id| !eligible.contains(id))
                    {
                        return Err(Error::new(422, "所选账号不属于可管理的 OpenAI OAuth 账号"));
                    }
                }
                let mut payload = (*raw).clone();
                payload
                    .as_object_mut()
                    .unwrap()
                    .extend(values.as_object().unwrap().clone());
                payload["updated_at"] = stamp.clone().into();
                payload["updated_by"] = user.into();
                if raw.get(SEEN_IDS).is_some() {
                    if expected.is_none()
                        && [CONNECTION_IDS, MODEL_IDS].iter().any(|field| {
                            values[field]
                                != current_oauth
                                    .get(*field)
                                    .filter(|v| !v.is_null())
                                    .cloned()
                                    .unwrap_or(json!([]))
                        })
                    {
                        return Err(Error::new(409, "修改恢复账号前请刷新设置并提交配置版本"));
                    }
                    payload[SEEN_IDS] = json!(recovery_rules::account_ids(&raw[SEEN_IDS])?
                        .union(&selected)
                        .copied()
                        .collect::<BTreeSet<_>>());
                }
                for field in [
                    "oauth_early_probe_interval_seconds",
                    "oauth_recovery_push_enabled",
                    "oauth_night_recovery_cooldown_enabled",
                    "oauth_usage_refresh_enabled",
                    "oauth_regular_refresh_interval_seconds",
                ] {
                    payload.as_object_mut().unwrap().shift_remove(field);
                }
                let affected = previous
                    .union(&selected)
                    .copied()
                    .filter(|id| {
                        recovery_rules::method(&current_oauth, *id)
                            != recovery_rules::method(&values, *id)
                    })
                    .collect::<Vec<_>>();
                self.oauth.transaction(|on_disk| {
                    if *on_disk != *raw {
                        return Err(conflict());
                    }
                    if selection_changed && !affected.is_empty() {
                        self.state.transaction(|state| {
                            for id in &affected {
                                let meta = &mut state["scheduler"][id.to_string()];
                                if !meta.is_object() {
                                    *meta = json!({});
                                }
                                meta["recovery_method_generation"] = json!(
                                    integer(&meta["recovery_method_generation"]).unwrap_or(0) + 1
                                );
                                if meta["recovery_intent"].is_object() {
                                    meta["recovery_intent"]["status"] = "cancelled".into();
                                    meta["recovery_intent"]["next_retry_at"] = "".into();
                                }
                            }
                            Ok(())
                        })?;
                    }
                    *on_disk = payload;
                    Ok(())
                })?;
                audit::write_at(
                    &self.settings.audit_path,
                    "oauth_config_update",
                    json!({"user":user,"fields":changes.keys().collect::<BTreeSet<_>>()}),
                    (self.clock)(),
                );
            }
            "bark" => {
                let current = self.snapshot(Some("bark"))?;
                if expected.is_some_and(|v| v != string(&current["bark"]["revision"])) {
                    return Err(conflict());
                }
                let changes = changes.as_object().ok_or_else(Error::invalid)?;
                let stamp = datetime((self.clock)());
                if changes
                    .keys()
                    .any(|key| !matches!(key.as_str(), "enabled" | "device_key" | "server_url"))
                {
                    return Err(Error::new(422, "未知 Bark 设置"));
                }
                let runtime = self.bark.runtime();
                let enabled = changes
                    .get("enabled")
                    .cloned()
                    .unwrap_or(json!(runtime.enabled));
                if !enabled.is_boolean() {
                    return Err(Error::new(422, "开关必须为布尔值"));
                }
                let key = changes
                    .get("device_key")
                    .filter(|v| crate::compat::truthy(v))
                    .map(text)
                    .unwrap_or_default();
                let key = if key.trim().is_empty() {
                    runtime.key
                } else {
                    key.trim().to_owned()
                };
                let url = changes
                    .get("server_url")
                    .filter(|v| crate::compat::truthy(v))
                    .map(text)
                    .unwrap_or_default();
                let url = if url.trim().is_empty() {
                    if runtime.url.is_empty() {
                        bark::DEFAULT_URL.to_owned()
                    } else {
                        runtime.url
                    }
                } else {
                    bark::normalize_url(url.trim())?
                };
                if enabled == true && key.is_empty() {
                    return Err(Error::new(422, "启用 Bark 前需要填写 Device Key"));
                }
                let payload = self.bark_store.transaction(|raw| {
                    let panel = self.bark.panel_with_raw(raw);
                    if expected.is_some_and(|v| v != config_revision(&json!([panel, raw]))) {
                        return Err(conflict());
                    }
                    raw["enabled"] = enabled;
                    raw["device_key"] = key.into();
                    raw["server_url"] = url.into();
                    raw["updated_at"] = stamp.into();
                    raw["updated_by"] = user.into();
                    Ok(raw.clone())
                })?;
                self.bark.configure(&payload, true);
                audit::write_at(
                    &self.settings.audit_path,
                    "bark_config_update",
                    json!({"user":user,"fields":changes.keys().collect::<BTreeSet<_>>()}),
                    (self.clock)(),
                );
            }
            _ => unreachable!("validated config section"),
        }
        Ok(self.snapshot(Some(section))?[section].clone())
    }
}

fn merge_json_objects(base: &Value, patch: &Value) -> Value {
    let mut base = base
        .as_object()
        .cloned()
        .map(Value::Object)
        .unwrap_or(json!({}));
    for (key, value) in patch.as_object().into_iter().flatten() {
        base[key] = if value.is_object() && base[key].is_object() {
            merge_json_objects(&base[key], value)
        } else {
            value.clone()
        };
    }
    base
}

#[cfg(test)]
mod merge_tests {
    use super::*;

    #[test]
    fn recursive_merge_replaces_arrays_and_preserves_explicit_null_and_false() {
        let base = json!({
            "nested": {"keep": 1, "replace": true, "clear": "old"},
            "items": ["a", "b"],
            "flag": true,
        });
        let patch = json!({
            "nested": {"replace": false, "clear": null, "added": "new"},
            "items": ["c"],
            "flag": false,
        });
        assert_eq!(
            merge_json_objects(&base, &patch),
            json!({
                "nested": {"keep": 1, "replace": false, "clear": null, "added": "new"},
                "items": ["c"],
                "flag": false,
            })
        );
        assert_eq!(
            merge_json_objects(&Value::Null, &json!({"k": 1})),
            json!({"k": 1})
        );
    }
}
