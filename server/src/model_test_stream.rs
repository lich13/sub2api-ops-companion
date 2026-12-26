use crate::compat::{integer, string, truthy};
use futures_util::{future::BoxFuture, StreamExt};
use regex::Regex;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    sync::{Arc, LazyLock},
    time::{Duration, Instant},
};

static THOUGHT_TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)<\s*(/?)\s*(think|thinking|reasoning|analysis|seed:think)\s*>").unwrap()
});
pub const MAX_TEXT: usize = 32 * 1024;
const MAX_FRAME: usize = 256 * 1024;
#[derive(Debug, Clone)]
pub struct Failure {
    pub code: &'static str,
    pub retryable: bool,
    pub uncertain: bool,
}
impl Failure {
    pub fn new(code: &'static str, retryable: bool) -> Self {
        Self {
            code,
            retryable,
            uncertain: matches!(
                code,
                "network_error"
                    | "incomplete_stream"
                    | "invalid_stream"
                    | "output_limit"
                    | "timeout"
                    | "protocol_mismatch"
            ),
        }
    }
}
pub type TransportResult<T> = std::result::Result<T, Failure>;
pub fn failure(status: u16, payload: &Value) -> Failure {
    let text = payload
        .get("error")
        .filter(|v| truthy(v))
        .unwrap_or(payload)
        .to_string()
        .to_lowercase();
    if text.contains("this account only allows codex official clients") {
        return Failure::new("client_restricted", false);
    }
    if matches!(status, 401..=403)
        || [
            "unauthorized",
            "invalid_api_key",
            "invalid api key",
            "authentication_error",
            "insufficient_quota",
            "billing",
            "token_expired",
        ]
        .iter()
        .any(|v| text.contains(v))
    {
        return Failure::new("auth_or_quota", false);
    }
    if status == 429
        || [
            "rate_limit",
            "usage_limit",
            "quota_exceeded",
            "concurrency limit exceeded",
            "concurrency_limit_exceeded",
        ]
        .iter()
        .any(|v| text.contains(v))
    {
        return Failure::new("rate_limited", false);
    }
    if matches!(status, 400 | 404 | 422)
        || ["model_not_found", "invalid_request", "invalid_parameter"]
            .iter()
            .any(|v| text.contains(v))
    {
        return Failure::new("invalid_model_or_request", false);
    }
    Failure::new("upstream_error", true)
}
pub fn isolated_answer(text: &str) -> String {
    if !text.contains('<') {
        return text.to_owned();
    }
    let mut stack = vec![];
    let mut parts = String::new();
    let mut cursor = 0;
    for capture in THOUGHT_TAG.captures_iter(text) {
        let whole = capture.get(0).unwrap();
        if stack.is_empty() {
            parts.push_str(&text[cursor..whole.start()]);
        }
        let tag = capture[2].to_lowercase();
        if &capture[1] == "/" {
            if stack.last() == Some(&tag) {
                stack.pop();
            }
        } else {
            stack.push(tag);
        }
        cursor = whole.end();
    }
    if stack.is_empty() {
        let mut tail = &text[cursor..];
        if let Some(start) = tail.rfind('<') {
            if !tail[start..].contains('>') {
                tail = &tail[..start];
            }
        }
        parts.push_str(tail);
    }
    parts
}
#[derive(Clone)]
pub struct Collector {
    wait_usage: bool,
    input_tokens: Option<i64>,
    cache_read: i64,
    cache_creation: i64,
    parts: BTreeMap<(i64, i64), String>,
    channels: BTreeMap<(i64, i64), bool>,
    total_bytes: usize,
    pub completed: bool,
    pub returned_model: Option<String>,
    pub recognized: bool,
    pub protocol: Option<&'static str>,
    pub end_reason: String,
    pub metadata: Value,
}
impl Default for Collector {
    fn default() -> Self {
        Self::new()
    }
}
impl Collector {
    pub fn new() -> Self {
        Self {
            wait_usage: false,
            input_tokens: None,
            cache_read: 0,
            cache_creation: 0,
            parts: BTreeMap::new(),
            channels: BTreeMap::new(),
            total_bytes: 0,
            completed: false,
            returned_model: None,
            recognized: false,
            protocol: None,
            end_reason: String::new(),
            metadata: json!({}),
        }
    }
    fn has_visible_answer(&self) -> bool {
        !isolated_answer(&self.text()).is_empty()
    }
    pub fn text(&self) -> String {
        self.parts
            .iter()
            .filter(|(key, _)| !self.channels.get(key).copied().unwrap_or(false))
            .map(|(_, value)| value.as_str())
            .collect()
    }
    fn response_metadata(&mut self, response: &Value) {
        if matches!(
            string(&response["status"]),
            "completed" | "incomplete" | "failed" | "in_progress" | "queued" | "cancelled"
        ) {
            self.metadata["provider_status"] = response["status"].clone();
        }
        let usage = &response["usage"];
        if self.protocol == Some("messages") {
            let valid = |v: &Value| v.as_i64().filter(|n| (0..=1_000_000_000_000).contains(n));
            if let Some(n) = valid(&usage["input_tokens"]) {
                self.input_tokens = Some(n);
            }
            if let Some(n) = valid(&usage["cache_read_input_tokens"]) {
                self.cache_read = n;
            }
            if let Some(n) = valid(&usage["cache_creation_input_tokens"]) {
                self.cache_creation = n;
            }
        }
        let details = usage
            .get("output_tokens_details")
            .or_else(|| usage.get("completion_tokens_details"))
            .unwrap_or(&Value::Null);
        for (key, value) in [
            (
                "input_tokens",
                usage
                    .get("input_tokens")
                    .or_else(|| usage.get("prompt_tokens")),
            ),
            (
                "output_tokens",
                usage
                    .get("output_tokens")
                    .or_else(|| usage.get("completion_tokens")),
            ),
            ("reasoning_tokens", details.get("reasoning_tokens")),
        ] {
            if let Some(value) = value.filter(|v| {
                v.as_i64()
                    .is_some_and(|n| (0..=1_000_000_000_000).contains(&n))
            }) {
                self.metadata[key] = value.clone();
            }
        }
        if self.protocol == Some("messages") {
            if let Some(input) = self.input_tokens {
                self.metadata["input_tokens"] =
                    json!(input + self.cache_read + self.cache_creation);
            }
        }
    }
    fn incomplete(&mut self, response: &Value) -> TransportResult<()> {
        let reason = string(&response["incomplete_details"]["reason"]);
        if matches!(
            reason,
            "max_output_tokens" | "max_tokens" | "content_filter"
        ) {
            self.response_output(response)?;
            self.completed = true;
            self.end_reason = reason.into();
            self.metadata["incomplete_reason"] = reason.into();
            Ok(())
        } else {
            self.metadata["incomplete_reason"] = "unknown".into();
            Err(Failure::new("incomplete_response", false))
        }
    }
    pub fn update(
        &mut self,
        key: (i64, i64),
        value: &Value,
        snapshot: bool,
        reasoning: bool,
    ) -> TransportResult<()> {
        let Some(value) = value.as_str() else {
            return Ok(());
        };
        let old_len = self.parts.get(&key).map_or(0, String::len);
        let new_len = if snapshot {
            value.len()
        } else {
            old_len + value.len()
        };
        let next_total = self.total_bytes - old_len + new_len;
        if next_total > MAX_TEXT {
            return Err(Failure::new("output_limit", true));
        }
        let entry = self.parts.entry(key).or_default();
        if snapshot {
            entry.clear();
        }
        entry.push_str(value);
        self.total_bytes = next_total;
        self.channels.insert(key, reasoning);
        Ok(())
    }
    fn response_output(&mut self, response: &Value) -> TransportResult<()> {
        if let Some(model) = response["model"].as_str() {
            self.returned_model = Some(model.chars().take(200).collect());
        }
        for (i, item) in response["output"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            if !item.is_object() {
                continue;
            }
            let reasoning = item["type"] == "reasoning"
                || !matches!(item.get("phase"), None | Some(Value::Null))
                    && !matches!(string(&item["phase"]), "final" | "final_answer");
            for (j, content) in item["content"].as_array().into_iter().flatten().enumerate() {
                if matches!(string(&content["type"]), "output_text" | "text") {
                    self.update((i as i64, j as i64), &content["text"], true, reasoning)?;
                }
            }
            for (j, content) in item["summary"].as_array().into_iter().flatten().enumerate() {
                if content.is_object() {
                    self.update((i as i64, 1000 + j as i64), &content["text"], true, true)?;
                }
            }
        }
        if response["output_text"].is_string() && !truthy(&response["output"]) {
            self.update((0, 0), &response["output_text"], true, false)?;
        }
        Ok(())
    }
    pub fn accept(&mut self, event: &Value, event_name: &str, whole: bool) -> TransportResult<()> {
        if !event.is_object() {
            return Err(Failure::new("protocol_mismatch", false));
        }
        let kind = event
            .get("type")
            .filter(|v| truthy(v))
            .map(|v| v.as_str())
            .unwrap_or(Some(event_name))
            .ok_or_else(|| Failure::new("protocol_mismatch", false))?;
        let empty = json!({});
        let response = event
            .get("response")
            .filter(|v| truthy(v))
            .unwrap_or(&empty);
        if !response.is_object() {
            return Err(Failure::new("protocol_mismatch", false));
        }
        if matches!(
            kind,
            "message"
                | "message_start"
                | "message_delta"
                | "message_stop"
                | "content_block_start"
                | "content_block_delta"
                | "content_block_stop"
        ) {
            self.protocol = Some("messages");
            self.recognized = true;
        }
        if kind == "message_start" {
            self.response_metadata(&event["message"]);
        }
        self.response_metadata(if truthy(response) { response } else { event });
        if truthy(&event["error"])
            || truthy(&response["error"])
            || matches!(kind, "error" | "response.failed")
        {
            return Err(failure(0, if truthy(response) { response } else { event }));
        }
        if self.protocol == Some("messages") {
            let message = if kind == "message_start" {
                &event["message"]
            } else {
                event
            };
            if let Some(model) = message["model"].as_str() {
                self.returned_model = Some(model.chars().take(200).collect());
            }
            if whole && kind == "message" {
                for (i, block) in event["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .enumerate()
                {
                    let reasoning = block["type"] != "text";
                    self.update(
                        (i as i64, 0),
                        if reasoning {
                            &block["thinking"]
                        } else {
                            &block["text"]
                        },
                        true,
                        reasoning,
                    )?;
                }
                self.completed = !event["stop_reason"].is_null();
                self.end_reason = string(&event["stop_reason"]).into();
            } else if kind == "content_block_start" {
                let i = event["index"].as_i64().unwrap_or(0);
                let block = &event["content_block"];
                let reasoning = block["type"] != "text";
                self.update(
                    (i, 0),
                    if reasoning {
                        &block["thinking"]
                    } else {
                        &block["text"]
                    },
                    true,
                    reasoning,
                )?;
                self.channels.insert((i, 0), reasoning);
            } else if kind == "content_block_delta" {
                let i = event["index"].as_i64().unwrap_or(0);
                let delta = &event["delta"];
                let reasoning = delta["type"] != "text_delta"
                    || self.channels.get(&(i, 0)).copied().unwrap_or(false);
                self.update(
                    (i, 0),
                    if reasoning {
                        &delta["thinking"]
                    } else {
                        &delta["text"]
                    },
                    false,
                    reasoning,
                )?;
            } else if kind == "message_delta" {
                if let Some(reason) = event["delta"]["stop_reason"].as_str() {
                    self.end_reason = reason.chars().take(40).collect();
                }
            } else if kind == "message_stop" {
                self.completed = true;
                if self.end_reason.is_empty() {
                    self.end_reason = "message_stop".into();
                }
            }
            return Ok(());
        }
        if kind == "response.incomplete" {
            self.recognized = true;
            self.protocol = Some("responses");
            return self.incomplete(response);
        }
        if event.get("choices").is_some() {
            self.recognized = true;
            self.protocol = Some("chat_completions");
            if let Some(model) = event["model"].as_str() {
                self.returned_model = Some(model.chars().take(200).collect());
            }
            for choice in event["choices"].as_array().into_iter().flatten() {
                if !choice.is_object()
                    || integer(choice.get("index").unwrap_or(&json!(0))) != Some(0)
                {
                    continue;
                }
                let message = &choice[if whole { "message" } else { "delta" }];
                self.update((0, 0), &message["content"], whole, false)?;
                self.update(
                    (0, 1000),
                    message
                        .get("reasoning_content")
                        .unwrap_or(&message["reasoning"]),
                    whole,
                    true,
                )?;
                if !choice["finish_reason"].is_null() {
                    // Usage follows the finish reason in its own chunk.
                    self.completed = !self.wait_usage || whole;
                    self.end_reason = crate::compat::text(&choice["finish_reason"])
                        .chars()
                        .take(40)
                        .collect();
                }
            }
            return Ok(());
        }
        if whole
            && (event.get("output").is_some()
                || event.get("output_text").is_some()
                || event["object"] == "response")
        {
            self.recognized = true;
            self.protocol = Some("responses");
            if event["status"] == "failed" {
                return Err(failure(0, event));
            }
            if event["status"] == "incomplete" {
                return self.incomplete(event);
            }
            if event["status"] != "completed" {
                return Err(Failure::new("incomplete_stream", true));
            }
            self.response_output(event)?;
            self.completed = true;
            self.end_reason = "completed".into();
            return Ok(());
        }
        if kind.starts_with("response.") || kind.starts_with("reasoning.") {
            self.recognized = true;
            self.protocol = Some("responses");
        }
        let index = event
            .get("output_index")
            .map(|v| v.as_i64())
            .unwrap_or(Some(0))
            .ok_or_else(|| Failure::new("protocol_mismatch", false))?;
        let part = event
            .get("content_index")
            .map(|v| v.as_i64())
            .unwrap_or(Some(0))
            .ok_or_else(|| Failure::new("protocol_mismatch", false))?;
        let summary = event
            .get("summary_index")
            .map(|v| v.as_i64())
            .unwrap_or(Some(0))
            .ok_or_else(|| Failure::new("protocol_mismatch", false))?;
        if kind == "response.output_item.done" {
            for (j, content) in event["item"]["content"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
            {
                if matches!(string(&content["type"]), "output_text" | "text") {
                    self.update(
                        (index, j as i64),
                        &content["text"],
                        true,
                        self.channels.get(&(index, 0)).copied().unwrap_or(false),
                    )?;
                }
            }
        }
        if kind == "response.output_item.added" {
            let item = &event["item"];
            self.channels.insert(
                (index, 0),
                item["type"] == "reasoning"
                    || !item["phase"].is_null()
                        && !matches!(string(&item["phase"]), "final" | "final_answer"),
            );
        }
        if kind.starts_with("response.output_text.")
            && ["delta", "done", "snapshot"]
                .iter()
                .any(|suffix| kind.ends_with(suffix))
        {
            self.update(
                (index, part),
                event.get("delta").unwrap_or(&event["text"]),
                !kind.ends_with("delta"),
                self.channels.get(&(index, 0)).copied().unwrap_or(false),
            )?;
        } else if kind.contains("reasoning") && (kind.ends_with("delta") || kind.ends_with("done"))
        {
            self.update(
                (index, 1000 + summary),
                event.get("delta").unwrap_or(&event["text"]),
                kind.ends_with("done"),
                true,
            )?;
        }
        if kind == "response.completed" {
            if response["status"] == "incomplete" {
                return self.incomplete(response);
            }
            if !response["status"].is_null() && response["status"] != "completed" {
                return Err(Failure::new("incomplete_stream", true));
            }
            self.response_output(response)?;
            self.completed = true;
            self.end_reason = "completed".into();
        }
        Ok(())
    }
}
#[derive(Clone)]
pub struct Target {
    pub platform: String,
    pub url: String,
    pub headers: reqwest::header::HeaderMap,
    pub proxy: Option<String>,
    pub model: String,
    pub oauth: bool,
    pub protocol: String,
}
pub(crate) fn pooled_client(proxy: Option<&str>) -> TransportResult<reqwest::Client> {
    const MAX_POOLED_PROXY_CLIENTS: usize = 32;
    static PROXY_CLIENTS: std::sync::LazyLock<
        std::sync::Mutex<std::collections::VecDeque<(String, reqwest::Client)>>,
    > = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::VecDeque::new()));

    if let Some(proxy) = proxy {
        if let Ok(mut pool) = PROXY_CLIENTS.lock() {
            if let Some(pos) = pool.iter().position(|(k, _)| k == proxy) {
                let entry = pool.remove(pos).unwrap();
                let client = entry.1.clone();
                pool.push_back(entry);
                return Ok(client);
            }
        }
        let built = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .tcp_nodelay(true)
            .connect_timeout(Duration::from_secs(10))
            .proxy(reqwest::Proxy::all(proxy).map_err(|_| Failure::new("network_error", false))?)
            .build()
            .map_err(|_| Failure::new("network_error", false))?;
        if let Ok(mut pool) = PROXY_CLIENTS.lock() {
            if !pool.iter().any(|(k, _)| k == proxy) {
                if pool.len() >= MAX_POOLED_PROXY_CLIENTS {
                    pool.pop_front();
                }
                pool.push_back((proxy.to_owned(), built.clone()));
            }
        }
        return Ok(built);
    }
    static NO_PROXY_CLIENT: std::sync::LazyLock<Option<reqwest::Client>> =
        std::sync::LazyLock::new(|| {
            reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .tcp_nodelay(true)
                .connect_timeout(Duration::from_secs(10))
                .build()
                .ok()
        });
    match NO_PROXY_CLIENT.as_ref() {
        Some(shared) => Ok(shared.clone()),
        None => reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .tcp_nodelay(true)
            .connect_timeout(Duration::from_secs(10))
            .build()
            .map_err(|_| Failure::new("network_error", false)),
    }
}

impl Target {
    pub fn client(&self) -> TransportResult<reqwest::Client> {
        pooled_client(self.proxy.as_deref())
    }
    pub fn payload(&self, prompt: &str) -> Value {
        let messages = json!([{"role":"user","content":prompt}]);
        match self.protocol.as_str() {
            "messages" => {
                json!({"model":self.model,"messages":messages,"max_tokens":8192,"stream":true})
            }
            "chat_completions" => {
                json!({"model":self.model,"messages":messages,"stream":true,"stream_options":{"include_usage":true}})
            }
            // The ChatGPT Codex endpoint rejects a request without instructions.
            _ if self.oauth => {
                json!({"model":self.model,"input":[{"role":"user","content":[{"type":"input_text","text":prompt}]}],"instructions":"You are a helpful assistant.","stream":true,"store":false})
            }
            _ => json!({"model":self.model,"input":messages,"stream":true,"store":false}),
        }
    }
}
/// Told the request ID the upstream gave a request, which its charge is logged under.
pub type RequestSeen<'a> = &'a (dyn Fn(&str) + Send + Sync);
pub type Progress =
    Arc<dyn Fn(Value) -> BoxFuture<'static, crate::error::Result<()>> + Send + Sync>;
async fn received(
    collector: &mut Collector,
    diag: &mut Value,
    event: &Value,
    name: &str,
    whole: bool,
    started: Instant,
    callback: &Option<Progress>,
) -> TransportResult<()> {
    diag["events"] = json!(integer(&diag["events"]).unwrap_or(0) + 1);
    let event_type =
        event["type"]
            .as_str()
            .filter(|v| !v.is_empty())
            .unwrap_or(if !name.is_empty() {
                name
            } else if event.get("choices").is_some() {
                "chat.completion"
            } else if whole {
                "response"
            } else {
                "unknown"
            });
    let event_type = if !event_type.is_empty()
        && event_type.len() <= 80
        && event_type
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
    {
        event_type
    } else {
        "unknown"
    };
    let event_type = crate::security::clean(&json!(event_type), 80);
    if diag.get("first_event_type").is_none() {
        diag["first_event_type"] = event_type.clone().into();
        diag["first_event_ms"] = json!(started.elapsed().as_millis());
    }
    diag["last_event_type"] = event_type.into();
    let result = collector.accept(event, name, whole);
    diag.as_object_mut()
        .unwrap()
        .extend(collector.metadata.as_object().unwrap().clone());
    diag["response_protocol"] = json!(collector.protocol);
    result?;
    if diag.get("ttft_ms").is_none() && collector.has_visible_answer() {
        diag["ttft_ms"] = json!(started.elapsed().as_millis());
        if let Some(callback) = callback {
            callback(json!({"ttft_ms":diag["ttft_ms"],"diagnostics":diag}))
                .await
                .map_err(|_| Failure::new("internal_error", false))?;
        }
    }
    Ok(())
}
async fn frame(
    lines: &[Vec<u8>],
    collector: &mut Collector,
    diag: &mut Value,
    started: Instant,
    callback: &Option<Progress>,
) -> TransportResult<()> {
    let mut name = String::new();
    let mut data = vec![];
    for line in lines {
        if let Some(value) = line.strip_prefix(b"event:") {
            name = String::from_utf8_lossy(value).trim().into();
        } else if let Some(value) = line.strip_prefix(b"data:") {
            data.push(
                value
                    .iter()
                    .copied()
                    .skip_while(|b| *b == b' ')
                    .collect::<Vec<_>>(),
            );
        }
    }
    if data.is_empty() {
        return Ok(());
    }
    let raw = data.join(&b'\n');
    let raw = raw.trim_ascii();
    if raw == b"[DONE]" {
        if collector.protocol == Some("chat_completions")
            && (collector.wait_usage || !collector.text().is_empty())
        {
            collector.completed = true;
            collector.end_reason = "done".into();
        }
        return Ok(());
    }
    let event: Value =
        serde_json::from_slice(raw).map_err(|_| Failure::new("invalid_stream", true))?;
    received(collector, diag, &event, &name, false, started, callback).await
}
pub async fn execute(
    target: &Target,
    prompt: &str,
    client: &reqwest::Client,
    seen: RequestSeen<'_>,
    callback: Option<Progress>,
    diag: &mut Value,
) -> TransportResult<(String, Option<String>)> {
    execute_request(
        target,
        &target.payload(prompt),
        client,
        seen,
        callback,
        diag,
        false,
    )
    .await
}

/// Input tokens of a prompt whose answer does not matter.
pub async fn execute_probe(
    target: &Target,
    prompt: &str,
    client: &reqwest::Client,
    seen: RequestSeen<'_>,
    diag: &mut Value,
) -> TransportResult<i64> {
    let mut payload = target.payload(prompt);
    if target.protocol == "messages" {
        payload["max_tokens"] = 16.into();
    }
    execute_request(target, &payload, client, seen, None, diag, true).await?;
    integer(&diag["input_tokens"]).ok_or_else(|| Failure::new("no_usage", false))
}

async fn execute_request(
    target: &Target,
    payload: &Value,
    client: &reqwest::Client,
    seen: RequestSeen<'_>,
    callback: Option<Progress>,
    diag: &mut Value,
    wait_usage: bool,
) -> TransportResult<(String, Option<String>)> {
    let started = Instant::now();
    let mut collector = Collector::new();
    collector.wait_usage = wait_usage;
    *diag = json!({"protocol":target.protocol,"bytes":0,"events":0});
    if let Some(limit) = payload.get("max_tokens") {
        diag["max_output_tokens"] = limit.clone();
    }
    let result = async {
        let response = client
            .post(&target.url)
            .headers(target.headers.clone())
            .json(payload)
            .send()
            .await
            .map_err(|_| Failure::new("network_error", true))?;
        let status = response.status().as_u16();
        diag["http_status"] = status.into();
        if let Some(id) = ["x-oneapi-request-id", "x-request-id"]
            .iter()
            .filter_map(|name| response.headers().get(*name)?.to_str().ok())
            .find(|id| (1..=128).contains(&id.trim().len()))
        {
            seen(id.trim());
        }
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .chars()
            .take(80)
            .collect::<String>();
        diag["content_type"] = crate::security::clean(&json!(content_type), 80).into();
        diag["headers_ms"] = json!(started.elapsed().as_millis());
        if let Some(callback) = &callback {
            callback(json!({"status":"receiving","diagnostics":diag}))
                .await
                .map_err(|_| Failure::new("internal_error", false))?;
        }
        let mut chunks = response.bytes_stream();
        if status != 200 {
            let mut raw = vec![];
            // An interrupted body still leaves the status to go by.
            while let Some(Ok(chunk)) = chunks.next().await {
                raw.extend(chunk.iter().take(MAX_TEXT - raw.len()));
                if raw.len() >= MAX_TEXT {
                    break;
                }
            }
            return Err(failure(
                status,
                &serde_json::from_slice(&raw)
                    .unwrap_or_else(|_| json!({"error":String::from_utf8_lossy(&raw)})),
            ));
        }
        let mut buffer = vec![];
        let mut lines = vec![];
        let mut frame_size = 0;
        let mut mode = None;
        while let Some(chunk) = chunks.next().await {
            let chunk = chunk.map_err(|_| Failure::new("network_error", true))?;
            diag["bytes"] = json!(integer(&diag["bytes"]).unwrap_or(0) + chunk.len() as i64);
            buffer.extend_from_slice(&chunk);
            if mode.is_none() && !buffer.trim_ascii().is_empty() {
                mode = Some(buffer.trim_ascii_start().starts_with(b"{"));
            }
            if mode == Some(true) {
                if buffer.len() > MAX_FRAME {
                    return Err(Failure::new("output_limit", true));
                }
                continue;
            }
            let mut cursor = 0;
            while let Some(rel) = buffer[cursor..].iter().position(|v| *v == b'\n') {
                let end = cursor + rel;
                let mut line_end = end;
                if line_end > cursor && buffer[line_end - 1] == b'\r' {
                    line_end -= 1;
                }
                let line = buffer[cursor..line_end].to_vec();
                cursor = end + 1;
                frame_size += line.len();
                if frame_size > MAX_FRAME {
                    return Err(Failure::new("output_limit", true));
                }
                if line.is_empty() {
                    frame(&lines, &mut collector, diag, started, &callback).await?;
                    lines.clear();
                    frame_size = 0;
                    if collector.completed {
                        return Ok((collector.text(), collector.returned_model.clone()));
                    }
                } else {
                    lines.push(line);
                }
            }
            if cursor > 0 {
                buffer.drain(..cursor);
            }
            if buffer.len() + frame_size > MAX_FRAME {
                return Err(Failure::new("output_limit", true));
            }
        }
        if mode == Some(true) {
            let event = serde_json::from_slice(&buffer)
                .map_err(|_| Failure::new("invalid_stream", true))?;
            received(&mut collector, diag, &event, "", true, started, &callback).await?;
        } else {
            if !buffer.is_empty() {
                if buffer.last() == Some(&b'\r') {
                    buffer.pop();
                }
                lines.push(buffer);
            }
            frame(&lines, &mut collector, diag, started, &callback).await?;
        }
        if collector.completed {
            Ok((collector.text(), collector.returned_model.clone()))
        } else {
            Err(Failure::new(
                if collector.recognized {
                    "incomplete_stream"
                } else {
                    "protocol_mismatch"
                },
                collector.recognized,
            ))
        }
    }
    .await;
    diag["duration_ms"] = json!(started.elapsed().as_millis());
    diag["end_reason"] = match &result {
        Ok(_) => collector.end_reason,
        Err(failure) => failure.code.into(),
    }
    .into();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(protocol: &str, platform: &str, oauth: bool) -> Target {
        Target {
            platform: platform.into(),
            url: "http://127.0.0.1:9/fixture".into(),
            headers: Default::default(),
            proxy: None,
            model: "fixture-model".into(),
            oauth,
            protocol: protocol.into(),
        }
    }

    #[test]
    fn requests_leave_the_answer_length_to_the_model() {
        assert_eq!(
            target("responses", "openai", false).payload("fixture"),
            json!({"model":"fixture-model","input":[{"role":"user","content":"fixture"}],"stream":true,"store":false})
        );
        assert_eq!(
            target("messages", "anthropic", false).payload("fixture"),
            json!({"model":"fixture-model","messages":[{"role":"user","content":"fixture"}],"max_tokens":8192,"stream":true})
        );
        for platform in ["openai", "grok"] {
            assert_eq!(
                target("chat_completions", platform, false).payload("fixture"),
                json!({"model":"fixture-model","messages":[{"role":"user","content":"fixture"}],"stream":true,"stream_options":{"include_usage":true}})
            );
        }
        assert_eq!(
            target("responses", "openai", true).payload("fixture"),
            json!({"model":"fixture-model","input":[{"role":"user","content":[{"type":"input_text","text":"fixture"}]}],"instructions":"You are a helpful assistant.","stream":true,"store":false})
        );
    }

    #[test]
    fn a_client_restriction_is_told_apart_from_bad_credentials() {
        for payload in [
            json!({"error":{"message":"This account only allows Codex official clients"}}),
            json!({"error":"This account only allows Codex official clients"}),
        ] {
            let failure = failure(403, &payload);
            assert_eq!(failure.code, "client_restricted");
            assert!(!failure.retryable && !failure.uncertain);
        }
        assert_eq!(
            failure(403, &json!({"error":"fixture"})).code,
            "auth_or_quota"
        );
    }

    #[test]
    fn visible_answer_ignores_split_thoughts_and_follows_snapshots() {
        let mut collector = Collector::new();
        for (chunk, visible) in [
            ("<thi", false),
            ("nk>1, 2, 3", false),
            ("</think", false),
            (">4, 5", true),
        ] {
            collector
                .update((0, 0), &json!(chunk), false, false)
                .unwrap();
            assert_eq!(collector.has_visible_answer(), visible, "{chunk}");
        }
        collector
            .update((0, 0), &json!("<think>hidden"), true, false)
            .unwrap();
        assert!(!collector.has_visible_answer());
        collector
            .update((0, 1), &json!("reasoning"), false, true)
            .unwrap();
        assert!(!collector.has_visible_answer());
    }

    #[test]
    fn a_long_answer_ends_only_at_the_byte_limit() {
        let mut collector = Collector::new();
        let numbers = "123, ".repeat(6000);
        collector
            .update((0, 0), &json!(numbers), false, false)
            .unwrap();
        let error = collector
            .update((0, 0), &json!(numbers), false, false)
            .unwrap_err();
        assert_eq!(error.code, "output_limit");
    }

    #[test]
    fn a_usage_probe_waits_for_the_chunk_after_the_finish_reason() {
        let finished =
            json!({"choices":[{"index":0,"delta":{"content":"1"},"finish_reason":"stop"}]});
        for (wait_usage, whole, completed) in [
            (false, false, true),
            (true, false, false),
            (true, true, true),
        ] {
            let mut collector = Collector::new();
            collector.wait_usage = wait_usage;
            collector.accept(&finished, "", whole).unwrap();
            assert_eq!(collector.completed, completed);
        }
    }

    #[test]
    fn token_usage_extraction_covers_openai_responses_and_anthropic_vectors() {
        // OpenAI Chat Completions
        let mut chat = Collector::new();
        chat.accept(
            &json!({
                "choices": [{"index": 0, "delta": {"content": "1"}, "finish_reason": "stop"}],
                "usage": {
                    "prompt_tokens": 123,
                    "completion_tokens": 45,
                    "completion_tokens_details": {"reasoning_tokens": 12}
                }
            }),
            "",
            false,
        )
        .unwrap();
        assert_eq!(chat.protocol, Some("chat_completions"));
        assert_eq!(chat.metadata["input_tokens"], 123);
        assert_eq!(chat.metadata["output_tokens"], 45);
        assert_eq!(chat.metadata["reasoning_tokens"], 12);

        // OpenAI Responses API
        let mut resp = Collector::new();
        resp.accept(
            &json!({
                "type": "response.completed",
                "response": {
                    "status": "completed",
                    "output": [{"type": "message", "content": [{"type": "output_text", "text": "1"}]}],
                    "usage": {
                        "input_tokens": 234,
                        "output_tokens": 56,
                        "output_tokens_details": {"reasoning_tokens": 20}
                    }
                }
            }),
            "response.completed",
            false,
        )
        .unwrap();
        assert_eq!(resp.protocol, Some("responses"));
        assert_eq!(resp.metadata["input_tokens"], 234);
        assert_eq!(resp.metadata["output_tokens"], 56);
        assert_eq!(resp.metadata["reasoning_tokens"], 20);

        // Anthropic Messages API (sums input_tokens + cache_read + cache_creation across start & delta)
        let mut msg = Collector::new();
        msg.accept(
            &json!({
                "type": "message_start",
                "message": {
                    "model": "claude-sonnet-5",
                    "usage": {
                        "input_tokens": 100,
                        "cache_read_input_tokens": 40,
                        "cache_creation_input_tokens": 15
                    }
                }
            }),
            "message_start",
            false,
        )
        .unwrap();
        msg.accept(
            &json!({
                "type": "message_delta",
                "delta": {"stop_reason": "end_turn"},
                "usage": {"output_tokens": 77}
            }),
            "message_delta",
            false,
        )
        .unwrap();
        assert_eq!(msg.protocol, Some("messages"));
        assert_eq!(msg.metadata["input_tokens"], 155);
        assert_eq!(msg.metadata["output_tokens"], 77);
    }
}
