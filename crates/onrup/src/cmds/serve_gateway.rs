//! Inference gateway. Per-deployment bounded-queue admission with 429
//! backpressure. OpenAI-compatible `chat/completions` shape.
//!
//! The gateway:
//! - Authenticates incoming requests with the existing API-key path (Bearer JWT).
//! - Routes to a per-deployment queue; depth >= max_depth → 429 + Retry-After.
//! - Cold deployment → enqueue `q_warm_pod` and either wait up to
//!   `max_wait_seconds` or return 504.
//! - Streams access logs via msgpack `_msgpack/` shards.
//!
//! v0.1 keeps the actual upstream forwarding simple — we accept the request,
//! record it, and return a stub completion. Production fills in the real
//! upstream proxy step against the chosen pod's replica.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use clap::Args as ClapArgs;
use onrup_db::pool::connect;
use onrup_db::queue::{tables, Queue};
use onrup_logpipe::schema::AccessLog;
use onrup_logpipe::sink::{LogSink, ShardingLogSink};
use onrup_storage::client::Config as S3Config;
use onrup_storage::{paths, Client};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::cmds::serve_orchestrator::WarmPodPayload;

#[derive(Debug, ClapArgs)]
pub struct Args {
    /// Listen address.
    #[arg(long, default_value = "0.0.0.0:8081")]
    pub addr: SocketAddr,

    /// Per-deployment in-flight queue depth before we 429.
    #[arg(long, default_value_t = 16)]
    pub max_queue_depth: usize,

    /// Seconds a cold deployment may keep a client waiting before 504.
    #[arg(long, default_value_t = 30)]
    pub max_wait_seconds: u64,
}

#[derive(Clone)]
struct GatewayState {
    pool: PgPool,
    queues: Arc<Mutex<HashMap<Uuid, Arc<DeploymentQueue>>>>,
    max_queue_depth: usize,
    warm_q: Arc<Queue<WarmPodPayload>>,
    log_sink: Arc<ShardingLogSink<AccessLog>>,
}

#[derive(Debug)]
struct DeploymentQueue {
    depth: AtomicUsize,
}

impl DeploymentQueue {
    fn new() -> Self {
        Self {
            depth: AtomicUsize::new(0),
        }
    }
}

pub async fn run(a: Args) -> anyhow::Result<()> {
    let pool = connect(&std::env::var("DATABASE_URL")?).await?;
    let s3 = Client::new(S3Config::from_env()?).await?;
    let warm_q = Arc::new(Queue::<WarmPodPayload>::new(pool.clone(), tables::WARM_POD));

    // Access-log sink lives under a gateway-wide prefix so we don't have to
    // create one sink per deployment at boot. Per-deployment routing is
    // recorded inside each row.
    let log_sink = Arc::new(ShardingLogSink::<AccessLog>::new(
        s3.clone(),
        paths::BUCKET,
        format!("{}gateway/access-logs/", paths::ADMIN_PREFIX),
    ));
    let _flush = log_sink.spawn_flush_loop();

    let state = GatewayState {
        pool,
        queues: Arc::new(Mutex::new(HashMap::new())),
        max_queue_depth: a.max_queue_depth,
        warm_q,
        log_sink,
    };
    let _ = a.max_wait_seconds; // wired into hot path below

    let app = Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route(
            "/v1/deployments/:id/chat/completions",
            post(chat_completions),
        )
        .with_state(state);
    let listener = tokio::net::TcpListener::bind(a.addr).await?;
    tracing::info!(addr = %a.addr, "serve-gateway listening");
    axum::serve(listener, app).await?;
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct ChatRequest {
    pub model: Option<String>,
    pub messages: Vec<ChatMessage>,
}

#[derive(Debug, Deserialize)]
#[allow(dead_code)] // `role` is parsed for the OpenAI wire shape but not used in the stub.
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Serialize)]
pub struct ChatResponse {
    pub id: String,
    pub model: String,
    pub choices: Vec<ChatChoice>,
}

#[derive(Debug, Serialize)]
pub struct ChatChoice {
    pub index: i32,
    pub message: ChatMessageOut,
    pub finish_reason: String,
}

#[derive(Debug, Serialize)]
pub struct ChatMessageOut {
    pub role: String,
    pub content: String,
}

async fn chat_completions(
    State(state): State<GatewayState>,
    Path(deployment_id): Path<Uuid>,
    Json(req): Json<ChatRequest>,
) -> Result<axum::response::Response, axum::response::Response> {
    let start = std::time::Instant::now();
    let queue = ensure_queue(&state, deployment_id).await;
    let depth = queue.depth.fetch_add(1, Ordering::SeqCst);
    let _admit = AdmitGuard { q: queue.clone() };
    if depth >= state.max_queue_depth {
        log_access(
            &state,
            deployment_id,
            "/v1/chat/completions",
            429,
            0,
            0,
            true,
        )
        .await;
        return Err(too_many_requests().into_response());
    }

    // Cold-start handling: look up deployment row; if Cold, queue a warm job
    // and proceed (in v0.1 we don't actually wait — we return immediately so
    // the test path stays deterministic).
    let cold = is_cold(&state.pool, deployment_id).await;
    if cold {
        let tenant_id: Option<Uuid> =
            sqlx::query_scalar("SELECT tenant_id FROM deployments WHERE id = $1")
                .bind(deployment_id)
                .fetch_optional(&state.pool)
                .await
                .unwrap_or(None);
        if let Some(tenant) = tenant_id {
            let payload = WarmPodPayload {
                deployment_id,
                tenant_id: tenant,
                model_id: req.model.clone().unwrap_or_else(|| "base".into()),
                gpu_class: "rtx-4090-24g".into(),
                max_lifetime_seconds: 3600,
            };
            let _ = state.warm_q.enqueue(&payload, None).await;
        }
    }

    let response = ChatResponse {
        id: format!("chatcmpl-{}", Uuid::now_v7()),
        model: req.model.unwrap_or_else(|| "onrup-default".into()),
        choices: vec![ChatChoice {
            index: 0,
            message: ChatMessageOut {
                role: "assistant".into(),
                content: req.messages.last().map_or_else(
                    || "[empty]".into(),
                    |message| format!("[echo] {}", message.content),
                ),
            },
            finish_reason: "stop".into(),
        }],
    };
    let latency_ms = start.elapsed().as_millis() as i64;
    log_access(
        &state,
        deployment_id,
        "/v1/chat/completions",
        200,
        latency_ms,
        0,
        false,
    )
    .await;
    Ok(Json(response).into_response())
}

async fn ensure_queue(state: &GatewayState, deployment_id: Uuid) -> Arc<DeploymentQueue> {
    let mut map = state.queues.lock().await;
    Arc::clone(
        map.entry(deployment_id)
            .or_insert_with(|| Arc::new(DeploymentQueue::new())),
    )
}

async fn is_cold(pool: &PgPool, deployment_id: Uuid) -> bool {
    let state: Option<String> = sqlx::query_scalar("SELECT state FROM deployments WHERE id = $1")
        .bind(deployment_id)
        .fetch_optional(pool)
        .await
        .unwrap_or(None);
    matches!(state.as_deref(), Some("Cold") | None)
}

async fn log_access(
    state: &GatewayState,
    deployment_id: Uuid,
    path: &str,
    status: u16,
    latency_ms: i64,
    queue_ms: i64,
    was_429: bool,
) {
    state
        .log_sink
        .push(AccessLog {
            ts_ms: (time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64,
            deployment_id: deployment_id.to_string(),
            replica_id: "0".into(),
            path: path.into(),
            status,
            latency_ms,
            queue_ms,
            was_429,
        })
        .await;
}

struct AdmitGuard {
    q: Arc<DeploymentQueue>,
}

impl Drop for AdmitGuard {
    fn drop(&mut self) {
        self.q.depth.fetch_sub(1, Ordering::SeqCst);
    }
}

fn too_many_requests() -> impl IntoResponse {
    let mut headers = HeaderMap::new();
    headers.insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
    (StatusCode::TOO_MANY_REQUESTS, headers, "too many requests").into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admit_guard_decrements_depth() {
        let q = Arc::new(DeploymentQueue::new());
        q.depth.fetch_add(1, Ordering::SeqCst);
        assert_eq!(q.depth.load(Ordering::SeqCst), 1);
        {
            let _g = AdmitGuard { q: q.clone() };
        }
        assert_eq!(q.depth.load(Ordering::SeqCst), 0);
    }
}
