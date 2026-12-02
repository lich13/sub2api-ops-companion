use super::host::{read_frame_bytes, write_frame};
use crate::{
    compat::{sha256, string},
    error::{Error, Result},
};
use serde::Deserialize;
use serde_json::{json, value::RawValue, Value};
use std::{
    path::PathBuf,
    sync::Mutex,
    time::{Duration, Instant},
};
use tokio::net::UnixStream;

#[derive(Deserialize)]
struct IpcEnvelope {
    ok: bool,
    status: Option<u64>,
    detail: Option<Value>,
    value: Option<Box<RawValue>>,
}

fn splice_local_catalog(raw: &str) -> Vec<u8> {
    let suffix = format!(",\"catalog_sha256\":\"{}\"}}", super::CATALOG_SHA256);
    if let Some(prefix) = raw.strip_suffix(&suffix) {
        let catalog = super::CATALOG_JSON.as_bytes();
        let mut out = Vec::with_capacity(prefix.len() + 12 + catalog.len());
        out.extend_from_slice(prefix.as_bytes());
        out.extend_from_slice(br#","catalog":"#);
        out.extend_from_slice(catalog);
        out.push(b'}');
        out
    } else {
        raw.as_bytes().to_vec()
    }
}

pub struct Service {
    socket: Option<PathBuf>,
    owner: Mutex<Option<(String, Instant, bool)>>,
    apply_gate: tokio::sync::Mutex<()>,
}
impl Service {
    pub fn new() -> Self {
        Self {
            socket: std::env::var_os("SUB2API_CONFIG_SOCKET").map(PathBuf::from),
            owner: Mutex::new(None),
            apply_gate: tokio::sync::Mutex::new(()),
        }
    }
    pub fn owns_operation(&self, key: &str) -> bool {
        self.owner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|(k, t, _)| *k == sha256(key) && *t > Instant::now())
    }
    pub async fn request(
        &self,
        action: &str,
        target: &str,
        key: &str,
        payload: &Value,
    ) -> Result<Value> {
        let raw = self.request_raw_bytes(action, target, key, payload).await?;
        serde_json::from_slice(&raw).map_err(|_| Error::invalid())
    }
    pub(crate) async fn request_raw_bytes(
        &self,
        action: &str,
        target: &str,
        key: &str,
        payload: &Value,
    ) -> Result<Vec<u8>> {
        if action == "operation" {
            let owner = self.owner.lock().unwrap_or_else(|e| e.into_inner());
            match owner.as_ref() {
                Some((hash, deadline, _)) if *deadline > Instant::now() && *hash != sha256(key) => {
                    return Err(Error::new(403, "只有发起本次应用的管理员可以查询操作结果"))
                }
                None => return Ok(br#"{"status":"idle"}"#.to_vec()),
                Some((_, deadline, _)) if *deadline <= Instant::now() => {
                    return Ok(br#"{"status":"idle"}"#.to_vec())
                }
                _ => {}
            }
        }
        let Some(socket) = &self.socket else {
            return if action == "read" {
                Ok(serde_json::to_vec(&json!({
                    "available": false,
                    "editable": false,
                    "reason": "此服务尚未配置宿主机配置接口"
                }))
                .map_err(|_| Error::internal())?)
            } else {
                Err(Error::new(503, "宿主机配置接口不可用"))
            };
        };
        let _gate = if action == "apply" {
            Some(
                self.apply_gate
                    .try_lock()
                    .map_err(|_| Error::conflict("已有配置请求正在提交"))?,
            )
        } else {
            None
        };
        let (prior, preserve_active_prior) = if action == "apply" {
            let mut owner = self.owner.lock().unwrap_or_else(|e| e.into_inner());
            let active = owner
                .as_ref()
                .is_some_and(|(_, deadline, terminal)| !*terminal && *deadline > Instant::now());
            let saved = owner.clone();
            if !active {
                *owner = Some((
                    sha256(key),
                    Instant::now() + Duration::from_secs(900),
                    false,
                ));
            }
            (saved, active)
        } else {
            (None, false)
        };
        let mut sent = false;
        let call = async {
            let mut stream = UnixStream::connect(socket)
                .await
                .map_err(|_| Error::new(503, "无法连接宿主机配置接口"))?;
            let req = if action == "read" {
                json!({
                    "action": action,
                    "target": target,
                    "payload": payload,
                    "catalog_sha256": super::CATALOG_SHA256,
                })
            } else {
                json!({"action": action, "target": target, "payload": payload})
            };
            write_frame(&mut stream, &req).await?;
            sent = true;
            let frame = read_frame_bytes(&mut stream).await?;
            let envelope: IpcEnvelope =
                serde_json::from_slice(&frame).map_err(|_| Error::invalid())?;
            if !envelope.ok {
                if action == "apply" && !preserve_active_prior {
                    *self.owner.lock().unwrap_or_else(|e| e.into_inner()) = prior.clone();
                }
                return Err(Error::new(
                    envelope.status.unwrap_or(503) as u16,
                    envelope.detail.unwrap_or(Value::Null),
                ));
            }
            if action == "apply" && preserve_active_prior {
                *self.owner.lock().unwrap_or_else(|e| e.into_inner()) = Some((
                    sha256(key),
                    Instant::now() + Duration::from_secs(900),
                    false,
                ));
            }
            let raw_value = envelope.value.ok_or_else(Error::invalid)?;
            Ok(if action == "read" {
                splice_local_catalog(raw_value.get())
            } else {
                raw_value.get().as_bytes().to_vec()
            })
        };
        let outcome = tokio::time::timeout(Duration::from_secs(55), call)
            .await
            .map_err(|_| Error::new(504, "配置接口超时，请查询操作状态；未重放"));
        if action == "apply" && !preserve_active_prior && !sent {
            let failed_before_send = !matches!(&outcome, Ok(Ok(_)));
            if failed_before_send {
                *self.owner.lock().unwrap_or_else(|e| e.into_inner()) = prior;
            }
        }
        let raw_bytes = outcome??;
        if action == "operation" && self.owns_operation(key) {
            let value: Value = serde_json::from_slice(&raw_bytes).map_err(|_| Error::invalid())?;
            if !matches!(
                string(&value["status"]),
                "saving" | "restarting" | "restoring"
            ) {
                let mut owner = self.owner.lock().unwrap_or_else(|e| e.into_inner());
                if let Some((_, deadline, terminal)) = owner.as_mut() {
                    if !*terminal {
                        let elapsed = value["updated_at"]
                            .as_str()
                            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                            .map(|t| {
                                (chrono::Utc::now() - t.with_timezone(&chrono::Utc))
                                    .num_seconds()
                                    .max(0) as u64
                            })
                            .unwrap_or(0);
                        *deadline =
                            Instant::now() + Duration::from_secs(600u64.saturating_sub(elapsed));
                        *terminal = true;
                    }
                }
                if owner
                    .as_ref()
                    .is_some_and(|(_, deadline, _)| *deadline <= Instant::now())
                {
                    return Ok(br#"{"status":"idle"}"#.to_vec());
                }
            }
        }
        Ok(raw_bytes)
    }
}
impl Default for Service {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sub2api_config::host::read_frame;
    use tokio::net::UnixListener;

    #[tokio::test]
    async fn sub2api_config_operation_is_bound_to_owner_and_expires_after_completion() {
        let directory = tempfile::tempdir().unwrap();
        let socket = directory.path().join("control.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let service = Service {
            socket: Some(socket),
            owner: Mutex::new(Some((
                sha256("fixture-owner"),
                Instant::now() + Duration::from_secs(900),
                false,
            ))),
            apply_gate: tokio::sync::Mutex::new(()),
        };
        assert!(service.owns_operation("fixture-owner"));
        assert!(!service.owns_operation("fixture-other"));
        assert_eq!(
            service
                .request(
                    "operation",
                    "http://example.invalid",
                    "fixture-other",
                    &json!({})
                )
                .await
                .unwrap_err()
                .status
                .as_u16(),
            403
        );
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            read_frame(&mut stream).await.unwrap();
            write_frame(&mut stream,&json!({"ok":true,"value":{"status":"succeeded","updated_at":(chrono::Utc::now()-chrono::Duration::minutes(11)).to_rfc3339()}})).await.unwrap();
        });
        assert_eq!(
            service
                .request(
                    "operation",
                    "http://example.invalid",
                    "fixture-owner",
                    &json!({})
                )
                .await
                .unwrap()["status"],
            "idle"
        );
        assert!(!service.owns_operation("fixture-owner"));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn sub2api_config_rejected_apply_preserves_previous_owner() {
        let directory = tempfile::tempdir().unwrap();
        let socket = directory.path().join("control.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let service = Service {
            socket: Some(socket),
            owner: Mutex::new(Some((
                sha256("fixture-owner"),
                Instant::now() + Duration::from_secs(900),
                false,
            ))),
            apply_gate: tokio::sync::Mutex::new(()),
        };
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            read_frame(&mut stream).await.unwrap();
            write_frame(
                &mut stream,
                &json!({"ok":false,"status":409,"detail":"fixture conflict"}),
            )
            .await
            .unwrap();
        });
        assert!(service
            .request(
                "apply",
                "http://example.invalid",
                "fixture-other",
                &json!({})
            )
            .await
            .is_err());
        assert!(service.owns_operation("fixture-owner"));
        assert!(!service.owns_operation("fixture-other"));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn sub2api_config_failed_socket_connect_preserves_active_owner() {
        let directory = tempfile::tempdir().unwrap();
        let missing_socket = directory.path().join("missing-control.sock");
        let service = Service {
            socket: Some(missing_socket),
            owner: Mutex::new(Some((
                sha256("fixture-owner"),
                Instant::now() + Duration::from_secs(900),
                false,
            ))),
            apply_gate: tokio::sync::Mutex::new(()),
        };
        assert_eq!(
            service
                .request(
                    "apply",
                    "http://example.invalid",
                    "fixture-other",
                    &json!({})
                )
                .await
                .unwrap_err()
                .status
                .as_u16(),
            503
        );
        assert!(service.owns_operation("fixture-owner"));
        assert!(!service.owns_operation("fixture-other"));
    }

    #[test]
    fn splice_local_catalog_reconstructs_full_catalog_without_dom_roundtrip() {
        let compact = format!(
            "{{\"available\":true,\"unknown\":[],\"catalog_sha256\":\"{}\"}}",
            super::super::CATALOG_SHA256
        );
        let spliced = super::splice_local_catalog(&compact);
        let parsed: Value = serde_json::from_slice(&spliced).unwrap();
        assert_eq!(parsed["available"], true);
        assert!(parsed.get("catalog_sha256").is_none());
        assert_eq!(parsed["catalog"], *super::super::CATALOG);
    }
}
