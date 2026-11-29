# PinkCollab protocol 4

## Overview and pairing

The sole client API is `/api/v4`. Pairing and host snapshots declare `protocolVersion:4`; older API routes return HTTP 426 (`protocol_upgrade_required`). Upgrade Android and Gateway together. OMP's local RPC version and the database schema version are independent.

`POST /pair` accepts `{token,name}` and returns `{clientId,credential,host,protocolVersion}`. A pairing token expires after five minutes and is single use. All other routes, including WebSocket upgrade, require `Authorization: Bearer <credential>`. Credentials never appear in URLs. Browser `Origin` headers are rejected; host-side revocation terminates access.

Paths below are relative to `/api/v4`. JSON fields use camelCase.

## Core models

- **Session**: `{id,hostId,cwd,title,createdAt,updatedAt,lastActivityAt?,origin}`. `origin` is `managed` or `discovered`; clients must use this field rather than infer origin from ID/title/runtime. Managed records are persistent conversation metadata, independent of the process. Titles default to `New session`; an accepted prompt replaces the title with its normalized first 80 characters. Attachment-only prompts retain the title. `createdAt` remains creation time and `updatedAt` remains metadata time. The additive `lastActivityAt` field records actual conversation activity in UTC/RFC3339: initialization, successful prompt acknowledgement, prompt result or session settlement. It is persisted at these boundaries, never per token or on list reads. Discovered sessions use JSONL modification time as an approximation. When absent/null, Android falls back to `updatedAt`. Activity changes send full session metadata through the existing state events.
- **Runtime**: `null`, or `{generation,state,activity,model,pendingInputs,workTiming,tokensPerSecond?}`. `state` is `starting`, `idle`, `running`, `waiting_input`, or `stopping`. Completing a prompt can leave an idle runtime attached. `model` contains `{provider,id,name,thinkingLevel,thinkingLevels,fastModeEnabled?,fastModeActive?}`; unavailable values can be null. Fast fields are omitted when OMP does not report them. `fastModeEnabled` is the preference for the active model family; `fastModeActive` indicates whether it is currently effective. Input requests contain `{id,type,text,options}`.
- **Operation**: `{id,kind,state,error}`. `id` is the submitted commandId; `kind` is its command type. `state` is `pending`, `succeeded`, `failed`, `cancelled`, or `unknown`. `error` is null or `{code,message}`. Persistence fingerprints, dispatch stages and result objects are private.
- **Timeline item**: `{id,kind,text,detail,timestamp,sourceId?,messageKey?,tool?}`. User and assistant text is complete. Live RPC IDs are generation-scoped, tool call IDs match history, and the live window holds at most 64 items. Final `sourceId` and unambiguous `messageKey` identify corresponding persisted/live messages; timestamps used for display do not determine ordering.
- **Feedback timeline item**: `kind:"feedback"` uses the same fields. `detail` identifies the input request; `text` holds the non-sensitive answer, a confirmation or cancellation outcome, or a redaction notice. Its timestamp is actual response delivery time, and its stable `id`/`sourceId` match live and restored history; it has no `messageKey` or tool. Present it as the user's response, not a model acknowledgement.
- **Tool summary**: `{callId,name,arguments:null,result:"",isError,completed,summary:{action,target,files,error,preview?},detailsAvailable,detailsVersion,todoPhases?}`. Snapshots, live patches and history pages all omit complete arguments/results. Optional `summary.preview` contains at most three nonblank lines and 360 Unicode characters: supplied edit-patch additions/deletions or completed output. Anchored edits accept optional patch envelopes and LF or CRLF line endings; all `+TEXT` body rows, including `+++` prefixes, remain preview content rather than unified-diff headers. Running output stays omitted. OMP anchored edit headers in `input` and results supply file paths; missing edit intent falls back to `Edit <filename>`. Older clients ignore the preview and newer clients accept its absence. Todo snapshots remain independently available.

OMP Ask requests appear in `pendingInputs` with `type:"form"` and an additional `html` field containing the form. Unsubscribed session summaries carry only `pendingInputCount`, not the HTML.

Gateway limits the combined serialized size of pending forms to 512 KiB so embedded images cannot exhaust the shared event stream. A form received during startup, without HTML, or over that budget is not published as pending input. Gateway sends OMP an explicit cancellation and reports the reason as a live system notice, not as a user response.

Pending inputs may also carry type-specific metadata: `message` for `confirm`, `placeholder` and `secret` for `input`, and `prefill` for `editor`. For `select`, `optionDetails[i].description` describes `options[i]`; `selectionMarker` applies to the first `markableCount` options (all if omitted). `checkedIndices` supplies checkbox state; `initialIndex` identifies initial focus, not the set of checked boxes. Tapping any row, including a trailing action, still sends its original option string.

`workTiming` is null if the start of work is unknown. Otherwise `{elapsedMs,running,completed}` samples Gateway monotonic work time: pending inputs pause it, settlement freezes it, and a new round resets it. `completed` means settled, not successful. Clients anchor samples to their own monotonic clock and extrapolate only while online. It is display timing, not precision profiling.

`tokensPerSecond` is an optional finite output-token throughput sample from the latest completed assistant message: `usage.output * 1000 / (duration - ttft)`, using OMP's millisecond timings and zero TTFT when absent. It excludes tool execution time and is not a character-count estimate or an instantaneous streaming rate. Missing output usage or invalid timing leaves it unavailable. New work or a new runtime clears the previous sample; settlement retains the final sample. Android shows an integer rounded to the nearest token per second at the right edge of the work-status strip, or `… tok/s` when unavailable.

## WebSocket

Connect to `WS /events`. A fresh connection without a resumable host cursor starts with:

```json
{"type":"host_snapshot","protocolVersion":4,"host":{},"sessions":[{"session":{},"runtime":null}],"workspaces":[]}
```

The host list receives creation and authoritative state updates without subscribing to details. For the visible session, send `{"type":"subscribe","sessionId":"..."}`; to stop receiving its timeline and operations, send `{"type":"unsubscribe","sessionId":"..."}`. A fresh session subscription captures:

```json
{"type":"session_snapshot","sessionId":"...","session":{},"runtime":null,"timeline":[],"operations":[],"hasHistory":false}
```

A subscribe may include `historyLimit` (1–100). Gateway then attempts to include an optional `history` first page using the same `{items,source,nextCursor}` shape and cursors as the history REST endpoint. History is read separately from the snapshot; it is not part of its event fence. If the read fails, takes over one second, or the serialized page exceeds 256 KiB, Gateway omits `history` and the client loads it through REST. Android requests the latest 10 items to minimize first-content transfer and loads earlier pages on demand. Clients that omit `historyLimit` load the first page through REST.

`operations` contains up to 20 recent receipts. Use receipt lookup for older pending commands. `hasHistory` indicates a server-side history mapping, not a guarantee that the transcript is already available.

| Event | Fields besides `type` | Apply |
| --- | --- | --- |
| `session_upsert` | `sessionId`, `session`, `runtime` | Insert/replace a host-list entry |
| `session_remove` | `sessionId` | Remove the host-list entry and cached detail; ignore delayed frames for that ID until an authoritative host snapshot |
| `session_state` | `sessionId`, `session`, `runtime`, `hasHistory` | Replace metadata and runtime in host list and any open detail |
| `runtime_state` | `sessionId`, `runtime`, `hasHistory` | Update runtime using cached session metadata |
| `message_patch` | `sessionId`, `id`, `baseHash`, `hash`, `append`, optional `metadata` | Append verified text; update metadata |
| `timeline` | `sessionId`, `upsert`, `remove`, optional `reset` | If reset, clear live items; remove IDs; then insert/replace items by ID |
| `operation` | `sessionId`, `operation` | Replace receipt by its ID |

A null runtime clears all runtime facts. There is no separate exit event. Runtime start/exit resets the live tail; history is unaffected. Metadata updates also contain the complete runtime. Unknown frame types are protocol errors.

### Compression and ordering

Clients may offer the optional `pinkcollab.v4.gzip` WebSocket subprotocol. When accepted, Gateway sends JSON frames of at least 1 KiB as gzip-compressed binary messages; smaller frames remain text. Clients decode a binary message only after negotiation and bound decoded messages to 8 MiB. Without negotiation, all frames remain text. Client commands remain text in both cases.

The ordered socket is the event stream. Every frame carries `epoch` (Gateway process identity) and `sequence` (ordered event position). Track the latest applied host sequence separately from each session sequence; unrelated session events do not advance the host cursor. Ignore frames already applied in their scope. Snapshot fences discard queued events superseded by that snapshot. Host and session snapshots are separate reads, not a global transaction.

### Replay and explicit refresh

Reconnect supplies `?epoch=...&sequence=...&catalog=...` for the host and `{type:"subscribe",sessionId,epoch,sequence,hasCachedHistory:true}` for each retained session. Optional URL `focus` keeps the visible session in a fresh host bootstrap. An explicit Android refresh adds `refresh=1`, including when the host was offline. After authentication Gateway forces read-only Discovery before bootstrap, bypasses host replay for this connection, and sends a fresh authoritative `host_snapshot`. Overlapping requests queued behind a scan share its result; permission filtering, scan budgets and file checks still apply. Ordinary reconnect/retry omits the flag and retains cached Discovery and scoped replay. If a scope can resume, Gateway replays only its missing events; `host_sync` confirms host synchronization, while `session_resume` activates the cached detail before replay and `session_sync` confirms its final metadata/runtime/hasHistory. Session sync contains empty timeline/operations; retained messages and receipts stay visible. Events are retained for at most two minutes, 1,024 entries and 8 MiB, with eviction tracked by scope. Epoch changes, expired/evicted scope events or an invalid cursor fall back to a fresh snapshot for that scope. This replay is ephemeral, not durable storage.

Broadcast lag follows the same scoped recovery within the connection. A fresh host snapshot on an already synchronized connection does not invalidate healthy session subscriptions. Transport failures, oversized events and delivery timeouts can still close the socket. In-flight REST reads must match their local subscription token and history request epoch before being applied.

### Catalog bootstrap and paging

Host bootstrap sends the union of the newest 50 sessions by creation order, the 20 most recently active sessions, every attached runtime and the focused session, deduplicated by Session ID. The base creation page determines `nextSessionsCursor` **before** extras are added. Extra sessions may appear again in HTTP history pages; clients deduplicate IDs while always advancing the returned cursor. Activity changes never move the `(createdAt,id)` pagination boundary. `totalSessions` reports the complete Managed + unmanaged Discovered directory count, regardless of bootstrap size.

`catalogVersion` is an opaque fingerprint of complete public catalog metadata, independent of runtime and selection order. Reconnect validates it even when changes have no replayable event. SQLite triggers invalidate a shared metadata-fingerprint cache; unchanged catalogs reuse that cache. A connection updates its ledger incrementally as metadata events arrive. The first/cold metadata ledger still reads the complete managed catalog; it does not construct every Runtime Summary. List runtimes omit model and input bodies, exposing `pendingInputCount` instead. Subscribed detail retains full runtime input/model state. `runtime_state` omits unchanged session metadata; resolve it from the list cache. Metadata caches reset with host snapshots.

Paged HTTP results are bound to their paired host, local snapshot token, epoch and requested cursor. They add unseen, nondeleted IDs and cannot replace socket state; unrelated catalog activity does not invalidate an outstanding page or individual-session read. `GET /sessions` returns `{sessions,nextCursor,epoch,catalogVersion}`. Its page selection and catalog ledger use one Discovery generation and one SQLite read transaction; the returned version also accounts for any newer controller metadata actually served. Android tracks which IDs came from paging and records this server-provided version rather than inferring provenance from local socket state. Mixed page versions or responses without a version cannot survive a fresh snapshot. A fresh snapshot keeps that cache and its pagination progress only when epoch, nonnull catalog version, page provenance and sequence remain valid; incoming snapshot entries take priority. Cached attached runtimes absent from the new authoritative snapshot invalidate retention. Any uncertainty discards retention and resets to the new base cursor. Every snapshot/sync changes the local token, rejecting outstanding old HTTP requests. Deletion tombstones also protect in-flight pages and individual-session reads between snapshots.

### Text patches and tool summaries

Assistant streaming begins with a complete `timeline` item and continues with `message_patch`: `{sessionId,id,baseHash,hash,append,metadata?}`. Hashes are SHA-256 of UTF-8 text. Apply `append` only when current text matches `baseHash`, verify the resulting `hash`, and apply optional metadata with the reconstructed text. A matching target hash is an already-applied patch; any other prefix requires a fresh session snapshot. Corrections use a complete item replacement. Final metadata supplies the persisted `sourceId`/`messageKey` without sending the same body again. Text is never truncated. Fresh live snapshots and REST history pages select fewer whole items around a 4 MiB target; earlier history remains pageable.

Tool summaries omit null arguments, empty results, and absent summaries. Identical Todo phases share a content-addressed `todoRef`; `todoPlans` supplies each referenced phase array once per socket connection and once per REST response. Hydrate references before reducing a frame, retaining the socket dictionary across a resumed connection. Publicly unchanged command receipts are coalesced even when internal dispatch/persistence state changes.

## Commands and generation safety

`POST /sessions` accepts `{commandId,hostId,cwd,title?}` and returns a Session. It checks the workspace and creates no process. Creation is idempotent within `(clientId,commandId)`.

### Deletion

`DELETE /sessions/:id` permanently deletes the task, its mapped OMP JSONL and sibling artifact directory, and its Gateway uploads. Project files are unaffected. It returns HTTP 204 after cleanup, including when the task is already absent. An attached runtime or pending command returns HTTP 409 `session_busy`. Detached runtime leases are recovered only with OS evidence of complete process exit; an unresolved lease returns HTTP 409 `runtime_exit_unconfirmed`, requiring host-side lease inspection rather than another stop in the phone UI. A detected external OMP writer returns HTTP 409 `external_session_busy`. Close external OMP before deleting, including when it appears idle. Linked artifact directories and shared history mappings are refused. HTTP 503 `delete_failed` retains the task mapping so cleanup can be retried, including after a Gateway restart. Discovered tasks are durably adopted before file cleanup without starting a runtime.

Deletion is serialized with command admission and uploads for that session, and cleanup continues if the requesting client disconnects. Success publishes `session_remove`; clients discard its details, drafts, attachments and paged catalog entry, releasing persisted attachment URI permissions once no other draft uses them. Creation receipts remain as tombstones: replaying the original creation request after deletion returns HTTP 410 `session_deleted` instead of recreating the task. This terminal response clears Android's pending creation ID; a later creation uses a new ID, while transport and temporary server failures keep the original ID for retry.

### Runtime commands

`POST /sessions/:id/commands` returns `{operation,receiptStored}`: HTTP 202 for a new command, 200 for an identical replay.

```json
{"commandId":"intent-1","type":"prompt","generation":"run-1","message":"Check the build","fileIds":[]}
```

| Type | Fields besides `commandId`, `type` |
| --- | --- |
| `start_runtime` | none; attach without a prompt |
| `prompt` | `message`, optional `fileIds`, optional `generation` |
| `interrupt`, `stop_runtime` | `generation` |
| `respond` | `generation`, `inputRequestId`; `value`, `confirmed`, `data`, or `cancelled` according to the input type |
| `select_model` | `generation`, `provider`, `modelId` |
| `set_thinking_level` | `generation`, `level` |
| `set_fast_mode` | `generation`, `enabled` (boolean) |
| `apply_model_settings` | optional `generation`; at least one of `model:{provider,id}`, `thinkingLevel`, `fastModeEnabled` |

Generation guards target one process lifetime. A mismatch fails without affecting a newer runtime. A prompt with no generation means the caller observed **no runtime**: Gateway starts one only if still absent. An attached runtime requires its generation. Gateway routes idle prompts normally and running prompts as steering; Android sends no delivery choice. Starting/stopping runtimes and pending input reject inappropriate work. Stop confirms process-tree exit before releasing its slot; Interrupt keeps the process.

`apply_model_settings` with no generation is an explicit request to attach only if there is still no runtime. It checks external ownership before adopting or resuming a host conversation. One receipt covers model, thinking level and Fast mode in that order. A later setting can fail after an earlier setting took effect (`settings_partially_applied`); inspect refreshed runtime state rather than assuming rollback. `pending` is not successful application.

After a valid `respond` frame is successfully written to OMP's stdin, Gateway commits and publishes exactly one durable feedback item. A successful Operation confirms transport delivery only. Invalid options, missing confirmation booleans, expired inputs, generation mismatches and failed writes produce no feedback. If delivery succeeded but its durable receipt cannot be committed, the Operation is unknown rather than claiming a saved response. Respond can be delivered while the originating prompt's RPC acknowledgement is still pending.

For a form submission, `data` is an object keyed by control name; each value is a string, number, or string array. Non-sensitive form feedback records that object as compact JSON. For a secret input or a form containing a password field, Gateway forwards the original answer to OMP but redacts the entire answer in its own feedback history. This does not rewrite earlier records or control how OMP or an extension handles the answer. Send `data:{}` for a submitted form with no values. Dismissing the form sends `cancelled:true` without `data`. Submitting a form never posts to its HTML `action` URL.

### Slash commands

`GET /sessions/:id/commands` returns `{commands}` from the attached OMP runtime. Each entry contains `name`, `source`, and optional `aliases`, `description`, `input:{hint?}`, and `subcommands:[{name,description?,usage?}]`. Discovery does not start a runtime. It uses the same authentication as command submission and rejects results from a stopped or replaced generation. Clients must invalidate catalogs when the runtime generation changes.

Submit slash input through the ordinary `prompt` command, preserving the typed text and the same intent ID/recovery semantics as other prompts. OMP owns parsing, expansion, and execution. Unknown spellings can become ordinary model prompts; a catalog miss is not a validation failure. A local-only command can finish without an agent turn: after OMP's `agentInvoked:false` acknowledgement, Gateway drains preceding output events before completing its receipt, without waiting for `agent_end`. Runtime model/settings are refreshed from OMP; command-driven titles use its generation-fenced `session_info_update` events.

OMP `command_output.text` becomes a timeline item with `kind:"system"` and `detail:"command output"`, not an assistant message. Outputs and response feedback share one durable local timeline ledger and sequence order, anchored to the selected history branch, so they remain readable after runtime exit or Gateway restart, including output produced before OMP creates its JSONL transcript. An output anchoring or persistence failure suppresses publication of that output, fences the runtime generation, and initiates shutdown; affected in-flight prompts become `unknown` with `output_persistence_failed` when their receipts can be saved. Later completion cannot overwrite that failure, and Stop remains available. OMP does not attach request IDs to these frames; clients must not infer a per-command output correlation. Some OMP built-in usage errors still acknowledge successfully; display their output rather than infer failure from prose.

Commands that invalidate the Gateway-owned working-directory/history association are rejected with `unsupported_capability`: `/move`, `/wt`, `/worktree`, `/fork`, and `/session delete` (including colon syntax). Their built-in catalog entries or unsafe subcommands are omitted; use Gateway lifecycle controls instead. An unexpected OMP transcript switch stops the runtime and records an unknown outcome rather than silently remapping managed history.

## Idempotency and operation recovery

Command identity is `(clientId,sessionId,commandId)`. Repeating the same semantic request returns its receipt without dispatching again; changing its body returns `idempotency_conflict`. `GET /sessions/:id/operations/:commandId` reads the authenticated client's durable receipt even when the original HTTP response was lost.

Gateway persists a receipt before dispatch and records the external-send boundary. Public `pending` covers its internal accepted/dispatching/running stages. On restart, accepted work is cancelled; work that may have reached OMP becomes `unknown`. Neither is automatically replayed. Unknown means the effect cannot be proven; it must not be presented as successful or safe to retry.

Android persists encrypted commands before POST, recovers by receipt lookup, and retains a stable ID for each prompt intent. Stop is lookup-only after its first send attempt. A storage failure may allow emergency Stop with `receiptStored:false`; inspect runtime state, never automatically resend it. Only HTTP 404 with `operation_not_found` proves a receipt is absent. During the protocol upgrade, Android discards never-sent old payloads and makes all previously sent outbox entries lookup-only.

Each explicit Apply has a new command ID, even when it requests the same settings as an earlier Apply. Only receipt reconciliation reuses that ID. An admission response of `external_session_busy` or `history_unavailable` rejects the request before receipt creation; this is not an unknown delivery outcome.

## History and files

`GET /sessions/:id/history?limit=50&cursor=...` returns `{items,source,nextCursor}` (limit 1–100). Pages select fewer complete items when needed to stay within a 4 MiB target, without cutting message text. Cursors are opaque and bound to the session, active branch ancestor and earliest item boundary; normal transcript appends preserve older-page cursors, while a branch switch invalidates them; `stale_cursor` restarts pagination. `nextCursor:null` ends pagination. An optional `anchor` names the previously read branch leaf; `source.continues` proves that leaf is still on the active branch. Optional `oldest` identifies the earliest retained item so the new cursor skips already loaded history. Clients may preserve loaded pages only with this continuity evidence. History and live items form one ordered conversation using Gateway-supplied identities; text equality alone never deduplicates a message.

### Incremental synchronization

`POST /sessions/:id/history/sync` accepts `{anchor,oldest,known,cursor?}`. `known` contains at most 512 `{id,sourceId,textHash,version?}` descriptors for retained/live items; `textHash` hashes the UTF-8 body, and tool `version` is `detailsVersion`. A valid branch anchor returns only new items, changed known tools and body-free `confirmed:[{id,textHash,item}]` acknowledgments. `order` gives their source-identity order; preserve the original positions and UI IDs of changed older items. Verify acknowledgment hashes against current text before attaching saved identity. `syncCursor` continues a forward batch; retain the old anchor until the final batch supplies its new leaf. A branch switch returns a fresh page with `source.continues:false`; replace the retained branch. A stale forward cursor restarts synchronization from the original anchor. Ordinary older-page cursors remain valid across appends.

Saved feedback and command outputs participate in the same ordered pages and sync batches as OMP messages/tools, anchored to the active transcript branch rather than sorted by display timestamps. A local record can extend history without changing OMP's branch leaf; sync from that leaf includes the new item. Older-page cursors retain their identity boundaries, while forward sync cursors reject a changed transcript/local-record revision. The local timeline ledger retains these records across controller/process restarts and session reopening; the bounded recent-operations window does not prune them. Respond commits its ledger record and successful receipt atomically.

### Tool details

`GET /sessions/:id/tools/:callId?cursor=...` returns `{text,version,completed,nextCursor,resumeCursor,hasMore}`. Details are read only on expansion, with 32 KiB UTF-8-safe pages. Current calls are served from live memory; otherwise Gateway reconstructs only the active history branch. Cursors validate the hash of the already received prefix and its UTF-8 byte offset: appended output and completion preserve them, while rewriting that prefix returns `stale_detail` (409). `resumeCursor` always identifies the received boundary; `hasMore` means an immediately available next page, while a running call keeps `nextCursor` at the tail for polling. Android’s debug/raw renderer follows expanded running tails at 500 ms intervals and stops when collapsed/disposed or completed. The default concise timeline opens bounded summary previews without requesting full details. Backlogs load on demand. `tool_not_found` (404) identifies a call absent from this branch; `tool_detail_unavailable` (503) is retryable. Summary versions hash arguments, final output, status and Todo phases; ordinary progress does not invalidate loaded arguments or resend prior output. Authentication applies to all reads.

### Missing history and resume

Before a prompt or attention response reaches OMP, Gateway durably protects its mapped transcript reference. Prompts, uncertain response delivery/persistence outcomes, and observation of an existing transcript make a missing file an explicit `history_unavailable` error; corrupt history also fails. A successfully delivered response before file creation can produce feedback-only history with an empty root `branchLeaf` and `byteLength:0`, without creating JSONL. Resume may replace that explicitly missing-allowed mapping and atomically carry its root feedback forward; it cannot replace missing expected history, even after an aborted/failed/unknown prompt. A session with no mapping, or an allowed absent transcript without feedback, still returns empty history with `source:null`. Resume always gets a new generation.

### Uploads and other reads

`PUT /sessions/:id/files/:fileId?name=...` uploads raw `application/octet-stream` bytes. IDs are `file_` plus 32 hex digits; each file is 1 byte–10 MiB, with up to five files per prompt. Identical retries are idempotent. References are scoped to the session. Idle prompts use quoted host file mentions; steering uses host paths and embeds recognized images up to 512 KiB. Frames exceeding the 1 MiB OMP limit fail. Uploaded files remain in the Gateway data directory until the session is deleted or the files are removed there.

Other core reads: `GET /fs/list?path=...` returns `{path,parent,directories}` within allowed roots; `GET /sessions/:id/models` returns `{models,thinkingLevels}` from the attached runtime.
`GET /sessions/:id/model-catalog` uses the same authentication and response shape but reads the host CLI catalog in the session's allowed workspace. It does not adopt, start or check ownership. Per-model capabilities describe candidates only; top-level `thinkingLevels` is empty because there is no active-model fallback. A busy or unavailable CLI catalog returns 503.
The detached catalog honors the effective `enabledModels` setting for exact provider/model selections. If the CLI cannot reproduce the runtime's selection, credentials, or extension policy, the endpoint returns `503 model_catalog_unsupported` before offering choices. Use the attached runtime’s `/models` endpoint in that case.

When restoring a detached transcript, Gateway reads the new OMP process's default model before loading history, then selects that model before sending a prompt. The attached runtime reports the actual model name; later explicit model changes apply for that runtime.

## Errors and optional REST reads

Errors use `{code,message}`. Program logic uses `code`; `message` is display text, never a parser contract. Typical codes: `authentication_required`, `workspace_forbidden`, `generation_mismatch`, `runtime_required`, `runtime_not_ready`, `input_pending`, `input_expired`, `invalid_request`, `invalid_file`, `idempotency_conflict`, `persistence_unavailable`, `stale_cursor`, `history_unavailable`. Durable command failures appear in the Operation, even if acceptance returned 202. Internal error chains and raw OMP error objects are not public DTOs.

Inspection APIs use the same public DTOs: `GET /host`, `GET /workspaces`, `GET /sessions?limit=50&cursor=...` (creation-order paging), and `GET /sessions/:id` (session snapshot fields without event type/sessionId). Android uses host snapshots for bootstrap, paged reads for older sessions, and individual-session reads to resolve a selected session missing from the list.

## Discovered OMP history

Existing host OMP sessions share `/sessions` pagination, host snapshots, session snapshots, history and commands. `origin: discovered` always has `runtime: null`; its session snapshot has `hasHistory: true`, empty `timeline` and empty `operations`. Timestamps describe stored metadata only. No transcript path or OMP-specific representation is exposed. Display it as On host: a source label, not a claim that the external process is running, idle, or exited. A null runtime means no Gateway-owned runtime, not proof that an external OMP process is absent.

A generation-less `prompt`, `start_runtime` or `apply_model_settings` lazily adopts it and publishes the normal flattened `session_upsert` followed by normal runtime/session events. Its ID does not change; `origin` becomes `managed`, replacing the existing card. Uploads and read-only catalog, snapshot and history requests do not adopt. Command IDs, outbox scope, receipt lookup and cursor binding are unchanged.

Admission can return HTTP 409 `external_session_busy` (close external OMP and retry), HTTP 503 `history_unavailable`, or HTTP 404 `session_not_found`. No receipt exists if admission fails before command persistence. Startup after adoption can fail its durable operation with `external_session_busy` or `history_unavailable`; the managed mapping is retained.

See [refresh and discovery limits](deployment.md#refresh-and-discovery-limits) and [external-writer limitations](deployment.md#external-writers) for the discovery and admission boundaries.

## Provider usage

`GET /usage` reads host-wide provider account quotas through the configured OMP executable's `usage --json`, independent of session runtimes. It honors explicit `--profile` selection from Gateway configuration and requires pairing authentication. Concurrent requests are serialized; successful results are cached for 30 seconds. The subprocess has a 30-second timeout and a 1 MiB stdout bound. Its process tree is terminated and reaped before the fetch slot is released, including after request cancellation. Failure returns HTTP 503 `usage_unavailable`, never an empty success.

The response is `{generatedAt,accounts:[{id,provider,accountLabel,plan,fetchedAt,status,limits}]}`. Account IDs are opaque; labels are masked. Account `status` is `available`, `unavailable` (including OMP accounts without usage), or `disabled`. Each limit contains `{id,label,modelId,tier,windowLabel,resetsAt,usedFraction,used,limit,remaining,unit,status}`. Optional facts are null; timestamps are epoch milliseconds and fractions are ratios (0.62 means 62%). Limit status is OMP's `ok`, `warning`, `exhausted`, or `unknown`. `generatedAt` describes snapshot generation; `fetchedAt` describes the provider report's freshness. Missing quotas never mean zero usage.
