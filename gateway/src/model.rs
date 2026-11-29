use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Host {
    pub id: String,
    pub name: String,
    pub os: String,
    pub status: String,
    pub omp_version: String,
    pub gateway_version: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attention {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub text: String,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secret: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefill: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub option_details: Option<Vec<OptionDetail>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub initial_index: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selection_marker: Option<SelectionMarker>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked_indices: Option<Vec<i64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub markable_count: Option<i64>,
    #[serde(skip)]
    pub(crate) sensitive_form: bool,
    #[serde(skip)]
    pub(crate) form_wire_bytes: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OptionDetail {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SelectionMarker {
    Radio,
    Checkbox,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    pub provider: String,
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking_levels: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fast_mode_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fast_mode_active: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TimelineItem {
    pub id: String,
    /// Identity shared by live and durable history (OMP messages or Gateway feedback).
    #[serde(default, rename = "sourceId", skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    #[serde(
        default,
        rename = "messageKey",
        skip_serializing_if = "Option::is_none"
    )]
    pub message_key: Option<String>,
    pub kind: String,
    pub text: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<ToolTrace>,
    pub timestamp: DateTime<Utc>,
}

/// Structured tool data is part of the wire timeline only. OMP's session JSONL remains the
/// canonical, lossless tool transcript; Gateway-owned items live in the local timeline ledger.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolTrace {
    pub call_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub arguments: serde_json::Value,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub result: String,
    #[serde(default)]
    pub is_error: bool,
    #[serde(default)]
    pub completed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub todo_phases: Option<Vec<TodoPhase>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<ToolSummary>,
    #[serde(default)]
    pub details_version: String,
    #[serde(default)]
    pub details_available: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolSummary {
    pub action: String,
    pub target: String,
    pub files: Vec<String>,
    pub error: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub preview: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TodoPhase {
    pub name: String,
    pub tasks: Vec<TodoTask>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TodoTask {
    pub content: String,
    pub status: TodoStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocker: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
    Abandoned,
    Blocked,
}

impl ToolTrace {
    pub fn started(
        call_id: impl Into<String>,
        name: impl Into<String>,
        arguments: serde_json::Value,
    ) -> Self {
        Self {
            call_id: call_id.into(),
            name: name.into(),
            arguments,
            result: String::new(),
            is_error: false,
            completed: false,
            todo_phases: None,
            summary: None,
            details_version: String::new(),
            details_available: false,
        }
    }

    pub fn completed(
        call_id: impl Into<String>,
        name: impl Into<String>,
        result: impl Into<String>,
        is_error: bool,
    ) -> Self {
        Self {
            call_id: call_id.into(),
            name: name.into(),
            arguments: serde_json::Value::Null,
            result: result.into(),
            is_error,
            completed: true,
            todo_phases: None,
            summary: None,
            details_version: String::new(),
            details_available: false,
        }
    }

    /// Display text for a tool timeline item. Derived here so the constructors and the upsert path
    /// cannot disagree about how a call is labelled.
    fn label(&self) -> String {
        let state = match (self.completed, self.is_error) {
            (true, true) => "Tool failed",
            (true, false) => "Finished",
            _ => "Running",
        };
        format!("{state} · {}", self.name)
    }

    fn fill_from(&mut self, previous: &Self) {
        if self.call_id.is_empty() {
            self.call_id = previous.call_id.clone();
        }
        if self.name.is_empty() {
            self.name = previous.name.clone();
        }
        if self.arguments.is_null() {
            self.arguments = previous.arguments.clone();
        }
        if self.result.is_empty() {
            self.result = previous.result.clone();
        }
        if self.todo_phases.is_none() {
            self.todo_phases = previous.todo_phases.clone();
        }
        // Start and result frames carry different halves of a call and can arrive in either order
        // once a transcript is replayed, so these flags only ever move one way.
        self.completed |= previous.completed;
        self.is_error |= previous.is_error;
    }
}

impl TimelineItem {
    pub fn tool_started(
        call_id: impl Into<String>,
        name: impl Into<String>,
        arguments: serde_json::Value,
        timestamp: DateTime<Utc>,
    ) -> Self {
        Self::tool(ToolTrace::started(call_id, name, arguments), timestamp)
    }

    pub fn tool_completed(
        call_id: impl Into<String>,
        name: impl Into<String>,
        result: impl Into<String>,
        is_error: bool,
        timestamp: DateTime<Utc>,
    ) -> Self {
        Self::tool(
            ToolTrace::completed(call_id, name, result, is_error),
            timestamp,
        )
    }

    /// Preserve the typed Todo snapshot independently of the human-readable result preview.
    pub fn with_todo_details(mut self, details: &serde_json::Value) -> Self {
        if let Some(trace) = &mut self.tool
            && trace.name == "todo"
            && trace.completed
            && !trace.is_error
        {
            trace.todo_phases = serde_json::from_value(details["phases"].clone()).ok();
        }
        self
    }

    /// Tool items carry their payload once, inside `tool`; `detail` stays empty because clients
    /// project the trace instead of parsing display text.
    fn tool(trace: ToolTrace, timestamp: DateTime<Utc>) -> Self {
        Self {
            id: trace.call_id.clone(),
            source_id: Some(format!("tool:{}", trace.call_id)),
            message_key: None,
            kind: "tool".into(),
            text: trace.label(),
            detail: String::new(),
            tool: Some(trace),
            timestamp,
        }
    }

    /// Applies a result update while retaining call metadata and the call's original position.
    pub fn merge_tool_update(&mut self, mut update: Self) {
        if let (Some(previous), Some(current)) = (&self.tool, &mut update.tool) {
            current.fill_from(previous);
            update.text = current.label();
        }
        update.timestamp = self.timestamp;
        *self = update;
    }
}
