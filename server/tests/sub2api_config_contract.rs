use serde_json::json;
use std::collections::BTreeMap;
use sub2ops_server::{compat::sha256, sub2api_config::*};
fn bytes() -> Vec<u8> {
    b"jwt:\n  secret: fixture-configuration-key-for-tests-only\nlog:\n  level: info\n".to_vec()
}
fn payload(path: &str, value: serde_json::Value) -> serde_json::Value {
    json!({"expected_revision":sha256(bytes()),"runtime_revision":"a".repeat(64),"changes":[{"path":path,"remove":false,"value":value}]})
}
#[test]
fn catalogue_matches_reviewed_version_and_fields_have_explanations() {
    assert_eq!(CATALOG["version"], "0.2.34");
    assert_eq!(
        CATALOG["revision"],
        "73c6954c498473e98a166d2143d5653dae8458d3"
    );
    let fields = CATALOG["fields"].as_array().unwrap();
    assert_eq!(fields.len(), 570);
    assert_eq!(fields.iter().filter(|f| f["internal"] == true).count(), 16);
    assert_eq!(CATALOG["groups"].as_array().unwrap().len(), 43);
    assert!(fields
        .iter()
        .all(|f| !f["description"].as_str().unwrap().is_empty()
            && !f["range"].as_str().unwrap().is_empty()
            && f["source_url"]
                .as_str()
                .unwrap()
                .contains(CATALOG["revision"].as_str().unwrap())));
}
#[test]
fn validates_types_ranges_conditions_and_cross_field_limits() {
    for (path, value) in [
        ("log.level", json!("trace")),
        ("jwt.expire_hour", json!(169)),
        ("server.h2c.enabled", json!("true")),
        ("database.max_idle_conns", json!(100000)),
        (
            "gateway.scheduling.sticky_session_wait_timeout",
            json!("-1s"),
        ),
    ] {
        assert!(
            prepare(&bytes(), &BTreeMap::new(), &payload(path, value)).is_err(),
            "{path}"
        );
    }
    let (out, _) = prepare(
        &bytes(),
        &BTreeMap::new(),
        &payload("gateway.stream_data_interval_timeout", json!(0)),
    )
    .unwrap();
    assert!(String::from_utf8(out)
        .unwrap()
        .contains("stream_data_interval_timeout: 0"));
}
#[test]
fn environment_priority_and_explicit_empty_lists_are_honored() {
    let mut env = BTreeMap::from([
        ("JWT_EXPIRE_HOUR".into(), "168".into()),
        ("TZ".into(), "UTC".into()),
        ("TIMEZONE".into(), "Asia/Shanghai".into()),
        ("SERVER_TRUSTED_PROXIES".into(), "".into()),
    ]);
    assert!(prepare(&bytes(), &env, &payload("jwt.expire_hour", json!(24))).is_err());
    assert_eq!(
        override_value(field("timezone").unwrap(), &env).unwrap(),
        ("TZ".into(), json!("UTC"))
    );
    assert_eq!(
        override_value(field("server.trusted_proxies").unwrap(), &env)
            .unwrap()
            .1,
        json!([])
    );
    env.insert("JWT_EXPIRE_HOUR".into(), "".into());
    assert!(override_value(field("jwt.expire_hour").unwrap(), &env).is_none());
}
#[test]
fn special_environment_aliases_and_legacy_precedence_match_upstream() {
    let env = BTreeMap::from([
        ("WECHAT_OAUTH_OPEN_APP_ID".into(), "fixture-id".into()),
        (
            "WECHAT_OAUTH_OPEN_APP_SECRET".into(),
            "fixture-secret".into(),
        ),
        (
            "WEBAUTHN_RP_ORIGINS".into(),
            "https://example.invalid,https://app.example.invalid".into(),
        ),
    ]);
    assert_eq!(
        environment_override(field("wechat_connect.enabled").unwrap(), &json!({}), &env)
            .unwrap()
            .1,
        true
    );
    assert!(environment_override(
        field("wechat_connect.open_app_id").unwrap(),
        &json!({"wechat_connect":{"app_id":"explicit"}}),
        &env
    )
    .is_none());
    assert_eq!(
        override_value(field("webauthn.rp_origins").unwrap(), &env)
            .unwrap()
            .1,
        json!(["https://example.invalid", "https://app.example.invalid"])
    );
}
#[test]
fn complex_structures_and_enabled_dependencies_are_validated() {
    for (path, value) in [
        (
            "gemini.quota.tiers",
            json!({"fixture":{"pro_rpd":"invalid"}}),
        ),
        (
            "security.proxy_probe.urls",
            json!([{"url":"https://example.invalid","parser":"unsupported"}]),
        ),
        ("linuxdo_connect.enabled", json!(true)),
        ("batch_image.vertex_enabled", json!(true)),
        ("webauthn.enabled", json!(true)),
    ] {
        assert!(
            prepare(&bytes(), &BTreeMap::new(), &payload(path, value)).is_err(),
            "{path}"
        );
    }
    let mut queue = payload("batch_image.queue_ready_key", json!(""));
    queue["changes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"path":"batch_image.queue_enabled","remove":false,"value":true}));
    assert!(prepare(&bytes(), &BTreeMap::new(), &queue).is_err());
    let value = json!({"fixture":{"pro_rpd":100,"flash_rpd":null,"cooldown_minutes":5}});
    assert!(prepare(
        &bytes(),
        &BTreeMap::new(),
        &payload("gemini.quota.tiers", value)
    )
    .is_ok());
    assert_eq!(duration_seconds("+.5s"), Some(0.5));
}
#[test]
fn invalid_yaml_and_duplicate_keys_do_not_reach_writes() {
    assert!(parse_yaml(b"server: 1\nserver: 2\n").is_err());
    assert!(parse_yaml(b"[1,2]").is_err());
    assert!(parse_yaml(b"a: [").is_err());
    assert!(parse_yaml(b"a: 1\n---\nb: 2\n").is_err());
    let error = parse_yaml(b"password: [fixture-private-value\n").unwrap_err();
    assert_eq!(error.status.as_u16(), 422);
    assert!(!error.detail.to_string().contains("fixture-private-value"));
}
#[test]
fn maintained_yaml_parser_preserves_existing_scalar_alias_and_tag_semantics() {
    for (raw, expected) in [
        (
            "a: on\nb: yes\nc: true\nd: 01\ne: 0x10\nf: 1.25\ng: null\nh: TRUE\n",
            json!({"a":"on","b":"yes","c":true,"d":"01","e":16,"f":1.25,"g":null,"h":true}),
        ),
        (
            "port: '8080'\nflag: 'true'\nempty: ''\nmulti: |\n  hello\n  world\n",
            json!({"port":"8080","flag":"true","empty":"","multi":"hello\nworld\n"}),
        ),
        (
            "first: &value {port: 8080}\nsecond: *value\n",
            json!({"first":{"port":8080},"second":{"port":8080}}),
        ),
        (
            "base: &base {port: 8080}\nserver: {<<: *base, host: '127.0.0.1'}\n",
            json!({"base":{"port":8080},"server":{"<<":{"port":8080},"host":"127.0.0.1"}}),
        ),
        (
            "value: !Fixture {port: 8080}\n",
            json!({"value":{"!Fixture":{"port":8080}}}),
        ),
        (
            "value: !Fixture hello\n",
            json!({"value":{"!Fixture":"hello"}}),
        ),
        ("value: !!str 123\n", json!({"value":"123"})),
        ("value: !str 123\n", json!({"value":{"!str":123}})),
        (
            "value: !<tag:example.invalid,2026:fixture> hello\n",
            json!({"value":"hello"}),
        ),
        ("value: !!binary SGVsbG8=\n", json!({"value":"SGVsbG8="})),
        ("true: value\n", json!({"true":"value"})),
        ("1.5: value\n", json!({"1.5":"value"})),
        ("value: .nan\n", json!({"value":null})),
        ("1: value\n", json!({"1":"value"})),
    ] {
        assert_eq!(parse_yaml(raw.as_bytes()).unwrap(), expected, "{raw}");
    }
}
#[test]
fn yaml_write_preserves_unknown_values_alias_contents_and_scalar_types() {
    let source = b"log:\n  level: info\nunknown:\n  base: &base {port: '8080', code: 01}\n  alias: *base\n  tagged: !Fixture {enabled: true}\n  literal: !!str 123\n  binary: !!binary SGVsbG8=\n  nonfinite: .nan\n";
    let before = parse_yaml(source).unwrap();
    let mut request = payload("log.level", json!("debug"));
    request["expected_revision"] = json!(sha256(source));
    let (output, value) = prepare(source, &BTreeMap::new(), &request).unwrap();
    assert_eq!(value["unknown"], before["unknown"]);
    assert_eq!(value["log"]["level"], "debug");
    assert_eq!(parse_yaml(&output).unwrap(), value);
}
#[test]
fn removes_only_requested_keys_preserves_unknowns_and_secret() {
    let mut request = payload("log.level", json!(null));
    request["changes"][0]["remove"] = json!(true);
    let (_, value) = prepare(&bytes(), &BTreeMap::new(), &request).unwrap();
    assert!(value.get("log").is_none());
    assert_eq!(
        value["jwt"]["secret"],
        "fixture-configuration-key-for-tests-only"
    );
    request["changes"][0]["path"] = json!("jwt.secret");
    let (_, value) = prepare(&bytes(), &BTreeMap::new(), &request).unwrap();
    assert!(value.get("jwt").is_none());
}
#[test]
fn diagnostic_text_is_complete_including_credentials_and_line_breaks() {
    let text = format!(
        "https://example.invalid/?token=fixture\n  password=fixture\n{}",
        "长错误".repeat(400)
    );
    let value = sub2ops_server::proxy_diagnostics::safe_result(
        "test",
        &json!({"success":false,"message":text}),
    )
    .unwrap();
    assert_eq!(value["message"], text);
    let quality=sub2ops_server::proxy_diagnostics::safe_result("quality-check",&json!({"score":0,"grade":"F","summary":text,"items":[{"target":"https://example.invalid","status":"fail","message":text}]})).unwrap();
    assert_eq!(quality["items"][0]["message"], text);
    assert_eq!(quality["summary"], text);
}

#[test]
fn gemini_same_account_retry_bounds_default_and_environment_override() {
    let path = "gateway.max_same_account_retries_gemini";
    assert_eq!(field(path).unwrap()["default_value"], 4);
    for value in [-1, 11] {
        assert!(prepare(&bytes(), &BTreeMap::new(), &payload(path, json!(value))).is_err());
    }
    for value in [0, 4, 10] {
        let (_, config) =
            prepare(&bytes(), &BTreeMap::new(), &payload(path, json!(value))).unwrap();
        assert_eq!(config["gateway"]["max_same_account_retries_gemini"], value);
    }
    let env = BTreeMap::from([("GATEWAY_MAX_SAME_ACCOUNT_RETRIES_GEMINI".into(), "3".into())]);
    assert_eq!(override_value(field(path).unwrap(), &env).unwrap().1, 3);
    assert!(prepare(&bytes(), &env, &payload(path, json!(5))).is_err());
}

#[test]
fn ping_interval_zero_and_adaptive_memory_budget_match_upstream() {
    let ping = "concurrency.ping_interval";
    for bad in [-1, 1, 4, 31] {
        assert!(
            prepare(&bytes(), &BTreeMap::new(), &payload(ping, json!(bad))).is_err(),
            "{bad}"
        );
    }
    for ok in [0, 5, 10, 30] {
        let (_, cfg) = prepare(&bytes(), &BTreeMap::new(), &payload(ping, json!(ok))).unwrap();
        assert_eq!(cfg["concurrency"]["ping_interval"], ok);
    }

    let budget = "gateway.request_body_memory_budget_bytes";
    let meta = field(budget).unwrap();
    assert_eq!(meta["has_default"], false);
    assert!(meta["default_value"].is_null());
    let eff = effective(&parse_yaml(&bytes()).unwrap(), &BTreeMap::new());
    assert!(get(&eff, budget).is_none());
    assert!(prepare(&bytes(), &BTreeMap::new(), &payload(budget, json!(-1))).is_err());
    for ok in [0i64, 1_073_741_824i64] {
        let (_, cfg) = prepare(&bytes(), &BTreeMap::new(), &payload(budget, json!(ok))).unwrap();
        assert_eq!(cfg["gateway"]["request_body_memory_budget_bytes"], ok);
    }
}

fn rejects(changes: &[(&str, serde_json::Value)], path: &str) -> bool {
    let mut request = payload(changes[0].0, changes[0].1.clone());
    request["changes"] = changes
        .iter()
        .map(|(path, value)| json!({"path":path,"remove":false,"value":value}))
        .collect();
    match prepare(&bytes(), &BTreeMap::new(), &request) {
        Ok(_) => false,
        Err(error) => {
            let errors = error.detail["errors"].as_array().unwrap();
            assert!(errors.iter().all(|e| e["path"] == path), "{errors:?}");
            true
        }
    }
}

#[test]
fn numeric_bounds_of_reviewed_gateway_and_shutdown_fields_match_upstream() {
    for (path, default, accepted, rejected) in [
        ("server.shutdown_drain_seconds", 0, vec![0, 30], vec![-1]),
        ("server.shutdown_timeout_seconds", 5, vec![1, 60], vec![0]),
        (
            "server.graceful_reload_timeout_seconds",
            600,
            vec![1, 3600],
            vec![0],
        ),
        (
            "gateway.openai_first_output_timeout_max_switches",
            1,
            vec![1, 3],
            vec![0, 4],
        ),
        (
            "gateway.non_stream_client_disconnect_timeout",
            1800,
            vec![0, 30, 3600],
            vec![-1, 1, 29, 3601],
        ),
        (
            "gateway.openai_ws.http_bridge_threshold_bytes",
            0,
            vec![0, 1],
            vec![-1],
        ),
        // Upstream replaces non-positive values with the default instead of failing.
        ("gateway.retry_after_max_seconds", 300, vec![-1, 0], vec![]),
        ("image_task_result_ttl_seconds", 86400, vec![-1, 0], vec![]),
    ] {
        assert_eq!(field(path).unwrap()["default_value"], default, "{path}");
        for value in accepted {
            assert!(!rejects(&[(path, json!(value))], path), "{path}={value}");
        }
        for value in rejected {
            assert!(rejects(&[(path, json!(value))], path), "{path}={value}");
        }
    }
}

#[test]
fn alpha_search_wait_timeout_is_required_only_while_the_limit_is_enabled() {
    let (limit, wait) = (
        "gateway.alpha_search.max_concurrent_per_user",
        "gateway.alpha_search.wait_timeout_seconds",
    );
    assert_eq!(field(limit).unwrap()["default_value"], 3);
    assert_eq!(field(wait).unwrap()["default_value"], 15);
    assert!(rejects(&[(limit, json!(-1))], limit));
    assert!(rejects(&[(wait, json!(0))], wait));
    assert!(!rejects(&[(wait, json!(1))], wait));
    assert!(!rejects(&[(limit, json!(0)), (wait, json!(0))], wait));
}

#[test]
fn frontend_url_allowlist_accepts_only_base_urls() {
    let path = "server.frontend_url_allowlist";
    for value in [
        json!([]),
        json!([
            " https://app.example.invalid/ ",
            "http://127.0.0.1:8080/portal"
        ]),
        json!(["https://[::1]:8443", "https://[::1]"]),
    ] {
        assert!(!rejects(&[(path, value.clone())], path), "{value}");
    }
    for value in [
        "",
        "app.example.invalid",
        "/portal",
        "ftp://app.example.invalid",
        "https:app.example.invalid",
        "https:///app.example.invalid",
        "https://*.example.invalid",
        "https://user@app.example.invalid",
        "https://app.example.invalid?",
        "https://app.example.invalid/#top",
        "https://app.example.invalid:",
        "https://app.example.invalid:0",
        "https://app.example.invalid:0443",
        "https://app.example.invalid:65536",
    ] {
        assert!(rejects(&[(path, json!([value]))], path), "{value}");
    }
}

#[test]
fn host_list_environment_overrides_follow_each_upstream_loader() {
    let value = |path: &str, raw: &str| {
        let key = path.replace('.', "_").to_uppercase();
        override_value(
            field(path).unwrap(),
            &BTreeMap::from([(key, raw.to_owned())]),
        )
        .map(|(_, value)| value)
    };
    // These loaders use LookupEnv: blanks are dropped and an empty value clears YAML.
    for path in [
        "server.frontend_url_allowlist",
        "gateway.upstream_gzip_request_hosts",
    ] {
        assert_eq!(value(path, " a.example.invalid, ,b.example.invalid "), {
            Some(json!(["a.example.invalid", "b.example.invalid"]))
        });
        assert_eq!(value(path, ""), Some(json!([])));
    }
    // Plain AutomaticEnv lists ignore an empty variable.
    let filtered = "gateway.openai_request_filtered_hosts";
    assert_eq!(value(filtered, ""), None);
    assert_eq!(
        value(filtered, "a.example.invalid,b.example.invalid"),
        Some(json!(["a.example.invalid", "b.example.invalid"]))
    );
    assert_eq!(value("simple_mode.group_isolation", ""), None);
    assert_eq!(
        value("simple_mode.group_isolation", "true"),
        Some(json!(true))
    );
}
