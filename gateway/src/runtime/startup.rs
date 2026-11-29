use super::{RuntimeInstance, ServerEvent, SessionController, model_info};
use crate::{
    domain::RuntimeSnapshot,
    omp::{self, Output, Runtime},
    storage,
};
use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::{path::Path, sync::Arc};

impl SessionController {
    pub(super) async fn ensure_runtime(self: &Arc<Self>) -> Result<(String, Arc<Runtime>)> {
        {
            let state = self.state.lock().await;
            if let Some(current) = state.runtime.as_ref() {
                ensure!(
                    current.process.alive(),
                    "previous runtime exit is not confirmed"
                );
                ensure!(
                    state
                        .projection
                        .as_ref()
                        .is_some_and(|p| p.phase == "ready"),
                    "runtime is not ready"
                );
                return Ok((current.generation.clone(), current.process.clone()));
            }
        }
        let session_id = self.state.lock().await.session.id.clone();
        self.store
            .run(move |store| super::leases::recover(store, &session_id))
            .await?;
        #[cfg(target_os = "linux")]
        let boot_id = omp::linux_boot_id()?;
        let permit = self
            .quota
            .clone()
            .try_acquire_owned()
            .context("OMP runtime limit reached")?;
        let session = { self.state.lock().await.session.clone() };
        let cwd = self.browser.validate(Path::new(&session.cwd))?;
        let lookup = session.id.clone();
        let expected_omp_id = self
            .store
            .run(move |store| store.adopted_omp_id(&lookup))
            .await?;
        if let Some(expected) = expected_omp_id.as_deref() {
            let source =
                crate::discovery::validate_mapping(&session, expected, self.browser.clone())
                    .await?;
            crate::discovery::ensure_resumable(&source, &self.executable, &self.args).await?;
            crate::history::history_page(&source.path, &session.id, None, 1).await?;
        }
        let generation = storage::id("run_");
        let reserve_session = session.id.clone();
        let reserve_generation = generation.clone();
        #[cfg(windows)]
        let job_name = format!("Global\\PinkCollab.{generation}");
        #[cfg(windows)]
        let job = crate::windows_job::Job::named(&job_name)?;
        ensure!(
            self.store
                .run(move |store| {
                    #[cfg(windows)]
                    {
                        store.reserve_runtime_in_job(
                            &reserve_session,
                            &reserve_generation,
                            &job_name,
                        )
                    }
                    #[cfg(not(windows))]
                    {
                        store.reserve_runtime(&reserve_session, &reserve_generation)
                    }
                })
                .await?,
            "previous runtime exit is not confirmed"
        );
        #[cfg(windows)]
        let spawned = Runtime::spawn_in_job(&self.executable, &self.args, &cwd, job);
        #[cfg(not(windows))]
        let spawned = Runtime::spawn(&self.executable, &self.args, &cwd);
        let (runtime, mut output) = match spawned {
            Ok(started) => started,
            Err(err) => {
                let release_session = session.id.clone();
                let release_generation = generation.clone();
                let _ = self
                    .store
                    .run(move |store| store.release_runtime(&release_session, &release_generation))
                    .await;
                return Err(err);
            }
        };
        #[cfg(target_os = "linux")]
        {
            let session_id = session.id.clone();
            let runtime_generation = generation.clone();
            let group_id = runtime.process_group_id();
            if let Err(error) = self
                .store
                .run(move |store| {
                    store.set_runtime_process_group(
                        &session_id,
                        &runtime_generation,
                        &boot_id,
                        group_id,
                    )
                })
                .await
            {
                // No command may reach an untracked process. A failed stop keeps the lease.
                if runtime.stop_confirmed().await.is_ok() {
                    let session_id = session.id.clone();
                    let generation = generation.clone();
                    self.store
                        .run(move |store| store.finish_runtime(&session_id, &generation))
                        .await?;
                }
                return Err(error);
            }
        }
        {
            let mut state = self.state.lock().await;
            ensure!(state.runtime.is_none(), "runtime started concurrently");
            state.runtime = Some(RuntimeInstance {
                generation: generation.clone(),
                process: runtime.clone(),
                _permit: permit,
            });
            state.projection = Some(RuntimeSnapshot {
                generation: generation.clone(),
                phase: "starting".into(),
                execution: "unknown".into(),
                activity: None,
                actual_model: None,
                pending_inputs: Vec::new(),
                work_timing: None,
                tokens_per_second: None,
            });
            state.work_clock = None;
            state.settled_revision = 0;
            state.local_timeline_failure = None;
            state.messages.clear();
            state.finalized_messages.clear();
            state.pending_tool_arguments.clear();
            state.dirty_messages.clear();
            state.published_messages.clear();
            state.removed_messages.clear();
            state.display_flush_scheduled = false;
        }
        {
            let mut state = self.state.lock().await;
            self.publish_state(&mut state);
            self.bus.publish(ServerEvent::Timeline {
                session_id: session.id.clone(),
                upsert: vec![],
                remove: vec![],
                reset: true,
            });
        }
        let controller = self.clone();
        let event_generation = generation.clone();
        tokio::spawn(async move {
            while let Some(event) = output.recv().await {
                match event {
                    Output::Frame(frame) => controller.apply_frame(&event_generation, frame).await,
                    Output::Barrier(ack) => {
                        let _ = ack.send(());
                    }
                    Output::Exited(reason) => {
                        controller.apply_exit(&event_generation, reason).await;
                        break;
                    }
                }
            }
        });
        let started = async {
            runtime.wait_ready().await?;
            // Startup RPCs may emit ordinary events before their response. Let the
            // generation-checked consumer drain them while the projection is starting.
            let missing_allowed = if let Some(reference) = session.engine_session_ref.as_deref() {
                let file_exists = match tokio::fs::metadata(reference).await {
                    Ok(metadata) => {
                        ensure!(metadata.is_file(), "stored OMP session is unavailable");
                        true
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                    Err(error) => return Err(error.into()),
                };
                let lookup_session = session.id.clone();
                let lookup_reference = reference.to_owned();
                let allow_missing = self.store
                    .run(move |store| {
                        store.history_read_policy(&lookup_session, &lookup_reference, file_exists)
                    })
                    .await?;
                !file_exists && allow_missing
            } else {
                false
            };
            let mut startup_model = None;
            if let Some(reference) = session.engine_session_ref.as_deref()
                && !missing_allowed
            {
                ensure!(
                    Path::new(reference).is_file(),
                    "stored OMP session is unavailable"
                );
                // Read OMP's configured default before switch_session restores the historical model.
                let initial = runtime.request(json!({"type":"get_state"})).await?;
                startup_model = Some(model_info(&initial["data"]).context("OMP default model unavailable")?);
                let response = runtime
                    .request(json!({"type":"switch_session","sessionPath":reference}))
                    .await?;
                ensure!(
                    response["data"]["cancelled"] != true,
                    "OMP did not load stored session"
                );
            }
            let mut response = runtime.request(json!({"type":"get_state"})).await?;
            ensure!(
                expected_omp_id
                    .as_deref()
                    .is_none_or(|expected| omp::string(&response["data"], "sessionId") == expected),
                "history_unavailable: OMP loaded a different session identity"
            );
            if let Some(default_model) = startup_model {
                let restored_model = model_info(&response["data"]);
                if restored_model.as_ref().is_none_or(|model| {
                    model.provider != default_model.provider || model.id != default_model.id
                }) {
                    runtime.request(json!({"type":"set_model","provider":default_model.provider,"modelId":default_model.id})).await?;
                    response = runtime.request(json!({"type":"get_state"})).await?;
                }
            }
            let data = &response["data"];
            ensure!(
                expected_omp_id
                    .as_deref()
                    .is_none_or(|expected| omp::string(data, "sessionId") == expected),
                "history_unavailable: OMP loaded a different session identity"
            );
            let reference = omp::string(data, "sessionFile");
            ensure!(
                !reference.is_empty(),
                "OMP did not provide a session reference"
            );
            runtime.drain_output().await?;
            // Serialize only the durable mapping/state commit with feedback and history.
            // No RPC may run under this gate: the bounded output queue needs its consumer.
            let _feedback_order = self.feedback_order.lock().await;
            let mut state = self.state.lock().await;
            ensure!(
                state
                    .runtime
                    .as_ref()
                    .is_some_and(|r| r.generation == generation),
                "runtime generation changed during startup"
            );
            if session.engine_session_ref.is_none() {
                let save_session = session.id.clone();
                let save_reference = reference.to_owned();
                let revision = session.metadata_revision;
                ensure!(
                    self.store
                        .run(move |store| store.set_engine_ref(
                            &save_session,
                            revision,
                            &save_reference
                        ))
                        .await?,
                    "session mapping changed during startup"
                );
            } else if session.engine_session_ref.as_deref() != Some(reference) {
                ensure!(missing_allowed, "OMP loaded a different session");
                let replace_session = session.id.clone();
                let old_reference = session.engine_session_ref.as_deref().unwrap().to_owned();
                let new_reference = reference.to_owned();
                let revision = session.metadata_revision;
                ensure!(
                    self.store
                        .run(move |store| store.replace_missing_engine_ref_with_feedback(
                            &replace_session,
                            revision,
                            &old_reference,
                            &new_reference
                        ))
                        .await?,
                    "session mapping changed during startup"
                );
            }
            let reload_session = session.id.clone();
            let saved = self
                .store
                .run(move |store| store.v2_session(&reload_session))
                .await?
                .context("session disappeared during startup")?;
            ensure!(
                saved.engine_session_ref.as_deref() == Some(reference),
                "session mapping changed during startup"
            );
            state.session = saved;
            if let Some(snapshot) = state.projection.as_mut() {
                snapshot.phase = "ready".into();
                snapshot.execution = if data["isSettled"] == true {
                    "quiescent"
                } else if data["isStreaming"] == true {
                    "active"
                } else {
                    "unknown"
                }
                .into();
                snapshot.actual_model = model_info(data);
            }
            state.update_work_timing(false);
            self.publish_state(&mut state);
            Ok::<(), anyhow::Error>(())
        }
        .await;
        if let Err(err) = started {
            let stopped = runtime.stop_confirmed().await;
            if stopped.is_ok() {
                self.apply_exit(&generation, Some(err.to_string())).await;
            }
            return Err(err);
        }
        Ok((generation, runtime))
    }
}
