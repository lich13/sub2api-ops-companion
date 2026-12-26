#[path = "common/harness.rs"]
mod test_harness;

use axum::{
    body::{to_bytes, Body},
    extract::State,
    http::{header::CONTENT_TYPE, HeaderValue, Request, StatusCode},
    response::Response,
    routing::post,
    Router,
};
use futures_util::{stream, StreamExt};
use serde_json::{json, Value};

#[test]
fn requests_and_platform_settings_name_one_detector_and_reject_invalid_options() {
    use sub2ops_server::{model_tests::model_request, settings::detection_platforms};
    let request = json!({"model_id":"gpt-6-sol","expected_version":"a".repeat(64),"request_id":"1".repeat(32)});
    let bare = model_request(&request).unwrap();
    assert_eq!(bare["engine"], "lm_detector");
    // From before the count could be chosen, or left out with the engine named.
    assert_eq!(bare["sample_count"], 3);
    for (engine, count) in [("modeltrace", 3), ("lm_detector", 1)] {
        let mut named = request.clone();
        named["engine"] = engine.into();
        assert_eq!(model_request(&named).unwrap()["sample_count"], count);
    }
    assert_eq!(bare["tokenizer_probe"], false);
    let mut full = request.clone();
    full["sample_count"] = 3.into();
    full["concurrency"] = 2.into();
    full["tokenizer_probe"] = true.into();
    // Clients of earlier versions still name the detector that was removed.
    for engine in ["lm_detector", "modeltrace"] {
        full["engine"] = engine.into();
        let read = model_request(&full).unwrap();
        assert_eq!(read["engine"], "lm_detector");
        assert_eq!(read["sample_count"], 3);
        assert_eq!(read["concurrency"], 2);
        assert_eq!(read["tokenizer_probe"], true);
    }
    for (key, value) in [
        ("engine", json!("unknown")),
        ("engine", json!(1)),
        ("sample_count", json!(2)),
        ("tokenizer_probe", json!("true")),
    ] {
        let mut invalid = full.clone();
        invalid[key] = value;
        assert!(model_request(&invalid).is_err());
    }
    full["sample_count"] = 1.into();
    assert_eq!(model_request(&full).unwrap()["concurrency"], 1);
    let settings =
        detection_platforms(&json!({"openai":{"engine":"lm_detector","sample_count":3}})).unwrap();
    for platform in ["anthropic", "grok", "deepseek"] {
        assert_eq!(
            settings[platform],
            json!({"engine":"lm_detector","sample_count":1})
        );
        assert_eq!(
            detection_platforms(&json!({platform:{"engine":"lm_detector","sample_count":3}}))
                .unwrap()[platform]["sample_count"],
            3
        );
    }
    for invalid in [
        json!({"openai":{"engine":"lm_detector","sample_count":2}}),
        json!({"openai":{"engine":"unknown","sample_count":1}}),
        json!({"openai":{"engine":"lm_detector","sample_count":1,"tokenizer_probe":true}}),
    ] {
        assert!(detection_platforms(&invalid).is_err());
    }
    // As saved by a version that ran two detectors.
    for saved in [
        json!({"openai":{"engine":"modeltrace","sample_count":3}}),
        json!({"openai":{"sample_count":3}}),
    ] {
        assert_eq!(
            detection_platforms(&saved).unwrap()["openai"],
            json!({"engine":"lm_detector","sample_count":3})
        );
    }
}
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use sub2ops_server::{lm_detector, model_target, model_test_stream};
use tokio::{sync::Mutex, task::JoinHandle};

const FIXTURES: &str = include_str!("../../tests/contracts/model-test-fixtures.json");

fn fixtures() -> Value {
    serde_json::from_str(FIXTURES).expect("contract fixture JSON")
}

#[test]
fn fixture_is_pinned_and_contains_only_synthetic_inputs() {
    let fixture = fixtures();
    assert_eq!(fixture["schema_version"], 1);
    assert_eq!(fixture["synthetic_only"], true);
}

#[test]
fn an_answer_leaves_out_the_thoughts_written_into_it() {
    for case in fixtures()["isolated_answer_cases"].as_array().unwrap() {
        assert_eq!(
            model_test_stream::isolated_answer(case["input"].as_str().unwrap()),
            case["expected_answer"].as_str().unwrap(),
            "isolated answer case {}",
            case["id"]
        );
    }
}

fn hex_bytes(input: &str) -> Vec<u8> {
    assert_eq!(input.len() % 2, 0, "fixture hex must have complete bytes");
    input
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            let digit = |byte: u8| match byte {
                b'0'..=b'9' => byte - b'0',
                b'a'..=b'f' => byte - b'a' + 10,
                b'A'..=b'F' => byte - b'A' + 10,
                _ => panic!("invalid fixture hex"),
            };
            digit(pair[0]) * 16 + digit(pair[1])
        })
        .collect()
}

#[test]
fn blob_digests_are_those_git_gives() {
    for case in fixtures()["git_blob_cases"].as_array().unwrap() {
        assert_eq!(
            lm_detector::git_blob_digest(&hex_bytes(case["raw_hex"].as_str().unwrap())),
            case["expected_digest"].as_str().unwrap(),
            "git blob fixture {}",
            case["id"]
        );
    }
}

#[tokio::test]
async fn desktop_decodes_the_fingerprint_bank_status_of_every_route() {
    use sub2ops_protocol::response::client_response;
    use sub2ops_server::store::{valid_object, Store};

    let directory = tempfile::tempdir().unwrap();
    let settings = Arc::new(test_harness::offline_bank_settings(directory.path()));
    let jobs = Store::new(
        directory.path().join("jobs.json"),
        json!({"jobs": {}}),
        valid_object,
    );
    let status = lm_detector::Bank::new(settings, Default::default(), jobs)
        .public()
        .await
        .unwrap();
    for (method, suffix) in [("GET", ""), ("POST", "/sync"), ("POST", "/restore")] {
        let path = format!("/lm-detector/fingerprint-bank{suffix}");
        let decoded = client_response(method, &path, status.clone())
            .unwrap_or_else(|| panic!("client rejected {method} {path}"));
        assert_eq!(decoded, status);
    }
}

#[test]
fn codex_identity_and_target_signature_match_pinned_python_vectors() {
    let fixture = fixtures();
    for case in fixture["target_identity_cases"].as_array().unwrap() {
        let (version, user_agent) = model_target::identity(&case["input"]);
        assert_eq!(
            version,
            case["expected"][0].as_str().unwrap(),
            "{}",
            case["id"]
        );
        assert_eq!(
            user_agent,
            case["expected"][1].as_str().unwrap(),
            "{}",
            case["id"]
        );
    }
    for case in fixture["target_signature_cases"].as_array().unwrap() {
        assert_eq!(
            model_target::signature(&case["row"]),
            case["expected_signature"].as_str().unwrap(),
            "target signature fixture {}",
            case["id"]
        );
    }
}

#[test]
fn stream_failure_and_collector_projection_match_pinned_python() {
    let fixture = fixtures();
    for case in fixture["failure_cases"].as_array().unwrap() {
        let failure =
            model_test_stream::failure(case["status"].as_u64().unwrap() as u16, &case["payload"]);
        assert_eq!(
            failure.code,
            case["expected"]["code"].as_str().unwrap(),
            "{}",
            case["id"]
        );
        assert_eq!(
            failure.retryable,
            case["expected"]["retryable"].as_bool().unwrap(),
            "{}",
            case["id"]
        );
    }

    for case in fixture["collector_cases"].as_array().unwrap() {
        let mut collector = model_test_stream::Collector::new();
        let mut failure = None;
        for item in case["events"].as_array().unwrap() {
            if let Err(error) = collector.accept(
                &item["event"],
                item.get("name").and_then(Value::as_str).unwrap_or(""),
                item.get("whole").and_then(Value::as_bool).unwrap_or(false),
            ) {
                failure = Some(error);
                break;
            }
        }
        let projection = json!({
            "error": failure.as_ref().map(|error| json!({"code": error.code, "retryable": error.retryable})),
            "text": collector.text(),
            "completed": collector.completed,
            "returned_model": collector.returned_model,
            "recognized": collector.recognized,
            "protocol": collector.protocol,
            "end_reason": collector.end_reason,
            "metadata": collector.metadata
        });
        assert_eq!(
            projection, case["expected"],
            "collector case {}",
            case["id"]
        );
    }

    let mut collector = model_test_stream::Collector::new();
    let at_limit = "🙂".repeat(model_test_stream::MAX_TEXT / "🙂".len());
    collector
        .update((0, 0), &Value::String(at_limit.clone()), false, false)
        .unwrap();
    assert_eq!(collector.text().len(), model_test_stream::MAX_TEXT);
    let error = collector
        .update((0, 0), &Value::String("x".into()), false, false)
        .unwrap_err();
    assert_eq!(error.code, "output_limit");
    assert!(error.retryable);
}

#[derive(Clone)]
struct ReplyPlan {
    status: u16,
    content_type: String,
    body: Vec<u8>,
    disconnect: bool,
    hang: bool,
}

struct MockState {
    reply: ReplyPlan,
    requests: AtomicUsize,
    payloads: Mutex<Vec<Value>>,
}

async fn mock_upstream(State(state): State<Arc<MockState>>, request: Request<Body>) -> Response {
    state.requests.fetch_add(1, Ordering::SeqCst);
    let payload = to_bytes(request.into_body(), 1024 * 1024)
        .await
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or(Value::Null);
    state.payloads.lock().await.push(payload);

    let reply = &state.reply;
    let body = if reply.hang {
        let first = stream::once({
            let bytes = reply.body.clone();
            async move { Ok::<_, std::io::Error>(bytes) }
        });
        Body::from_stream(first.chain(stream::pending::<
            std::result::Result<Vec<u8>, std::io::Error>,
        >()))
    } else if reply.disconnect {
        let first = stream::once({
            let bytes = reply.body.clone();
            async move { Ok::<_, std::io::Error>(bytes) }
        });
        let disconnect = stream::once(async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            Err::<Vec<u8>, _>(std::io::Error::new(
                std::io::ErrorKind::ConnectionReset,
                "synthetic loopback disconnect",
            ))
        });
        Body::from_stream(first.chain(disconnect))
    } else {
        Body::from(reply.body.clone())
    };
    let mut response = Response::new(body);
    *response.status_mut() = StatusCode::from_u16(reply.status).unwrap();
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_str(&reply.content_type).unwrap(),
    );
    response
}

struct MockServer {
    url: String,
    state: Arc<MockState>,
    task: Option<JoinHandle<()>>,
}

impl Drop for MockServer {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

impl MockServer {
    async fn start(reply: ReplyPlan) -> Self {
        let state = Arc::new(MockState {
            reply,
            requests: AtomicUsize::new(0),
            payloads: Mutex::new(Vec::new()),
        });
        let app = Router::new()
            .route("/", post(mock_upstream))
            .with_state(Arc::clone(&state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Self {
            url: format!("http://{address}/"),
            state,
            task: Some(task),
        }
    }

    async fn stop(mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
    }
}

#[tokio::test]
async fn execute_matches_pinned_http_and_stream_fixtures_without_replaying() {
    let fixture = fixtures();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for case in fixture["execute_cases"].as_array().unwrap() {
        let expected = &case["expected"];
        let reply = ReplyPlan {
            status: case["status"].as_u64().unwrap() as u16,
            content_type: case["content_type"].as_str().unwrap().to_owned(),
            body: case["body"].as_str().unwrap().as_bytes().to_vec(),
            disconnect: case
                .get("disconnect")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            hang: false,
        };
        let mock = MockServer::start(reply).await;
        let target = model_test_stream::Target {
            platform: "openai".into(),
            url: mock.url.clone(),
            headers: reqwest::header::HeaderMap::new(),
            proxy: None,
            model: "fixture-model".into(),
            oauth: false,
            protocol: case["protocol"].as_str().unwrap().into(),
        };
        let mut diagnostics = json!({});
        let outcome = model_test_stream::execute(
            &target,
            "synthetic prompt",
            &client,
            &|_| {},
            None,
            &mut diagnostics,
        )
        .await;

        assert_eq!(
            mock.state.requests.load(Ordering::SeqCst),
            expected["request_count"].as_u64().unwrap() as usize,
            "request count for {}",
            case["id"]
        );
        let payloads = mock.state.payloads.lock().await;
        assert_eq!(payloads.len(), 1, "captured requests for {}", case["id"]);
        assert_eq!(payloads[0], expected["request_payload"], "{}", case["id"]);
        assert_eq!(
            payloads[0]["model"], expected["request_models"][0],
            "requested model for {}",
            case["id"]
        );
        drop(payloads);

        if let Some(text) = expected["outcome"].get("text").and_then(Value::as_str) {
            assert_eq!(
                outcome.unwrap(),
                (
                    text.to_owned(),
                    expected["outcome"]["model"].as_str().map(str::to_owned)
                ),
                "execute result for {}",
                case["id"]
            );
        } else {
            let error = outcome.expect_err("fixture expects a transport failure");
            assert_eq!(
                error.code,
                expected["outcome"]["error_code"].as_str().unwrap(),
                "execute error for {}",
                case["id"]
            );
            if let Some(retryable) = expected["outcome"]
                .get("retryable")
                .and_then(Value::as_bool)
            {
                assert_eq!(
                    error.retryable, retryable,
                    "execute retryability for {}",
                    case["id"]
                );
            }
        }
        for (key, value) in expected["diagnostics"].as_object().unwrap() {
            assert_eq!(
                diagnostics[key], *value,
                "diagnostics {key} for {}",
                case["id"]
            );
        }
        mock.stop().await;
    }
}

#[tokio::test]
async fn cancelling_a_live_stream_does_not_resubmit_the_loopback_request() {
    let event = json!({
        "model": "fixture-model",
        "choices": [{"index": 0, "delta": {"content": "partial answer"}, "finish_reason": null}]
    });
    let body = format!("data: {}\n\n", serde_json::to_string(&event).unwrap()).into_bytes();
    let mock = MockServer::start(ReplyPlan {
        status: 200,
        content_type: "text/event-stream".into(),
        body,
        disconnect: false,
        hang: true,
    })
    .await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let target = model_test_stream::Target {
        platform: "openai".into(),
        url: mock.url.clone(),
        headers: reqwest::header::HeaderMap::new(),
        proxy: None,
        model: "fixture-model".into(),
        oauth: false,
        protocol: "chat_completions".into(),
    };
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let callback: model_test_stream::Progress = Arc::new(move |value| {
        let sender = sender.clone();
        Box::pin(async move {
            sender
                .send(value)
                .map_err(|_| sub2ops_server::error::Error::internal())
        })
    });
    let mut diagnostics = json!({});
    let task = tokio::spawn(async move {
        let _ = model_test_stream::execute(
            &target,
            "synthetic prompt",
            &client,
            &|_| {},
            Some(callback),
            &mut diagnostics,
        )
        .await;
    });

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let event = receiver.recv().await.expect("progress before cancellation");
            if event["diagnostics"].get("ttft_ms").is_some() {
                break;
            }
        }
    })
    .await
    .expect("loopback stream should reach first text");
    assert_eq!(mock.state.requests.load(Ordering::SeqCst), 1);
    let payloads = mock.state.payloads.lock().await;
    assert_eq!(payloads.len(), 1);
    assert_eq!(payloads[0]["model"], "fixture-model");
    assert_eq!(payloads[0]["messages"][0]["content"], "synthetic prompt");
    drop(payloads);

    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert_eq!(mock.state.requests.load(Ordering::SeqCst), 1);
    mock.stop().await;
}

#[tokio::test]
async fn messages_stream_requires_terminal_and_merges_cached_token_usage() {
    let events = [
        json!({"type":"message_start","message":{"model":"claude-opus-4-6","usage":{"input_tokens":12,"cache_read_input_tokens":20,"cache_creation_input_tokens":3}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"ignore"}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":" hidden"}}),
        json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":"1, "}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"2, 3"}}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":8}}),
        json!({"type":"message_stop"}),
    ];
    for terminal in [false, true] {
        let body = events[..if terminal {
            events.len()
        } else {
            events.len() - 1
        }]
            .iter()
            .map(|event| format!("data: {event}\n\n"))
            .collect::<String>();
        let mock = MockServer::start(ReplyPlan {
            status: 200,
            content_type: "text/event-stream".into(),
            body: body.into_bytes(),
            disconnect: false,
            hang: false,
        })
        .await;
        let target = model_test_stream::Target {
            platform: "openai".into(),
            url: mock.url.clone(),
            headers: Default::default(),
            proxy: None,
            model: "claude-opus-4-6".into(),
            oauth: false,
            protocol: "messages".into(),
        };
        let client = target.client().unwrap();
        let mut diag = json!({});
        let result = model_test_stream::execute(
            &target,
            "fixture prompt",
            &client,
            &|_| {},
            None,
            &mut diag,
        )
        .await;
        if terminal {
            let (text, model) = result.unwrap();
            assert_eq!(text, "1, 2, 3");
            assert_eq!(model.as_deref(), Some("claude-opus-4-6"));
            assert_eq!(diag["input_tokens"], 35);
            assert_eq!(diag["output_tokens"], 8);
            assert_eq!(diag["end_reason"], "end_turn");
            let mut probe_diag = json!({});
            assert_eq!(
                model_test_stream::execute_probe(
                    &target,
                    "fixture probe",
                    &client,
                    &|_| {},
                    &mut probe_diag
                )
                .await
                .unwrap(),
                35
            );
            let payloads = mock.state.payloads.lock().await;
            assert_eq!(payloads[0]["max_tokens"], 8192);
            assert_eq!(payloads[1]["max_tokens"], 16);
            assert!(payloads[1].get("max_output_tokens").is_none());
        } else {
            assert_eq!(result.unwrap_err().code, "incomplete_stream");
        }
        mock.stop().await;
    }
    let mut whole = model_test_stream::Collector::new();
    whole.accept(&json!({"type":"message","content":[{"type":"thinking","thinking":"hidden"},{"type":"text","text":"1, 2, 3"}],"stop_reason":"end_turn","usage":{"input_tokens":4,"output_tokens":3}}),"",true).unwrap();
    assert_eq!(whole.text(), "1, 2, 3");
    assert!(whole.completed);
}
