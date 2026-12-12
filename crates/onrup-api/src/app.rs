//! Top-level router builder. Composes module routes onto one `axum::Router`.

use axum::http::{header, HeaderValue, Method};
use axum::routing::{delete, get, post};
use axum::Router;
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::trace::TraceLayer;

use crate::datasets::routes as datasets_routes;
use crate::routes::{auth_routes, dev, health, internal, keys, me, operations, runs};
use crate::state::AppState;

pub fn router(state: AppState) -> Router {
    let env_is_local = state.env.is_local();

    let v1 = Router::new()
        // Auth
        .route("/auth/magic-link", post(auth_routes::magic_link))
        .route("/auth/exchange", post(auth_routes::exchange))
        .route("/auth/refresh", post(auth_routes::refresh))
        .route("/auth/logout", post(auth_routes::logout))
        // Me
        .route("/me", get(me::me))
        // Keys
        .route("/keys", post(keys::create).get(keys::list))
        .route("/keys/:id", delete(keys::revoke))
        // Datasets (legacy single-request form upload; kept for the CLI and
        // smoke scripts. Browsers use the data-asset upload routes below.)
        .route("/datasets", post(datasets_routes::upload).get(datasets_routes::list))
        .route("/datasets/:id", get(datasets_routes::detail))
        .route("/datasets/:id/report", get(datasets_routes::report))
        // Data assets — presigned resumable multipart upload. The browser PUTs
        // each part straight to object storage; bytes never cross the API pod.
        .route("/data-assets/uploads", post(datasets_routes::create_upload))
        .route(
            "/data-assets/uploads/:id/parts",
            post(datasets_routes::sign_part),
        )
        .route(
            "/data-assets/uploads/:id/complete",
            post(datasets_routes::complete_upload),
        )
        .route(
            "/data-assets/uploads/:id",
            get(datasets_routes::upload_status).delete(datasets_routes::abort_upload),
        )
        // Runs — create validates, submit is the step that commits money.
        .route("/runs", post(runs::create).get(runs::list))
        .route("/runs/:id", get(runs::detail))
        .route("/runs/:id/submit", post(runs::submit))
        .route("/runs/:id/cancel", post(runs::cancel))
        // Operations — one progress contract for uploads, runs, evaluations,
        // and publications. /stream is standard SSE but header-authenticated,
        // so the console reads it with fetch() rather than EventSource.
        .route("/operations/:id", get(operations::detail))
        .route("/operations/:id/events", get(operations::list_events))
        .route("/operations/:id/stream", get(operations::stream))
        // Billing — entitlement and spend visibility for the console.
        .route("/billing/entitlement", get(crate::billing::routes::entitlement))
        .route("/billing/usage", get(crate::billing::routes::usage));

    // Internal endpoints used by the on-box onrup-agent. Separate prefix so
    // tenant traffic can never accidentally hit them. Auth is per-instance JWT
    // (`InstanceAuth` extractor on each handler) — distinct from /v1's session
    // + API-key auth.
    let internal_routes = Router::new()
        .route("/heartbeat", post(internal::heartbeat))
        .route("/instance/:id/terminal", post(internal::terminal))
        .route("/instance/:id/control", get(internal::control));

    // Stripe webhooks sit outside /v1: they are authenticated by request
    // signature over the raw body, not by a tenant token, and must not inherit
    // the CORS or auth posture of the tenant API.
    let webhooks = Router::new().route("/stripe", post(crate::billing::routes::stripe_webhook));

    let mut app = Router::new()
        .nest("/v1", v1)
        .nest("/internal", internal_routes)
        .nest("/webhooks", webhooks)
        // Kept as an unauthenticated always-200 alias so existing smoke
        // scripts and the QUICKSTART keep working. Probes use /livez + /readyz.
        .route("/healthz", get(health::livez))
        .route("/livez", get(health::livez))
        .route("/readyz", get(health::readyz));

    if env_is_local {
        app = app.route("/dev/login", post(dev::login));
    }

    app.layer(cors_layer(&state))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

/// CORS for credentialed browser requests.
///
/// The console calls us with `credentials: "include"`, and browsers reject a
/// wildcard `Access-Control-Allow-Origin` on any credentialed request. Origins
/// are therefore an explicit allowlist resolved at startup, and the layer
/// echoes the matching origin back with `Allow-Credentials: true`.
fn cors_layer(state: &AppState) -> CorsLayer {
    let origins: Vec<HeaderValue> = state
        .config
        .cors_allowed_origins
        .iter()
        .filter_map(|o| {
            let parsed = HeaderValue::from_str(o).ok();
            if parsed.is_none() {
                tracing::error!(origin = %o, "ignoring un-encodable CORS origin");
            }
            parsed
        })
        .collect();

    CorsLayer::new()
        .allow_origin(AllowOrigin::list(origins))
        .allow_credentials(true)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE])
        // Browsers hide non-safelisted response headers from fetch() unless
        // they are explicitly exposed; the upload client reads ETag.
        .expose_headers([header::ETAG])
        .max_age(std::time::Duration::from_mins(10))
}
