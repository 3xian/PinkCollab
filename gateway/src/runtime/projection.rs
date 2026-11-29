use super::*;

fn project_input(frame: &mut Value) -> Option<Attention> {
    fn take<T: serde::de::DeserializeOwned>(frame: &mut Value, field: &str) -> Option<T> {
        serde_json::from_value(frame.get_mut(field)?.take()).ok()
    }
    let method = frame["method"].as_str()?;
    if !matches!(method, "select" | "confirm" | "input" | "editor" | "form")
        || omp::string(frame, "id").is_empty()
    {
        return None;
    }
    let mut input = Attention {
        kind: take(frame, "method")?,
        id: take(frame, "id")?,
        ..Default::default()
    };
    if input.kind == "form" {
        input.html = take(frame, "html");
        input.text = "OMP form".into();
        return Some(input);
    }
    input.text = take(frame, "title").unwrap_or_default();
    if let Some(Value::Array(options)) = frame.get_mut("options").map(Value::take) {
        input.options = options
            .into_iter()
            .filter_map(|v| match v {
                Value::String(s) => Some(s),
                _ => None,
            })
            .collect();
    }
    match input.kind.as_str() {
        "input" => {
            input.secret = frame.get("secret").map(|v| v.as_bool().unwrap_or(true));
            input.placeholder = take(frame, "placeholder");
        }
        "confirm" => input.message = take(frame, "message"),
        "editor" => input.prefill = take(frame, "prefill"),
        "select" => {
            input.option_details = take(frame, "optionDetails");
            input.initial_index = take(frame, "initialIndex");
            input.selection_marker = take(frame, "selectionMarker");
            input.checked_indices = take(frame, "checkedIndices");
            input.markable_count = take(frame, "markableCount");
        }
        _ => unreachable!(),
    }
    Some(input)
}

const PENDING_FORM_LIMIT: usize = 512 * 1024;

fn form_wire_bytes(input: &Attention, pending: &[Attention]) -> Result<usize, &'static str> {
    struct Size(usize);
    impl std::io::Write for Size {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let html = input.html.as_ref().ok_or("the request has no HTML")?;
    let used = 2 + pending
        .iter()
        .map(|item| item.form_wire_bytes)
        .sum::<usize>();
    let available = PENDING_FORM_LIMIT.saturating_sub(used);
    let too_large = "pending forms would exceed the 512 KiB limit";
    if input.id.len() + html.len() > available {
        return Err(too_large);
    }
    let mut size = Size(1);
    serde_json::to_writer(&mut size, input).expect("serializable attention");
    if size.0 > available {
        return Err(too_large);
    }
    Ok(size.0)
}

fn form_requires_redaction(html: &str) -> bool {
    use html5ever::{ParseOpts, parse_document, tendril::TendrilSink};
    use scraper::{Html, html::HtmlTreeSink};

    let mut opts = ParseOpts::default();
    opts.tree_builder.iframe_srcdoc = true;
    opts.tree_builder.scripting_enabled = false;
    let doc = parse_document(HtmlTreeSink::new(Html::new_document()), opts).one(html);
    !doc.errors.is_empty()
        || doc.tree.nodes().any(|node| {
            node.value().as_element().is_some_and(|el| {
                el.name() == "input"
                    && el
                        .attr("type")
                        .is_some_and(|t| t.trim().eq_ignore_ascii_case("password"))
            })
        })
}

impl SessionController {
    async fn admit_form(&self, generation: &str, input: &mut Attention) -> bool {
        let (runtime, reason) = {
            let state = self.state.lock().await;
            let Some(runtime) = state
                .runtime
                .as_ref()
                .filter(|r| r.generation == generation)
            else {
                return false;
            };
            let Some(snapshot) = &state.projection else {
                return false;
            };
            if snapshot
                .pending_inputs
                .iter()
                .any(|item| item.id == input.id)
            {
                return false;
            }
            let reason = match snapshot.phase.as_str() {
                "starting" => "forms cannot be answered during runtime startup",
                "ready" => match form_wire_bytes(input, &snapshot.pending_inputs) {
                    Ok(size) => {
                        input.form_wire_bytes = size;
                        drop(state);
                        input.sensitive_form =
                            form_requires_redaction(input.html.as_deref().unwrap());
                        return true;
                    }
                    Err(reason) => reason,
                },
                _ => return false,
            };
            (runtime.process.clone(), reason)
        };
        let text = match runtime.cancel_form(std::mem::take(&mut input.id)).await {
            Ok(()) => format!("Gateway cancelled an OMP form: {reason}."),
            Err(error) => {
                format!("Gateway could not deliver OMP form cancellation ({reason}): {error}.")
            }
        };
        self.publish_local_timeline(
            generation,
            TimelineItem {
                id: crate::storage::id("notice_"),
                source_id: None,
                message_key: None,
                kind: "system".into(),
                text,
                detail: "OMP form".into(),
                tool: None,
                timestamp: Utc::now(),
            },
        )
        .await;
        false
    }

    pub(super) async fn apply_frame(self: &Arc<Self>, generation: &str, mut frame: Value) {
        // Answer-triggered frames follow durable feedback publication. Exit/Stop
        // bypass this gate, so a stalled writer cannot delay termination.
        let _feedback = self.feedback_order.lock().await;
        if self
            .state
            .lock()
            .await
            .local_timeline_failure
            .as_ref()
            .is_some_and(|(failed_generation, _)| failed_generation == generation)
        {
            return;
        }
        let kind = omp::string(&frame, "type").to_owned();
        if matches!(kind.as_str(), "prompt_result" | "session_settled")
            && let Err(err) = self.record_activity(generation).await
        {
            eprintln!("Could not persist completed activity: {err}");
        }
        if kind == "command_output" {
            self.command_output(generation, omp::string(&frame, "text"))
                .await;
            return;
        }
        if kind == "session_info_update" {
            if let Some(title) = frame["title"].as_str()
                && let Err(error) = self.update_prompt_title(generation, title).await
            {
                eprintln!("Could not persist session title: {error:#}");
            }
            return;
        }
        if kind == "prompt_result" {
            let (session_id, key, status, error) = {
                let mut state = self.state.lock().await;
                if state
                    .runtime
                    .as_ref()
                    .is_none_or(|r| r.generation != generation)
                {
                    return;
                }
                let key = state
                    .pending_prompt_results
                    .remove(omp::string(&frame, "id"));
                if frame["sessionSettled"] == true
                    && let Some(snapshot) = state.projection.as_mut()
                {
                    snapshot.execution = "quiescent".into();
                    state.pending_tool_arguments.clear();
                    state.update_work_timing(false);
                    state.settled_revision = state.settled_revision.wrapping_add(1);
                }
                let status = match omp::string(&frame, "status") {
                    "completed" => "succeeded",
                    "aborted" => "cancelled",
                    "error" => "failed",
                    _ => "outcome_unknown",
                };
                self.publish_state(&mut state);
                (
                    state.session.id.clone(),
                    key,
                    status,
                    frame.get("error").cloned(),
                )
            };
            if let Some((client_id, command_id)) = key {
                let controller = self.clone();
                let generation = generation.to_owned();
                tokio::spawn(async move {
                    let read_session = session_id.clone();
                    let Ok(Some(mut receipt)) = controller
                        .store
                        .run(move |store| store.operation(&client_id, &read_session, &command_id))
                        .await
                    else {
                        return;
                    };
                    let _ = controller
                        .advance(
                            &mut receipt,
                            status,
                            Some(json!({"generation":generation})),
                            error,
                        )
                        .await;
                });
            }
            return;
        }
        let mut pending_input = if kind == "extension_ui_request" {
            project_input(&mut frame)
        } else {
            None
        };
        if let Some(input) = pending_input.as_mut()
            && input.kind == "form"
            && !self.admit_form(generation, input).await
        {
            return;
        }
        let mut state = self.state.lock().await;
        if state
            .runtime
            .as_ref()
            .is_none_or(|r| r.generation != generation)
        {
            return;
        }
        let mut changed_item = None;
        let mut changed_runtime = false;
        match kind.as_str() {
            "agent_start" => {
                if let Some(snapshot) = state.projection.as_mut() {
                    snapshot.execution = "active".into();
                    snapshot.tokens_per_second = None;
                    changed_runtime = true;
                }
                state.update_work_timing(true);
            }
            "session_settled" => {
                state.pending_tool_arguments.clear();
                if let Some(snapshot) = state.projection.as_mut() {
                    snapshot.execution = "quiescent".into();
                    changed_runtime = true;
                }
                state.settled_revision = state.settled_revision.wrapping_add(1);
            }
            "extension_ui_request" => {
                if let Some(snapshot) = state.projection.as_mut() {
                    if let Some(input) = pending_input {
                        if (input.kind != "form" || snapshot.phase == "ready")
                            && !snapshot.pending_inputs.iter().any(|a| a.id == input.id)
                        {
                            snapshot.pending_inputs.push(input);
                            changed_runtime = true;
                        }
                    } else if omp::string(&frame, "method") == "cancel" {
                        let before = snapshot.pending_inputs.len();
                        snapshot
                            .pending_inputs
                            .retain(|a| a.id != omp::string(&frame, "targetId"));
                        changed_runtime = snapshot.pending_inputs.len() != before;
                    }
                }
            }
            "model_changed" | "config_update" => {
                let controller = self.clone();
                let generation = generation.to_owned();
                if let Some(runtime) = state.runtime.as_ref().map(|r| r.process.clone()) {
                    tokio::spawn(async move {
                        if let Err(error) = controller.refresh_state(&generation, &runtime).await {
                            eprintln!("Could not refresh runtime state: {error:#}");
                        }
                    });
                }
            }
            "tool_execution_start" | "tool_execution_update" | "tool_execution_end" => {
                let call_id = omp::string(&frame, "toolCallId");
                if !call_id.is_empty() {
                    let item_id = call_id.to_owned();
                    if kind == "tool_execution_update"
                        && state.messages.iter().any(|entry| {
                            entry.id == item_id
                                && entry.tool.as_ref().is_some_and(|tool| tool.completed)
                        })
                    {
                        return;
                    }
                    let name = omp::string(&frame, "toolName");
                    // Original assistant arguments are canonical. Execution snapshots may omit
                    // intent, but cannot replace it once it has been observed.
                    let arguments = state
                        .pending_tool_arguments
                        .remove(call_id)
                        .or_else(|| {
                            state
                                .messages
                                .iter()
                                .find(|entry| entry.id == call_id)
                                .and_then(|entry| entry.tool.as_ref())
                                .map(|tool| &tool.arguments)
                                .filter(|arguments| !arguments.is_null())
                                .cloned()
                        })
                        .or_else(|| frame.get("args").cloned())
                        .unwrap_or(Value::Null);
                    let item = if kind == "tool_execution_start" {
                        TimelineItem::tool_started(item_id.clone(), name, arguments, Utc::now())
                    } else if kind == "tool_execution_update" {
                        let mut item = TimelineItem::tool_started(
                            item_id.clone(),
                            name,
                            arguments,
                            Utc::now(),
                        );
                        item.tool.as_mut().unwrap().result =
                            omp::text_content(&frame["partialResult"]);
                        item
                    } else {
                        let result = omp::text_content(&frame["result"]);
                        let mut item = TimelineItem::tool_completed(
                            item_id.clone(),
                            name,
                            result,
                            frame["isError"] == true,
                            Utc::now(),
                        )
                        .with_todo_details(&frame["result"]["details"]);
                        item.tool.as_mut().unwrap().arguments = arguments;
                        item
                    };
                    if let Some(previous) =
                        state.messages.iter_mut().find(|entry| entry.id == item_id)
                    {
                        previous.merge_tool_update(item);
                    } else {
                        state.messages.push(item);
                    }
                    changed_item = Some(item_id);
                }
            }
            "message_start" if frame["message"]["role"] == "assistant" => {
                let engine_id = omp::string(&frame, "messageId");
                if !engine_id.is_empty() {
                    let id = format!("{generation}:{engine_id}");
                    if !state.messages.iter().any(|item| item.id == id) {
                        state.messages.push(TimelineItem {
                            id,
                            source_id: None,
                            message_key: crate::tool_details::message_key(&frame["message"]),
                            kind: "assistant".into(),
                            text: String::new(),
                            detail: "streaming".into(),
                            tool: None,
                            timestamp: Utc::now(),
                        });
                    }
                }
            }
            "message_update" if frame["assistantMessageEvent"]["type"] == "text_delta" => {
                let engine_id = omp::string(&frame, "messageId");
                if !engine_id.is_empty() {
                    let message_id = format!("{generation}:{engine_id}");
                    if !state.finalized_messages.contains(&message_id) {
                        changed_item = Some(message_id.clone());
                        let delta = omp::string(&frame["assistantMessageEvent"], "delta");
                        if let Some(item) =
                            state.messages.iter_mut().find(|item| item.id == message_id)
                        {
                            item.text.push_str(delta);
                        } else {
                            state.messages.push(TimelineItem {
                                id: message_id,
                                source_id: None,
                                message_key: crate::tool_details::message_key(&frame["message"]),
                                kind: "assistant".into(),
                                text: delta.into(),
                                detail: "streaming".into(),
                                tool: None,
                                timestamp: Utc::now(),
                            });
                        }
                    }
                }
            }
            "message_end"
                if frame["message"]["role"] == "assistant"
                    || frame["message"]["role"] == "user" =>
            {
                let engine_id = omp::string(&frame, "messageId");
                if !engine_id.is_empty() {
                    let message_id = format!("{generation}:{engine_id}");
                    let text = omp::text_content(&frame["message"]);
                    let kind = omp::string(&frame["message"], "role");
                    state.finalized_messages.insert(message_id.clone());
                    if !text.is_empty() {
                        changed_item = Some(message_id.clone());
                        let source_id = Some(crate::tool_details::message_source(
                            &frame["message"],
                            engine_id,
                        ));
                        if let Some(item) =
                            state.messages.iter_mut().find(|item| item.id == message_id)
                        {
                            item.text = text;
                            item.source_id = source_id;
                            item.message_key = crate::tool_details::message_key(&frame["message"]);
                            item.detail.clear();
                        } else {
                            state.messages.push(TimelineItem {
                                id: message_id,
                                source_id,
                                message_key: crate::tool_details::message_key(&frame["message"]),
                                kind: kind.into(),
                                text,
                                detail: String::new(),
                                tool: None,
                                timestamp: Utc::now(),
                            });
                        }
                    }
                }
                if frame["message"]["role"] == "assistant" {
                    if let Some(snapshot) = state.projection.as_mut() {
                        let sample = assistant_tokens_per_second(&frame["message"]);
                        changed_runtime |= snapshot.tokens_per_second != sample;
                        snapshot.tokens_per_second = sample;
                    }
                    // Keep only this message's declarations. They do not establish execution
                    // and must never resurrect calls retired from the bounded live timeline.
                    state.pending_tool_arguments.clear();
                    for part in frame["message"]["content"].as_array().into_iter().flatten() {
                        if part["type"] != "toolCall" {
                            continue;
                        }
                        let call_id = omp::string(part, "id");
                        if call_id.is_empty() || omp::string(part, "name").is_empty() {
                            continue;
                        }
                        let Some(arguments) = part.get("arguments").filter(|args| !args.is_null())
                        else {
                            continue;
                        };
                        if let Some(tool) = state
                            .messages
                            .iter_mut()
                            .find(|entry| entry.id == call_id)
                            .and_then(|entry| entry.tool.as_mut())
                        {
                            tool.arguments = arguments.clone();
                            state.dirty_messages.insert(call_id.to_owned());
                        } else {
                            state
                                .pending_tool_arguments
                                .insert(call_id.to_owned(), arguments.clone());
                        }
                    }
                }
            }
            _ => {}
        }
        let excess = state.messages.len().saturating_sub(LIVE_ITEM_LIMIT);
        if excess > 0 {
            let removed = state
                .messages
                .drain(..excess)
                .map(|item| item.id)
                .collect::<Vec<_>>();
            for id in removed {
                state.finalized_messages.remove(&id);
                state.dirty_messages.remove(&id);
                state.published_messages.remove(&id);
                state.removed_messages.push(id);
            }
        }
        if let Some(item) = changed_item
            && state.messages.iter().any(|message| message.id == item)
        {
            state.dirty_messages.insert(item);
        }
        if changed_runtime {
            state.update_work_timing(false);
            self.publish_state(&mut state);
        }
        let schedule_flush = !state.display_flush_scheduled
            && (!state.dirty_messages.is_empty() || !state.removed_messages.is_empty());
        if schedule_flush {
            state.display_flush_scheduled = true;
        }
        drop(state);
        if schedule_flush {
            let controller = self.clone();
            let generation = generation.to_owned();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                controller.flush_display(&generation).await;
            });
        }
    }
    async fn flush_display(&self, generation: &str) {
        // Keep publication ordered with exit/reset and concurrent timeline mutations.
        let mut state = self.state.lock().await;
        let (session_id, items, removed) = {
            if state
                .runtime
                .as_ref()
                .is_none_or(|r| r.generation != generation)
            {
                return;
            }
            state.display_flush_scheduled = false;
            let dirty = std::mem::take(&mut state.dirty_messages);
            let removed = std::mem::take(&mut state.removed_messages);
            let items = state
                .messages
                .iter()
                .filter(|item| dirty.contains(&item.id))
                .map(TimelineItem::summary)
                .collect::<Vec<_>>();
            (state.session.id.clone(), items, removed)
        };
        let mut replacements = Vec::new();
        for item in items {
            let previous = state
                .published_messages
                .insert(item.id.clone(), item.clone());
            if let Some(previous) = previous {
                if serde_json::to_value(&previous).ok() == serde_json::to_value(&item).ok() {
                    continue;
                }
                if item.tool.is_none() && item.text.starts_with(&previous.text) {
                    let mut metadata = item.clone();
                    metadata.text.clear();
                    let mut old_metadata = previous.clone();
                    old_metadata.text.clear();
                    self.bus.publish(ServerEvent::MessagePatch {
                        session_id: session_id.clone(),
                        id: item.id.clone(),
                        base_hash: hex::encode(Sha256::digest(previous.text.as_bytes())),
                        hash: hex::encode(Sha256::digest(item.text.as_bytes())),
                        append: item.text[previous.text.len()..].into(),
                        metadata: (serde_json::to_value(&metadata).ok()
                            != serde_json::to_value(&old_metadata).ok())
                        .then_some(metadata),
                    });
                    continue;
                }
            }
            replacements.push(item);
        }
        if !removed.is_empty() {
            self.bus.publish(ServerEvent::Timeline {
                session_id: session_id.clone(),
                upsert: vec![],
                remove: removed,
                reset: false,
            });
        }
        let mut chunk = Vec::new();
        let mut bytes = 0;
        for item in replacements {
            let item_bytes = serde_json::to_vec(&item).map_or(LIVE_PATCH_LIMIT, |v| v.len());
            if bytes + item_bytes > LIVE_PATCH_LIMIT && !chunk.is_empty() {
                self.bus.publish(ServerEvent::Timeline {
                    session_id: session_id.clone(),
                    upsert: chunk,
                    remove: vec![],
                    reset: false,
                });
                chunk = Vec::new();
                bytes = 0;
            }
            bytes += item_bytes;
            chunk.push(item);
        }
        if !chunk.is_empty() {
            self.bus.publish(ServerEvent::Timeline {
                session_id: session_id.clone(),
                upsert: chunk,
                remove: vec![],
                reset: false,
            });
        }
    }
    pub(super) async fn apply_exit(self: &Arc<Self>, generation: &str, _reason: Option<String>) {
        let mut state = self.state.lock().await;
        let session_id = {
            if state
                .runtime
                .as_ref()
                .is_none_or(|r| r.generation != generation)
            {
                return;
            }
            let cleanup_session = state.session.id.clone();
            let cleanup_generation = generation.to_owned();
            if let Err(error) = self
                .store
                .run(move |store| store.finish_runtime(&cleanup_session, &cleanup_generation))
                .await
            {
                // Keep the durable lease on failure; OS evidence can reconcile it later.
                eprintln!("Could not persist confirmed runtime exit: {error:#}");
            }
            state.runtime = None;
            state.projection = None;
            state.work_clock = None;
            state.messages.clear();
            state.finalized_messages.clear();
            state.pending_tool_arguments.clear();
            state.pending_prompt_results.clear();
            state.dirty_messages.clear();
            state.published_messages.clear();
            state.removed_messages.clear();
            state.display_flush_scheduled = false;
            self.publish_state(&mut state);
            self.bus.publish(ServerEvent::Timeline {
                session_id: state.session.id.clone(),
                upsert: vec![],
                remove: vec![],
                reset: true,
            });
            state.session.id.clone()
        };
        drop(state);
        if let Ok(operations) = self
            .store
            .run(move |store| store.recent_operations(&session_id, 20))
            .await
        {
            for receipt in operations.iter().filter(|o| {
                o.runtime_generation.as_deref() == Some(generation) && o.status == "outcome_unknown"
            }) {
                self.bus.publish(ServerEvent::Operation {
                    session_id: receipt.session_id.clone(),
                    operation: OperationDto::from(receipt),
                });
            }
        }
    }
    pub(super) async fn stop_on_shutdown(self: &Arc<Self>) {
        let current = {
            self.state
                .lock()
                .await
                .runtime
                .as_ref()
                .map(|r| (r.generation.clone(), r.process.clone()))
        };
        if let Some((generation, runtime)) = current
            && runtime.stop_confirmed().await.is_ok()
        {
            self.apply_exit(&generation, None).await;
        }
    }
}

/// OMP reports request duration and time to first token in milliseconds.
/// Only provider usage is authoritative; text length is never a token count.
fn assistant_tokens_per_second(message: &Value) -> Option<f64> {
    let output = message["usage"]["output"].as_f64()?;
    let duration = message["duration"].as_f64()?;
    let ttft = match message.get("ttft").filter(|value| !value.is_null()) {
        Some(value) => value.as_f64()?,
        None => 0.0,
    };
    let generation_ms = duration - ttft;
    if !output.is_finite()
        || output <= 0.0
        || !duration.is_finite()
        || duration <= 0.0
        || !ttft.is_finite()
        || !generation_ms.is_finite()
        || generation_ms <= 0.0
    {
        return None;
    }
    let speed = output * 1000.0 / generation_ms;
    speed.is_finite().then_some(speed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_uses_provider_output_and_generation_duration() {
        assert_eq!(
            assistant_tokens_per_second(&json!({
                "usage": {"output": 120, "input": 9000, "reasoningTokens": 20},
                "duration": 2500,
                "ttft": 500,
                "content": [{"type": "text", "text": "short"}]
            })),
            Some(60.0)
        );
        assert_eq!(
            assistant_tokens_per_second(&json!({"usage":{"output":120},"duration":2000})),
            Some(60.0)
        );
    }

    #[test]
    fn speed_requires_valid_usage_and_timing_without_estimating_text() {
        for message in [
            json!({"content":[{"type":"text","text":"many words"}],"duration":1000}),
            json!({"usage":{"output":120}}),
            json!({"usage":{"output":0},"duration":1000}),
            json!({"usage":{"output":-1},"duration":1000}),
            json!({"usage":{"output":"120"},"duration":1000}),
            json!({"usage":{"output":120},"duration":0}),
            json!({"usage":{"output":120},"duration":-1}),
            json!({"usage":{"output":120},"duration":"1000"}),
            json!({"usage":{"output":120},"duration":1000,"ttft":1000}),
            json!({"usage":{"output":120},"duration":1000,"ttft":2000}),
            json!({"usage":{"output":120},"duration":1000,"ttft":"bad"}),
            json!({"usage":{"output":1e308},"duration":1}),
        ] {
            assert_eq!(assistant_tokens_per_second(&message), None, "{message}");
        }
    }
}
