use crate::{
    compat::{integer, string, truthy},
    error::{Error, Result},
    model_target,
    model_test_stream::{self, Failure, Progress},
    model_tests::{error_text, Context, ModelTests},
    model_verdict::{classify, scored_as_upstream, valid_report},
};
use futures_util::{stream::FuturesUnordered, StreamExt};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

struct Run {
    groups: Mutex<Vec<Value>>,
    returned: Mutex<BTreeSet<String>>,
    attempts: AtomicUsize,
    fatal: Mutex<Option<Failure>>,
    analysis: tokio::sync::Mutex<()>,
    started: Instant,
}
impl Run {
    fn stopped(&self) -> bool {
        self.fatal
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }
}
/// Closes what a stop leaves open. What became of a request in flight is not known.
pub(crate) fn cancel_open_groups(groups: &mut Value) {
    for group in groups.as_array_mut().into_iter().flatten() {
        let status = string(&group["status"]);
        if matches!(
            status,
            "queued" | "running" | "receiving" | "retrying" | "analyzing"
        ) {
            let uncertain = matches!(status, "running" | "receiving");
            group["status"] = "cancelled".into();
            group["retryable"] = false.into();
            group["uncertain"] = uncertain.into();
        }
    }
}
async fn score(
    context: &Arc<Context>,
    samples: BTreeMap<usize, String>,
) -> std::result::Result<Value, Failure> {
    let context = context.clone();
    match crate::supervision::join(tokio::task::spawn_blocking(move || {
        context.analyze(&samples)
    }))
    .await
    {
        Ok(Ok(report)) => Ok(report),
        _ => Err(Failure::new("internal_error", false)),
    }
}
impl ModelTests {
    fn group(&self, id: &str, run: &Run, index: usize, changes: Value) -> Result<()> {
        let display_only = changes.get("status").is_none()
            || matches!(
                string(&changes["status"]),
                "running" | "receiving" | "analyzing"
            );
        let mut groups = run.groups.lock().unwrap_or_else(|e| e.into_inner());
        groups[index]
            .as_object_mut()
            .ok_or_else(Error::internal)?
            .extend(changes.as_object().cloned().ok_or_else(Error::internal)?);
        let changes = json!({
            "groups": *groups,
            "attempts": run.attempts.load(Ordering::Acquire),
            "duration_ms": run.started.elapsed().as_millis(),
        });
        if display_only {
            self.display_progress(id, changes)
        } else {
            self.update(id, changes).map(|_| ())
        }
    }
    pub(crate) async fn run(
        &self,
        job: Value,
        context: Arc<Context>,
        prepared_row: Option<Value>,
    ) -> Result<()> {
        let id = string(&job["id"]);
        let aid = integer(&job["account_id"]).ok_or_else(Error::internal)?;
        let mut groups = job["groups"]
            .as_array()
            .cloned()
            .ok_or_else(Error::internal)?;
        // A retry sends the groups put back in the queue, and one whose sample
        // did not outlive a restart. The other failures are final.
        let pending = {
            let samples = context.samples.lock().unwrap_or_else(|e| e.into_inner());
            (0..groups.len())
                .filter(|index| {
                    groups[*index]["status"] != "failed" && !samples.contains_key(index)
                })
                .collect::<Vec<_>>()
        };
        for index in &pending {
            groups[*index]["expected"] = context.challenges[*index].0.into();
        }
        let run = Arc::new(Run {
            groups: Mutex::new(groups),
            returned: Mutex::new(
                job["returned_models"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect(),
            ),
            attempts: AtomicUsize::new(0),
            fatal: Mutex::new(None),
            analysis: tokio::sync::Mutex::new(()),
            started: Instant::now(),
        });
        let client = context
            .target
            .client()
            .map_err(|_| Error::new(502, "账号代理或连接不可用"))?;
        let group_slots = Arc::new(tokio::sync::Semaphore::new(
            integer(&job["concurrency"]).unwrap_or(1).clamp(1, 3) as usize,
        ));
        {
            let mut children = pending
                .into_iter()
                .map(|index| {
                    self.sample(
                        &job,
                        context.clone(),
                        run.clone(),
                        index,
                        &client,
                        group_slots.clone(),
                        prepared_row.clone(),
                    )
                })
                .collect::<FuturesUnordered<_>>();
            while let Some(result) = children.next().await {
                result?;
                if run.stopped() {
                    break;
                }
            }
        }
        let fatal = run.fatal.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let mut groups = json!(*run.groups.lock().unwrap_or_else(|e| e.into_inner()));
        cancel_open_groups(&mut groups);
        let mut current = self.get(id)?;
        let any = |test: fn(&Value) -> bool| groups.as_array().into_iter().flatten().any(test);
        let retryable = fatal.is_none()
            && any(|g| g["status"] == "failed" && g["retryable"] == true && g["uncertain"] != true);
        let uncertain = any(|g| g["uncertain"] == true);
        let status = if fatal.is_none() && valid_report(&current["report"]) {
            "completed"
        } else {
            "failed"
        };
        let (error, error_code) = if status == "completed" {
            (json!(""), Value::Null)
        } else if let Some(fatal) = &fatal {
            (error_text(fatal.code).into(), fatal.code.into())
        } else if let Some(group) = groups
            .as_array()
            .into_iter()
            .flatten()
            .find(|g| g["status"] == "failed")
        {
            (group["error"].clone(), group["error_code"].clone())
        } else {
            (
                "有效样本不足，无法识别".into(),
                "model_analysis_insufficient".into(),
            )
        };
        current["status"] = status.into();
        current["groups"] = groups;
        current["classification"] = classify(&current);
        let mut disposition = Value::Null;
        if current["automatic"] == true
            && current["classification"]["outcome"] == "degraded"
            && scored_as_upstream(&current["bank_version"])
        {
            disposition = self
                .hooks
                .verdict(current.clone(), current["report"].clone())
                .await
                .unwrap_or_else(|error| {
                    json!({"status":"overridden","reason":crate::security::safe_error(&error.detail,200)})
                });
            if disposition.is_object() {
                for key in ["basis", "group_indexes"] {
                    disposition[key] = current["classification"][key].clone();
                }
            }
        }
        let reason = if truthy(&disposition) {
            "automatic_degradation"
        } else if fatal.is_some() {
            "fatal_error"
        } else {
            "samples_finished"
        };
        let probe =
            current["tokenizer_probe"] == true && fatal.is_none() && !truthy(&current["tokenizer"]);
        let changes = json!({
            "status": if probe { "running" } else { status },
            "phase": if probe { "tokenizer" } else { "finished" },
            "error": error,
            "error_code": error_code,
            "uncertain": uncertain,
            "can_retry": retryable,
            "completion_reason": reason,
            "automatic_disposition": disposition,
            "classification": current["classification"],
            "groups": current["groups"],
            "completed_at": crate::compat::datetime((self.clock)()),
            "duration_ms": run.started.elapsed().as_millis(),
            "attempts": run.attempts.load(Ordering::Acquire),
        });
        self.update(id, changes)?;

        if probe {
            self.display_progress(
                id,
                json!({"tokenizer":{"status":"running","requests":0,"report":null}}),
            )?;
            if let Err(error) = self.run_tokenizer(&current, context.clone()).await {
                self.display_progress(
                    id,
                    json!({"tokenizer":{"status":"failed","error":crate::security::safe_error(&error.detail,200)}}),
                )?;
            }
            self.update(id,json!({"status":status,"phase":"finished","completed_at":crate::compat::datetime((self.clock)()),"duration_ms":run.started.elapsed().as_millis()}))?;
        }
        self.actions.audit(
            "model_test_result",
            json!({
                "account_id": aid,
                "job_id": id,
                "status": status,
                "attempts": run.attempts.load(Ordering::Acquire),
                "valid_groups": current["valid_groups"],
                "completion_reason": reason,
                "engine": current["engine"],
                "sample_count": current["planned_groups"],
                "resource_revision": current["resource_revision"],
                "analysis_status": current["report"]["decision"],
                "classification": current["classification"],
                "disposition_basis": disposition["basis"],
            }),
        );
        self.contexts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|key, old| key == id && retryable || old.row["id"] != aid);
        Ok(())
    }
    #[expect(
        clippy::too_many_arguments,
        reason = "Pass the first prepared account through to its sample"
    )]
    async fn sample(
        &self,
        job: &Value,
        context: Arc<Context>,
        run: Arc<Run>,
        index: usize,
        client: &reqwest::Client,
        group_slots: Arc<tokio::sync::Semaphore>,
        prepared_row: Option<Value>,
    ) -> Result<()> {
        let id = string(&job["id"]);
        let started = Instant::now();
        let result = self
            .sample_inner(
                job,
                context,
                run.clone(),
                index,
                client,
                group_slots,
                started,
                prepared_row,
            )
            .await;
        if let Err(failure) = result {
            if run.groups.lock().unwrap_or_else(|e| e.into_inner())[index]["status"] != "failed" {
                self.group(
                    id,
                    &run,
                    index,
                    json!({
                        "status":"failed", "error":error_text(failure.code), "error_code":failure.code, "retryable":false,
                        "uncertain":failure.uncertain, "duration_ms":started.elapsed().as_millis()
                    }),
                )?;
            }
            *run.fatal.lock().unwrap_or_else(|e| e.into_inner()) = Some(failure);
        }
        run.groups.lock().unwrap_or_else(|e| e.into_inner())[index]["duration_ms"] =
            json!(started.elapsed().as_millis());
        Ok(())
    }
    #[expect(
        clippy::too_many_arguments,
        reason = "A sample owns independent job, cancellation, concurrency and timing contexts"
    )]
    async fn sample_inner(
        &self,
        job: &Value,
        context: Arc<Context>,
        run: Arc<Run>,
        index: usize,
        client: &reqwest::Client,
        group_slots: Arc<tokio::sync::Semaphore>,
        started: Instant,
        mut prepared_row: Option<Value>,
    ) -> std::result::Result<(), Failure> {
        let internal = |_: Error| Failure::new("internal_error", false);
        let id = string(&job["id"]);
        let aid = integer(&job["account_id"]).ok_or_else(|| internal(Error::internal()))?;
        let prompt = &context.challenges[index].1;
        for attempt in 0..3 {
            let permit = match group_slots.clone().try_acquire_owned() {
                Ok(permit) => permit,
                Err(_) => {
                    prepared_row = None;
                    group_slots
                        .clone()
                        .acquire_owned()
                        .await
                        .map_err(|_| Failure::new("internal_error", false))?
                }
            };
            if run.stopped() {
                return Ok(());
            }
            let prepared = prepared_row.is_some();
            let latest = if job["automatic"] == true {
                self.hooks
                    .guard(self.get(id).map_err(internal)?, prepared_row.take())
                    .await
                    .map_err(|_| Failure::new("account_changed", false))?
            } else if let Some(row) = prepared_row.take() {
                row
            } else {
                model_target::account(&self.actions, aid)
                    .await
                    .map_err(internal)?
            };
            if (!prepared || job["recovery_context"]["consume"] == true)
                && model_target::signature(&latest) != model_target::signature(&context.row)
                || !prepared
                    && context.owner["id"] != aid
                    && model_target::signature(
                        &model_target::account(
                            &self.actions,
                            integer(&context.owner["id"]).unwrap(),
                        )
                        .await
                        .map_err(internal)?,
                    ) != model_target::signature(&context.owner)
            {
                return Err(Failure::new("account_changed", false));
            }
            if self.actions.supervisor.is_stopping() {
                return Err(Failure::new("internal_error", false));
            }
            if job["automatic"] == true && run.attempts.load(Ordering::Acquire) == 0 {
                self.hooks
                    .register_dispatch(&self.get(id).map_err(internal)?)
                    .map_err(internal)?;
            }
            run.attempts.fetch_add(1, Ordering::AcqRel);
            self.group(
                id,
                &run,
                index,
                json!({
                    "status": "running",
                    "attempts": attempt+1,
                    "error": "",
                    "error_code": null,
                    "ttft_ms": null,
                    "retryable": false,
                    "uncertain": false,
                    "report": null,
                    "started_at": crate::compat::datetime((self.clock)()),
                    "diagnostics": {},
                }),
            )
            .map_err(internal)?;
            // A cancellation takes hold only where the job waits, and a connection
            // that is ready at once would send before that.
            tokio::task::yield_now().await;

            self.actions.audit("model_test_attempt",
                json!({"account_id":aid,"job_id":id,"group":index+1,"attempt":attempt+1,"engine":job["engine"],"sample_count":job["planned_groups"],"resource_revision":job["resource_revision"]}),
            );
            let callback: Progress = {
                let this = self.clone();
                let id = id.to_owned();
                let run = run.clone();
                Arc::new(move |changes| {
                    let this = this.clone();
                    let id = id.clone();
                    let run = run.clone();
                    Box::pin(async move { this.group(&id, &run, index, changes) })
                })
            };
            let mut diagnostics = json!({});
            let received = tokio::time::timeout(
                Duration::from_secs(180),
                model_test_stream::execute(
                    &context.target,
                    prompt,
                    client,
                    &|request_id| self.sent(aid, request_id),
                    Some(callback),
                    &mut diagnostics,
                ),
            )
            .await
            .unwrap_or_else(|_| Err(Failure::new("timeout", false)));
            let mut transport = diagnostics.clone();
            transport.as_object_mut().unwrap().extend(
                json!({"account_id":aid,"job_id":id,"group":index+1,"attempt":attempt+1,"engine":job["engine"],"sample_count":job["planned_groups"],"resource_revision":job["resource_revision"]})
                    .as_object()
                    .unwrap()
                    .clone(),
            );
            self.actions.audit("model_test_transport", transport);
            match received {
                Ok((text, model)) => {
                    if let Some(model) =
                        model.filter(|v| crate::account_templates::MODEL_ID.is_match(v))
                    {
                        run.returned
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(model);
                    }
                    return self
                        .analyze_sample(job, context, run, index, text, started, diagnostics)
                        .await;
                }
                Err(failure) => {
                    // A missing terminal can represent a billed request. Only a
                    // definite upstream rejection is sent again.
                    let retryable = failure.retryable && !failure.uncertain;
                    let again = retryable && attempt < 2;
                    self.group(
                        id,
                        &run,
                        index,
                        json!({
                            "status": if again { "retrying" } else { "failed" },
                            "error": error_text(failure.code),
                            "error_code": failure.code,
                            "retryable": retryable,
                            "uncertain": failure.uncertain,
                            "diagnostics": diagnostics,
                            "duration_ms": started.elapsed().as_millis(),
                        }),
                    )
                    .map_err(internal)?;
                    // Other failures end this group alone.
                    if matches!(failure.code, "client_restricted" | "internal_error") {
                        return Err(failure);
                    }
                    if !again {
                        return Ok(());
                    }
                }
            }
            drop(permit);
            tokio::time::sleep(Duration::from_secs([1, 3][attempt])).await;
        }
        Ok(())
    }
    #[expect(
        clippy::too_many_arguments,
        reason = "A received sample is recorded with its own timing and diagnostics"
    )]
    async fn analyze_sample(
        &self,
        job: &Value,
        context: Arc<Context>,
        run: Arc<Run>,
        index: usize,
        text: String,
        started: Instant,
        diagnostics: Value,
    ) -> std::result::Result<(), Failure> {
        let id = string(&job["id"]);
        let internal = |_: Error| Failure::new("internal_error", false);
        self.group(
            id,
            &run,
            index,
            json!({"status":"analyzing","duration_ms":started.elapsed().as_millis(),"diagnostics":diagnostics}),
        )
        .map_err(internal)?;
        let _analysis = run.analysis.lock().await;
        let analysis_started = Instant::now();
        let report = score(&context, BTreeMap::from([(index, text.clone())])).await?;
        let valid = valid_report(&report);
        let mut group = json!({
            "status": if valid { "completed" } else { "failed" },
            "error": if valid { "" } else { "样本未通过 LM Detector 校验，请查看评分诊断" },
            "error_code": (!valid).then_some("model_analysis_insufficient"),
            "retryable": !valid,
            "transport_complete": matches!(
                string(&diagnostics["end_reason"]),
                "completed" | "stop" | "done" | "end_turn" | "stop_sequence" | "message_stop"
            ),
            "report": report,
        });
        let mut changes = json!({
            "attempts": run.attempts.load(Ordering::Acquire),
            "returned_models": *run.returned.lock().unwrap_or_else(|e| e.into_inner()),
        });
        // Only samples that passed on their own make up the aggregate.
        if valid {
            let samples = {
                let mut samples = context.samples.lock().unwrap_or_else(|e| e.into_inner());
                samples.insert(index, text);
                samples.clone()
            };
            changes["completed_groups"] = samples.len().into();
            changes["valid_groups"] = samples.len().into();
            changes["report"] = if samples.len() > 1 {
                score(&context, samples).await?
            } else {
                group["report"].clone()
            };
        }
        group["analysis_ms"] = json!(analysis_started.elapsed().as_millis());
        group["duration_ms"] = json!(started.elapsed().as_millis());
        changes["duration_ms"] = json!(run.started.elapsed().as_millis());
        let mut groups = run.groups.lock().unwrap_or_else(|e| e.into_inner());
        groups[index]
            .as_object_mut()
            .ok_or_else(|| internal(Error::internal()))?
            .extend(group.as_object().unwrap().clone());
        changes["groups"] = json!(*groups);
        self.update(id, changes).map(|_| ()).map_err(internal)
    }
}
