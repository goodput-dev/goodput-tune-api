//! Operation progress.
//!
//! ```text
//! GET /v1/operations/:id            -> current projection
//! GET /v1/operations/:id/events     -> replay from a cursor
//! GET /v1/operations/:id/stream     -> SSE, resumable via Last-Event-ID
//! ```
//!
//! One contract covers uploads, validation, training, evaluation, and
//! publishing, because all of them are the same shape: an append-only event log
//! plus a projection over it.
//!
//! ## Authentication and SSE
//!
//! The browser `EventSource` API cannot set request headers, so a bearer token
//! cannot be attached to it. The usual workaround — putting the token in the
//! query string — writes credentials into every access log and proxy trace, so
//! it is not used here. `/stream` is an ordinary authenticated endpoint that
//! happens to emit `text/event-stream`, and the console reads it with
//! `fetch()` + `ReadableStream`, which does send headers. Format stays standard
//! SSE, so `curl` and any SSE parser still work.

use std::convert::Infallible;
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::IntoResponse;
use axum::Json;
use futures::stream::Stream;
use serde::{Deserialize, Serialize};

use onrup_core::ids::TenantId;
use onrup_core::operations::{project, OperationEvent, OperationSnapshot};
use onrup_storage::events;

use crate::error::{ApiError, ApiResult};
use crate::middleware::db::TenantDb;
use crate::state::AppState;

/// Cap on a single replay page. Without one, a client with a stale cursor
/// pulls an operation's entire history into one response.
const MAX_EVENTS_PER_PAGE: usize = 500;

/// How often the stream polls object storage for new events.
const STREAM_POLL: Duration = Duration::from_secs(2);

/// Ceiling on a single stream's lifetime. A browser tab left open overnight
/// otherwise holds a connection and polls forever; the client reconnects with
/// its cursor, which costs one request and loses nothing.
const STREAM_MAX_LIFETIME: Duration = Duration::from_mins(30);

/// Kinds an operation id may live under, tried in order.
///
/// The id alone does not say what kind of work it is, and asking the caller to
/// supply it would let them probe another tenant's namespace by guessing. Since
/// every lookup is already confined to the caller's own tenant prefix, probing
/// the small fixed set is safe and keeps the URL clean.
const KINDS: [&str; 4] = ["runs", "data-assets", "evaluations", "publications"];

#[derive(Debug, Deserialize)]
pub struct EventsQuery {
    /// Return events with `seq` greater than this. Absent means from the start.
    #[serde(default)]
    pub after: Option<u64>,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct EventsResponse {
    pub operation_id: String,
    pub kind: String,
    pub events: Vec<OperationEvent>,
    /// Cursor to pass as `after` next time.
    pub last_event_id: u64,
    /// Whether more events were available beyond this page.
    pub has_more: bool,
}

/// Locate which kind an operation id lives under, within this tenant only.
async fn resolve_kind(
    state: &AppState,
    tenant_id: &TenantId,
    operation_id: &str,
) -> ApiResult<&'static str> {
    for kind in KINDS {
        let seq = events::last_seq(&state.storage, tenant_id, kind, operation_id)
            .await
            .map_err(|e| ApiError::Internal(anyhow::anyhow!("resolve operation kind: {e}")))?;
        if seq > 0 {
            return Ok(kind);
        }
    }
    // Indistinguishable from "belongs to another tenant", which is the point.
    Err(ApiError::not_found("operations.not_found"))
}

/// Reject ids that could escape the tenant prefix. The id is interpolated into
/// an object key, and it arrives from the URL.
fn validate_operation_id(raw: &str) -> ApiResult<&str> {
    let ok = !raw.is_empty()
        && raw.len() <= 64
        && raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if ok {
        Ok(raw)
    } else {
        Err(ApiError::bad_request(
            "operations.invalid_id",
            "invalid operation id",
        ))
    }
}

// ---- GET /v1/operations/:id ----

pub async fn detail(
    State(state): State<AppState>,
    db: TenantDb,
    Path(id): Path<String>,
) -> ApiResult<Json<OperationSnapshot>> {
    let tenant_id = db.auth.tenant_id;
    let id = validate_operation_id(&id)?;
    let kind = resolve_kind(&state, &tenant_id, id).await?;

    let events = events::read_after(&state.storage, &tenant_id, kind, id, 0, MAX_EVENTS_PER_PAGE)
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("read events: {e}")))?;

    project(id, kind, &events)
        .map(Json)
        .ok_or_else(|| ApiError::not_found("operations.not_found"))
}

// ---- GET /v1/operations/:id/events ----

pub async fn list_events(
    State(state): State<AppState>,
    db: TenantDb,
    Path(id): Path<String>,
    Query(q): Query<EventsQuery>,
) -> ApiResult<Json<EventsResponse>> {
    let tenant_id = db.auth.tenant_id;
    let id = validate_operation_id(&id)?;
    let kind = resolve_kind(&state, &tenant_id, id).await?;

    let after = q.after.unwrap_or(0);
    let limit = q
        .limit
        .unwrap_or(MAX_EVENTS_PER_PAGE)
        .clamp(1, MAX_EVENTS_PER_PAGE);

    let events = events::read_after(&state.storage, &tenant_id, kind, id, after, limit)
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("read events: {e}")))?;

    let last_event_id = events.last().map_or(after, |e| e.seq);
    Ok(Json(EventsResponse {
        operation_id: id.to_string(),
        kind: kind.to_string(),
        has_more: events.len() == limit,
        events,
        last_event_id,
    }))
}

// ---- GET /v1/operations/:id/stream ----

pub async fn stream(
    State(state): State<AppState>,
    db: TenantDb,
    Path(id): Path<String>,
    Query(q): Query<EventsQuery>,
    headers: HeaderMap,
) -> ApiResult<impl IntoResponse> {
    let tenant_id = db.auth.tenant_id;
    let id = validate_operation_id(&id)?.to_string();
    let kind = resolve_kind(&state, &tenant_id, &id).await?;

    // `Last-Event-ID` is what a reconnecting SSE client sends automatically;
    // `?after=` is the explicit form. The header wins, since it reflects what
    // the client actually received rather than what it last asked for.
    let resume_from = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .or(q.after)
        .unwrap_or(0);

    let stream = event_stream(state.clone(), tenant_id, kind, id, resume_from);
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

fn event_stream(
    state: AppState,
    tenant_id: TenantId,
    kind: &'static str,
    operation_id: String,
    resume_from: u64,
) -> impl Stream<Item = Result<Event, Infallible>> {
    async_stream::stream! {
        let mut cursor = resume_from;
        let deadline = tokio::time::Instant::now() + STREAM_MAX_LIFETIME;

        loop {
            let batch = events::read_after(
                &state.storage,
                &tenant_id,
                kind,
                &operation_id,
                cursor,
                MAX_EVENTS_PER_PAGE,
            )
            .await;

            let batch = match batch {
                Ok(b) => b,
                Err(e) => {
                    // Transient storage failure. Report it and keep the stream
                    // open — dropping the connection would make every blip look
                    // to the client like the operation ended.
                    tracing::warn!(operation_id, error = %e, "reading operation events failed");
                    Vec::new()
                }
            };

            let mut terminal = false;
            for event in batch {
                cursor = event.seq;
                terminal = event.state.is_terminal();
                // `id` is what the browser echoes back as Last-Event-ID.
                let sse = Event::default()
                    .id(event.seq.to_string())
                    .event("progress")
                    .json_data(&event)
                    .unwrap_or_else(|_| Event::default().comment("unserializable event"));
                yield Ok(sse);
                if terminal {
                    break;
                }
            }

            // Nothing further will arrive; close rather than poll an ended
            // operation forever.
            if terminal {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                yield Ok(Event::default().event("timeout").data("stream lifetime reached; reconnect with Last-Event-ID"));
                break;
            }
            tokio::time::sleep(STREAM_POLL).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operation_ids_cannot_escape_the_prefix() {
        assert!(validate_operation_id("01a0-4f2b_9").is_ok());
        assert!(validate_operation_id("../../admin").is_err());
        assert!(validate_operation_id("a/b").is_err());
        assert!(validate_operation_id("").is_err());
        assert!(validate_operation_id(&"x".repeat(65)).is_err());
        assert!(validate_operation_id("a b").is_err());
    }
}
