//! User-selected model hierarchy and verdict policy, shared by detection, recovery and rechecks.
//! An unknown identity never implies recovery.
use crate::{
    compat::{integer, string, truthy},
    error::{Error, Result},
    lm_detector::ENGINE,
};
use regex::Regex;
use serde_json::{json, Value};
use std::{cmp::Ordering, sync::LazyLock};

pub use sub2ops_protocol::dto::LEGACY_DEGRADED_MODEL;

pub(crate) fn valid_report(report: &Value) -> bool {
    integer(&report["used_outputs"]).is_some_and(|used| used >= 1)
        && !string(&report["prediction"]).trim().is_empty()
        && !matches!(string(&report["decision"]), "unscorable" | "not_model")
}

fn compare_versions(left: &str, right: &str) -> Ordering {
    let mut left = left.split('.');
    let mut right = right.split('.');
    loop {
        let (a, b) = (left.next(), right.next());
        if a.is_none() && b.is_none() {
            return Ordering::Equal;
        }
        let a = a.unwrap_or("0").trim_start_matches('0');
        let b = b.unwrap_or("0").trim_start_matches('0');
        let order = a.len().cmp(&b.len()).then_with(|| a.cmp(b));
        if order != Ordering::Equal {
            return order;
        }
    }
}

pub(crate) fn is_lm(job: &Value) -> bool {
    job["engine"] == ENGINE
}

pub(crate) fn normalize(model: &str) -> String {
    let value = model.trim().to_ascii_lowercase();
    let value = value
        .rsplit('/')
        .next()
        .unwrap_or(&value)
        .split(':')
        .next()
        .unwrap_or("");
    static CLAUDE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^claude-(opus|sonnet|haiku|fable)-(\d+)-(\d+)(?:-\d{8})?$").unwrap()
    });
    if let Some(c) = CLAUDE.captures(value) {
        return format!("claude-{}-{}.{}", &c[1], &c[2], &c[3]);
    }
    static OLDER_CLAUDE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^claude-(\d+)-(\d+)-(opus|sonnet|haiku)(?:-\d{8})?$").unwrap()
    });
    if let Some(c) = OLDER_CLAUDE.captures(value) {
        return format!("claude-{}-{}.{}", &c[3], &c[1], &c[2]);
    }
    value.into()
}

fn family(model: &str) -> Option<u8> {
    // A provider-defined alias sharing a prefix is not a known model identity.
    static FAMILIES: LazyLock<Vec<(Regex, u8)>> = LazyLock::new(|| {
        [
            (
                r"^claude-(?:opus|sonnet|haiku|fable)-[0-9]+(?:\.[0-9]+)*(?:-[0-9]{8})?$",
                4,
            ),
            (
                r"^gpt-(?:[0-9]+(?:\.[0-9]+)*(?:-(?:astra|sol|luna|terra))?|4o(?:-mini)?)$",
                3,
            ),
            (r"^grok-[0-9]+(?:\.[0-9]+)*(?:-(?:fast|code))?$", 2),
            (
                r"^deepseek-(?:v[0-9]+(?:\.[0-9]+)*(?:-(?:pro|flash))?|r1)(?:-[0-9]{4,8})?$",
                1,
            ),
        ]
        .into_iter()
        .map(|(pattern, rank)| (Regex::new(pattern).unwrap(), rank))
        .collect()
    });
    FAMILIES
        .iter()
        .find_map(|(pattern, rank)| pattern.is_match(model).then_some(*rank))
}

fn tier(model: &str) -> Option<(String, u8)> {
    static MODEL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:gpt-([0-9]+(?:\.[0-9]+)*)-(astra|sol|luna)|claude-(opus|sonnet|haiku)-([0-9]+(?:\.[0-9]+)*)(?:-[0-9]{8})?|grok-([0-9]+(?:\.[0-9]+)*)|deepseek-v([0-9]+(?:\.[0-9]+)*)-(pro|flash)(?:-[0-9]{4,8})?)$").unwrap()
    });
    let c = MODEL.captures(model)?;
    if let Some(v) = c.get(1) {
        return Some((
            v.as_str().into(),
            match &c[2] {
                "astra" => 3,
                "sol" => 2,
                _ => 0,
            },
        ));
    }
    if let Some(v) = c.get(4) {
        return Some((
            v.as_str().into(),
            match &c[3] {
                "opus" => 3,
                "sonnet" => 2,
                _ => 1,
            },
        ));
    }
    if let Some(v) = c.get(5) {
        return Some((v.as_str().into(), 0));
    }
    Some((
        c[6].split('.').take(2).collect::<Vec<_>>().join("."),
        if &c[7] == "pro" { 2 } else { 1 },
    ))
}

/// None is unclassified, not a successful recovery check.
pub(crate) fn compare_models(requested: &str, predicted: &str) -> Option<bool> {
    let requested = normalize(requested);
    let predicted = normalize(predicted);
    let (a, b) = (family(&requested)?, family(&predicted)?);
    if requested == predicted {
        return Some(false);
    }
    if a != b {
        return Some(b < a);
    }
    if a == 3 && predicted == LEGACY_DEGRADED_MODEL {
        return Some(true);
    }
    if a == 2 {
        static GROK: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"^grok-([0-9]+(?:\.[0-9]+)*)(-(?:fast|code))?$").unwrap());
        let (r, p) = (GROK.captures(&requested)?, GROK.captures(&predicted)?);
        if r.get(2).map(|m| m.as_str()) != p.get(2).map(|m| m.as_str()) {
            return None;
        }
        return Some(compare_versions(&p[1], &r[1]) == Ordering::Less);
    }
    let ((rv, rt), (pv, pt)) = (tier(&requested)?, tier(&predicted)?);
    Some(match pt.cmp(&rt) {
        Ordering::Less => true,
        Ordering::Greater => false,
        Ordering::Equal if a == 3 && rt == 2 => false,
        Ordering::Equal => compare_versions(&pv, &rv) == Ordering::Less,
    })
}

/// Models a report names. The bank's one merged pair is listed by its members;
/// any other merged identity is not guessed.
fn members(report: &Value) -> Option<Vec<&str>> {
    if !valid_report(report) {
        return None;
    }
    let predicted = string(&report["prediction"]);
    let display = string(&report["prediction_name"]);
    if !display.contains('/') {
        return Some(vec![predicted]);
    }
    (predicted == "gpt-6-astra" && display == "gpt-6-astra/6.1-sol")
        .then(|| vec!["gpt-6-astra", "gpt-6.1-sol"])
}

/// A merged identity is lower only when every member is, and is otherwise unclassified.
fn downgraded(requested: &str, report: &Value) -> Option<bool> {
    let members = members(report)?;
    if let [model] = members[..] {
        return compare_models(requested, model);
    }
    members
        .iter()
        .all(|model| compare_models(requested, model) == Some(true))
        .then_some(true)
}

pub(crate) fn relaxed(value: &Value) -> bool {
    value["verdict_mode"] == "relaxed"
}

pub(crate) fn target(value: &Value) -> &str {
    value["degraded_model_id"]
        .as_str()
        .unwrap_or(LEGACY_DEGRADED_MODEL)
}

pub(crate) fn validate(value: &Value) -> Result<()> {
    if value
        .get("verdict_mode")
        .is_some_and(|v| v != "strict" && v != "relaxed")
        || value
            .get("degraded_model_id")
            .is_some_and(|v| !crate::account_templates::MODEL_ID.is_match(string(v)))
    {
        return Err(Error::invalid());
    }
    Ok(())
}

pub(crate) fn copy(source: &Value, destination: &mut Value) {
    destination["verdict_mode"] = if relaxed(source) { "relaxed" } else { "strict" }.into();
    destination["degraded_model_id"] = target(source).into();
}

pub(crate) fn matches(left: &str, right: &str) -> bool {
    normalize(left) == normalize(right)
}

/// Whether the models of a bank, by id and name, include the one a control
/// takes for degraded.
pub(crate) fn lm_contains(models: &Value, value: &Value) -> bool {
    let target = target(value);
    models.as_array().into_iter().flatten().any(|model| {
        let (id, name) = (string(&model["id"]), string(&model["name"]));
        !name.contains('/') && (matches(id, target) || matches(name, target))
    })
}

/// Whether the bank a job used was scored by the files upstream scored its data
/// with. Its verdict is shown either way, but only then may it mark an account,
/// clear a mark or prove a recovery. A version that says nothing of it is from
/// before the two could differ.
pub fn scored_as_upstream(bank_version: &Value) -> bool {
    bank_version["compat"]["exact"] != false
}

/// The verdict of a finished job: `degraded`, `normal` or `unavailable`.
pub fn classify(job: &Value) -> Value {
    let unknown = |reason: &str| json!({"outcome":"unavailable","reason":reason,"basis":null,"group_indexes":[]});
    let report = &job["report"];
    let planned = integer(&job["planned_groups"]).unwrap_or(1);
    let groups = job["groups"].as_array().map_or(&[][..], Vec::as_slice);
    if job["status"] != "completed"
        || !matches!(planned, 1 | 3)
        || groups.len() != planned as usize
        || integer(&report["used_outputs"]) != Some(planned)
        || groups.iter().any(|group| {
            group["status"] != "completed"
                || group["uncertain"] == true
                || group["retryable"] == true
                || truthy(&group["error"])
                || integer(&group["report"]["used_outputs"]) != Some(1)
        })
    {
        return unknown("所选采样未完整有效完成");
    }
    if relaxed(job) {
        let single = |report: &Value| {
            report["merged_class"] != true && members(report).is_some_and(|m| m.len() == 1)
        };
        // Only complete answers prove or disprove the configured target.
        if groups
            .iter()
            .any(|group| group["transport_complete"] != true)
        {
            return unknown("采样回答未完整结束，已保留原状态");
        }
        if !matches!(string(&report["decision"]), "partial" | "scored")
            || !single(report)
            || !groups.iter().all(|group| single(&group["report"]))
        {
            return unknown("采样结果无法明确识别模型，已保留原状态");
        }
        let degraded = matches(string(&report["prediction"]), target(job));
        return json!({"outcome":if degraded {"degraded"} else {"normal"},"reason":"","basis":"aggregate","group_indexes":[]});
    }
    let requested = job["forwarded_model"]
        .as_str()
        .filter(|model| !model.is_empty())
        .unwrap_or_else(|| string(&job["requested_model"]));
    let Some(aggregate) = downgraded(requested, report) else {
        return unknown("汇总结果无法明确判断，已保留原状态");
    };
    if groups
        .iter()
        .any(|group| downgraded(requested, &group["report"]).is_none())
    {
        return unknown("存在合并类别、未知型号或无法判断的样本，已保留原状态");
    }
    let requested_family = family(&normalize(requested));
    let lower = groups
        .iter()
        .filter(|group| {
            members(&group["report"]).is_some_and(|models| {
                models
                    .iter()
                    .all(|model| family(&normalize(model)) < requested_family)
            })
        })
        .map(|group| group["index"].clone())
        .collect::<Vec<_>>();
    let basis = if lower.is_empty() {
        "aggregate"
    } else {
        "sample_family"
    };
    let degraded = aggregate || !lower.is_empty();
    json!({"outcome":if degraded {"degraded"} else {"normal"},"reason":"","basis":basis,"group_indexes":lower})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(model: &str, used_outputs: usize) -> Value {
        json!({"prediction":model,"prediction_name":model,"used_outputs":used_outputs,"decision":if used_outputs == 1 {"partial"} else {"scored"},"probability":null,"merged_class":false})
    }

    fn lm_job(models: &[&str], aggregate: &str) -> Value {
        json!({"engine":ENGINE,"status":"completed","planned_groups":models.len(),"requested_model":"gpt-6-sol","report":report(aggregate, models.len()),"groups":models.iter().enumerate().map(|(i,m)|json!({"index":i+1,"status":"completed","error":"","transport_complete":true,"report":report(m, 1)})).collect::<Vec<_>>()})
    }

    fn relaxed_job(models: &[&str], aggregate: &str, target: &str) -> Value {
        let mut job = lm_job(models, aggregate);
        job["verdict_mode"] = "relaxed".into();
        job["degraded_model_id"] = target.into();
        job
    }

    fn assert_unavailable(job: &Value, case: &str) {
        let verdict = classify(job);
        assert_eq!(verdict["outcome"], "unavailable", "{case}");
        assert_ne!(verdict["reason"], "", "{case}");
        assert!(verdict["basis"].is_null(), "{case}");
        assert_eq!(verdict["group_indexes"], json!([]), "{case}");
    }

    #[test]
    fn mixed_family_uses_complete_groups_and_same_family_uses_aggregate() {
        let mut mixed = lm_job(&["gpt-6-sol", "grok-4.7", "claude-sonnet-5"], "gpt-6-sol");
        let expected =
            json!({"outcome":"degraded","reason":"","basis":"sample_family","group_indexes":[2]});
        assert_eq!(classify(&mixed), expected);
        // A mapped account is compared with the model it forwards to.
        mixed["requested_model"] = "fixture-mapped-alias".into();
        assert_unavailable(&mixed, "unmapped alias");
        mixed["forwarded_model"] = "gpt-6-sol".into();
        assert_eq!(classify(&mixed), expected);
        for (aggregate, outcome) in [("gpt-6-sol", "normal"), ("gpt-6-luna", "degraded")] {
            let job = lm_job(&["gpt-6-luna", "gpt-6-sol", "gpt-6-sol"], aggregate);
            assert_eq!(
                classify(&job),
                json!({"outcome":outcome,"reason":"","basis":"aggregate","group_indexes":[]})
            );
        }
        assert_eq!(
            classify(&lm_job(&["grok-4.7"], "grok-4.7"))["group_indexes"],
            json!([1])
        );
    }

    #[test]
    fn an_unknown_or_incomplete_sample_vetoes_even_a_degraded_aggregate() {
        let original = lm_job(&["gpt-6-luna", "grok-4.7", "gpt-6-sol"], "gpt-6-luna");
        for (pointer, value) in [
            ("/status", json!("running")),
            ("/groups/0/status", json!("failed")),
            ("/groups/0/uncertain", json!(true)),
            ("/groups/0/retryable", json!(true)),
            ("/groups/0/error", json!("fixture failure")),
            ("/groups/0/report/prediction", json!("gpt-custom-alias")),
            ("/groups/0/report/prediction_name", json!("unknown/merged")),
            ("/groups/0/report/decision", json!("not_model")),
            ("/groups/0/report/used_outputs", json!(0)),
            ("/report/prediction", json!("unknown-fixture")),
            ("/report/used_outputs", json!(2)),
        ] {
            let mut job = original.clone();
            let (parent, key) = pointer.rsplit_once('/').unwrap();
            job.pointer_mut(parent).unwrap()[key] = value;
            assert_unavailable(&job, pointer);
        }
        let mut short = original.clone();
        short["groups"].as_array_mut().unwrap().pop();
        assert_unavailable(&short, "missing group");
        // A cut-off answer that scored is still a sample.
        let mut truncated = original;
        truncated["groups"][0]["transport_complete"] = false.into();
        assert_eq!(classify(&truncated)["outcome"], "degraded");
    }

    #[test]
    fn known_merged_candidates_need_every_member_lower() {
        for (requested, outcome) in [
            ("claude-sonnet-5", "degraded"),
            ("gpt-6.1-astra", "degraded"),
            ("gpt-6-astra", "unavailable"),
            ("gpt-6-sol", "unavailable"),
        ] {
            let mut job = lm_job(&["gpt-6-astra"], "gpt-6-astra");
            for pointer in ["/report", "/groups/0/report"] {
                let report = job.pointer_mut(pointer).unwrap();
                report["prediction_name"] = "gpt-6-astra/6.1-sol".into();
                report["merged_class"] = true.into();
            }
            job["requested_model"] = requested.into();
            assert_eq!(classify(&job)["outcome"], outcome, "{requested}");
            job["verdict_mode"] = "relaxed".into();
            job["degraded_model_id"] = "gpt-6-astra".into();
            assert_unavailable(&job, "relaxed never reads a merged identity");
        }
    }

    #[test]
    fn relaxed_checks_only_the_target_and_complete_samples() {
        let models = ["gpt-5.6-luna"; 3];
        for (target, outcome) in [(" GPT-5.6-LUNA ", "degraded"), ("grok-4.7", "normal")] {
            assert_eq!(
                classify(&relaxed_job(&models, "gpt-5.6-luna", target))["outcome"],
                outcome
            );
        }
        // An identity the hierarchy does not rank is still a plain non-match here.
        assert_eq!(
            classify(&relaxed_job(&["qwen-3"], "qwen-3", "gpt-5.6-luna"))["outcome"],
            "normal"
        );
        let original = relaxed_job(&models, "gpt-5.6-luna", "gpt-5.6-luna");
        for (pointer, value) in [
            ("/status", json!("running")),
            ("/groups/2/status", json!("cancelled")),
            ("/groups/2/uncertain", json!(true)),
            ("/groups/2/transport_complete", json!(false)),
            ("/groups/2/report/merged_class", json!(true)),
            (
                "/groups/2/report/prediction_name",
                json!("gpt-6-astra/6.1-sol"),
            ),
            ("/report/merged_class", json!(true)),
            ("/report/decision", json!("unscorable")),
            ("/report/used_outputs", json!(2)),
        ] {
            let mut job = original.clone();
            let (parent, key) = pointer.rsplit_once('/').unwrap();
            job.pointer_mut(parent).unwrap()[key] = value;
            assert_unavailable(&job, pointer);
        }
    }

    #[test]
    fn a_compatible_bank_shows_its_verdict_and_decides_nothing() {
        let mut recheck = lm_job(&["gpt-6-sol"], "gpt-6-sol");
        recheck["automatic"] = true.into();
        recheck["degradation_recheck"] = true.into();
        // A job from before the mark existed acts like one scored as upstream scores.
        for (exact, acts) in [
            (Value::Null, true),
            (json!(true), true),
            (json!(false), false),
        ] {
            recheck["bank_version"] = json!({"revision":"1".repeat(40),"compat":{"exact":exact,"sdk":"0.4.0","upstream_sdk":"9.8.7"}});
            assert_eq!(classify(&recheck)["outcome"], "normal");
            assert_eq!(scored_as_upstream(&recheck["bank_version"]), acts);
            assert_eq!(crate::degradation_rechecks::normal_result(&recheck), acts);
        }
        assert!(scored_as_upstream(&Value::Null));
        recheck["bank_version"] = Value::Null;
        recheck["groups"][0]["status"] = "failed".into();
        assert!(!crate::degradation_rechecks::normal_result(&recheck));
    }

    #[test]
    fn model_hierarchy_ranks_families_then_tiers_then_versions() {
        for (requested, predicted, expected) in [
            // The legacy target is lower than every other GPT but not than itself.
            ("gpt-6-luna", "gpt-5.6-luna", Some(true)),
            ("gpt-6-astra", "gpt-5.6-luna", Some(true)),
            ("gpt-5.6-luna", "gpt-5.6-luna", Some(false)),
            ("gpt-6-terra", "gpt-5.6-luna", Some(true)),
            ("gpt-6-astra", "gpt-6-sol", Some(true)),
            ("gpt-6-sol", "gpt-6-luna", Some(true)),
            ("gpt-6-sol", "gpt-6-astra", Some(false)),
            ("gpt-6.1-sol", "gpt-6-astra", Some(false)),
            ("gpt-6.1-sol", "gpt-5.6-sol", Some(false)),
            ("gpt-5.6-sol", "gpt-6-sol", Some(false)),
            ("gpt-6-luna", "gpt-5.9-sol", Some(false)),
            ("gpt-6.1-astra", "gpt-6-astra", Some(true)),
            ("gpt-6-astra", "gpt-6.0-astra", Some(false)),
            ("  GPT-6-Sol \t", "gpt-6-sol", Some(false)),
            ("gpt-6.0.0-sol", "gpt-06-sol", Some(false)),
            ("gpt-6-sol", "", None),
            ("", " GPT-5.6-LUNA ", None),
            ("gpt-6-sol", "gpt-5.6-terra", None),
            ("gpt-6-terra", "gpt-6-luna", None),
            ("gpt-6-sol", "gpt-5.5", None),
            ("gpt-6-unknown", "gpt-6-luna", None),
            ("gpt-6.-sol", "gpt-5-sol", None),
            ("gpt-6-sol", "gpt-５-sol", None),
            ("gpt-6-sol", "prefix-gpt-5-sol", None),
            ("gpt-6-sol", "gpt-5-sol-extra", None),
            (
                "gpt-184467440737095516160-astra",
                "gpt-184467440737095516159-astra",
                Some(true),
            ),
            ("claude-opus-4-8", "claude-sonnet-5", Some(true)),
            ("claude-sonnet-5", "claude-opus-4.6", Some(false)),
            ("claude-opus-4.6", "claude-opus-4.5", Some(true)),
            (
                "claude-3-5-sonnet-20241022",
                "claude-sonnet-3.5",
                Some(false),
            ),
            (
                "claude-3-5-sonnet-20241022",
                "claude-sonnet-3.4",
                Some(true),
            ),
            ("claude-opus-4.8", "claude-fable-5", None),
            ("claude-fable-5-2", "claude-fable-5.2", Some(false)),
            ("claude-fable-5", "gpt-6-astra", Some(true)),
            ("claude-sonnet-5", "gpt-5.6-luna", Some(true)),
            ("gpt-6-sol", "claude-sonnet-5", Some(false)),
            ("gpt-6-astra", "grok-4.7", Some(true)),
            ("gpt-5.4", "grok-4.7", Some(true)),
            ("grok-4.20", "grok-4.3", Some(true)),
            ("grok-4.7-fast", "grok-4.6-fast", Some(true)),
            ("grok-4.7-fast", "grok-4.6-code", None),
            ("grok-4.7", "grok-4.6-fast", None),
            ("grok-4.7", "deepseek-v4.1-pro", Some(true)),
            ("deepseek-v4", "grok-4", Some(false)),
            ("deepseek-v4", "deepseek-v3", None),
            ("deepseek-v4.1-pro", "deepseek-v4-flash", Some(true)),
            ("deepseek-v4.1-flash", "deepseek-v4-pro", Some(false)),
            ("deepseek-v4.1-flash", "deepseek-v4-flash", Some(true)),
            ("deepseek-v4-pro-0813", "deepseek-v4-pro", Some(false)),
            ("deepseek-v4.1.3-pro", "deepseek-v4.1.2-pro", Some(false)),
            ("claude-custom-alias", "gpt-6-sol", None),
            ("gpt-6-sol", "grok-alias", None),
            ("router-alias", "gpt-5.6-luna", None),
            ("router-alias", "router-alias", None),
            ("gpt-6-sol", "qwen-3", None),
        ] {
            assert_eq!(
                compare_models(requested, predicted),
                expected,
                "{requested} / {predicted}"
            );
        }
    }

    #[test]
    fn invalid_reports_are_rejected_without_panicking() {
        for report in [
            Value::Null,
            json!({}),
            json!({"used_outputs":0,"prediction":LEGACY_DEGRADED_MODEL}),
            json!({"used_outputs":1,"prediction":" \t"}),
            json!({"used_outputs":1,"prediction":42}),
            json!({"used_outputs":1,"prediction":"gpt-6-sol","decision":"unscorable"}),
            json!({"used_outputs":1,"prediction":"gpt-6-sol","decision":"not_model"}),
        ] {
            assert!(!valid_report(&report));
        }
        assert!(valid_report(
            &json!({"used_outputs":1,"prediction":"gpt-6-sol"})
        ));
        assert!(valid_report(
            &json!({"used_outputs":"1","prediction":"gpt-6-sol"})
        ));
    }

    #[test]
    fn example_connection_default_matches_shared_constant() {
        let example = include_str!("../../.env.example");
        assert_eq!(
            example
                .lines()
                .find_map(|line| line.strip_prefix("OAUTH_RECOVERY_TEST_MODEL_ID=")),
            Some(LEGACY_DEGRADED_MODEL)
        );
        assert_eq!(crate::model_detection::defaults()["model_id"], "gpt-6-luna");
    }
}
