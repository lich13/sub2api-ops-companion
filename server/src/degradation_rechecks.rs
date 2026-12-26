use crate::{
    compat::{datetime, integer, operation_versions, string},
    error::{Error, Result},
    model_detection::Detection,
    model_verdict::{classify, scored_as_upstream},
    security::safe_error,
};
use serde_json::{json, Value};

pub fn owns_pause(value: &Value) -> bool {
    value["hold"] == true
        && value["disposition"]["status"] == "completed"
        && value["disposition"]["schedule_verified"] == true
}
/// Whether a recheck may clear the mark.
pub fn normal_result(job: &Value) -> bool {
    job["automatic"] == true
        && job["degradation_recheck"] == true
        && classify(job)["outcome"] == "normal"
        && scored_as_upstream(&job["bank_version"])
}
impl Detection {
    pub fn recheck_target_changed(&self, row: &Value, value: &Value, context: &Value) -> bool {
        !row.is_object()
            || value["enabled"] != true
            || row["schedulable"] != true
            || operation_versions(row)["model_test"] != context["recheck_account_version"]
            || row["schedulable"] != context["recheck_schedulable"]
    }
    pub async fn complete_recheck(&self, job: &Value) -> Result<Value> {
        if !normal_result(job) {
            return Ok(Value::Null);
        }
        let id = integer(&job["account_id"]).ok_or_else(Error::invalid)?;
        let _control = self.actions.locks.control(id).await;
        let value = self.control(id)?;
        if value["recheck_recovery"]["job_id"] == job["id"]
            && value["recheck_recovery"]["status"] == "completed"
        {
            return Ok(value["recheck_recovery"].clone());
        }
        let row = crate::model_target::account(&self.actions, id).await?;
        let report = &job["report"];
        let mut receipt = json!({
            "status": "completed",
            "job_id": job["id"],
            "generation": job["detection_generation"],
            "mark_version": job["detection_mark_version"],
            "mark_cleared": false,
            "recheck_account_version": job["recheck_account_version"],
            "recheck_schedulable": job["recheck_schedulable"],
            "created_at": datetime(self.now()),
            "model_id": job["requested_model"],
            "engine":job["engine"],"sample_count":job["planned_groups"],"basis":job["classification"]["basis"],
            "prediction": report["prediction"],
            "probability": report["probability"],
            "valid_groups": report["used_outputs"],
        });
        let mark = self.mark(id)?;
        if value["generation"] != receipt["generation"]
            || self.recheck_target_changed(&row, &value, &receipt)
            || mark["version"] != receipt["mark_version"]
        {
            return Err(Error::new(409, "账号或人工操作已变化，旧复查不再解除标记"));
        }
        let reason = self.reason(&row, &mark, true).await?;
        if !reason.is_empty() {
            return Err(Error::new(409, reason));
        }
        let verified = self.capacity.store.set_mark(
            id,
            false,
            string(&mark["version"]),
            self.now(),
            receipt["job_id"].as_str(),
        )?;
        let now = datetime(self.now());
        receipt.as_object_mut().unwrap().extend(
            json!({
                "status": "completed",
                "mark_cleared": true,
                "mark_version_after": verified["version"],
                "completed_at": now,
                "reason": "检测恢复正常，已取消降智标记",
            })
            .as_object()
            .unwrap()
            .clone(),
        );

        if let Err(error) = self.store.transaction(|data| {
            let current = &mut data["accounts"][id.to_string()];
            if current["generation"] != receipt["generation"] {
                return Err(Error::new(409, "人工操作已替代复查结果"));
            }
            current["recheck_recovery"] = receipt.clone();
            if !data["disposition_notifications"].is_object() {
                data["disposition_notifications"] = json!({});
            }
            let events = data["disposition_notifications"].as_object_mut().unwrap();
            for event in events.values_mut() {
                if event["account_id"] == id
                    && event["kind"] != "recovered"
                    && matches!(string(&event["status"]), "queued" | "retry")
                {
                    event["status"] = "suppressed".into();
                    event["reason"] = "degradation_recovered".into();
                }
            }

            events
                .entry(string(&receipt["job_id"]).to_owned())
                .or_insert_with(|| {
                    json!({
                        "kind": "recovered",
                        "job_id": receipt["job_id"],
                        "account_id": id,
                        "account_name": safe_error(&row["name"], 120),
                        "account_type": row["type"],
                        "generation": receipt["generation"],
                        "mark_version": verified["version"],
                        "model_id": receipt["model_id"],
                        "prediction": receipt["prediction"],
                        "engine":receipt["engine"],"sample_count":receipt["sample_count"],"basis":receipt["basis"],
                        "probability": receipt["probability"],
                        "valid_groups": receipt["valid_groups"],
                        "schedulable": row["schedulable"],
                        "triggers": ["scheduled"],
                        "created_at": now,
                        "next_at": now,
                        "attempts": 0,
                        "status": "queued",
                    })
                });
            crate::detection_dispatch::prune_disposition_notifications(data);
            Ok(())
        }) {
            eprintln!(
                "degradation_recheck_recovery_record_failed account_id={id} status={} detail={}",
                error.status.as_u16(),
                safe_error(&error.detail, 200)
            );
            return Err(error);
        }

        self.log_receipt(string(&receipt["job_id"]), "recovery", &receipt);
        self.audit(
            "model_detection_recovered",
            json!({
                "account_id":id, "job_id":receipt["job_id"], "mark_cleared":true,
                "schedulable":row["schedulable"]
            }),
        );
        Ok(receipt)
    }
}
