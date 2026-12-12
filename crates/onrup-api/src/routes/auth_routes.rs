//! Magic-link, exchange, refresh, logout.

use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use time::{Duration as TimeDuration, OffsetDateTime};

use crate::auth::jwt::issue_session;
use crate::error::{ApiError, ApiResult};
use crate::state::{AppState, EmailTransport, SmtpConfig};

const MAGIC_CODE_TTL_MIN: i64 = 10;
const REFRESH_TOKEN_TTL_DAYS: i64 = 30;

// ---- POST /v1/auth/magic-link ----

#[derive(Debug, Deserialize)]
pub struct MagicLinkRequest {
    pub email: String,
}

pub async fn magic_link(
    State(state): State<AppState>,
    Json(body): Json<MagicLinkRequest>,
) -> ApiResult<StatusCode> {
    let email = body.email.trim().to_lowercase();
    if email.is_empty() || !email.contains('@') {
        return Err(ApiError::bad_request("auth.invalid_email", "invalid email"));
    }

    // Always 204, regardless of whether the email exists. This prevents
    // enumerating registered emails. For non-tenants the code goes
    // unsent (we still record it, but the exchange will fail to find a tenant).
    let mut conn = state.auth_conn().await?;
    let tenant_exists = onrup_db::tenants::find_by_email(&mut *conn, &email)
        .await?
        .is_some();

    let plaintext_code = random_token(32);
    let code_hash = blake3_hex(&plaintext_code);
    let expires = OffsetDateTime::now_utc() + TimeDuration::minutes(MAGIC_CODE_TTL_MIN);
    onrup_db::magic_link_codes::insert(&mut *conn, &code_hash, &email, expires).await?;
    drop(conn);

    if tenant_exists {
        // Detached so the response latency does not depend on SMTP round-trip
        // time. Awaiting the send here would turn "always 204" into a timing
        // oracle: a registered address would answer measurably slower than an
        // unregistered one, re-opening the enumeration hole the constant
        // status code exists to close.
        let transport = Arc::clone(&state.email);
        let console_base_url = state.config.console_base_url.clone();
        tokio::spawn(async move {
            if let Err(e) =
                send_magic_email(&transport, &email, &plaintext_code, &console_base_url).await
            {
                // Never log the code itself.
                tracing::error!(error = %e, "failed to deliver magic-link email");
            }
        });
    }

    Ok(StatusCode::NO_CONTENT)
}

// ---- POST /v1/auth/exchange ----

#[derive(Debug, Deserialize)]
pub struct ExchangeRequest {
    pub email: String,
    pub code: String,
}

#[derive(Debug, Serialize)]
pub struct ExchangeResponse {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: i64,
    pub tenant_id: String,
}

pub async fn exchange(
    State(state): State<AppState>,
    Json(body): Json<ExchangeRequest>,
) -> ApiResult<Json<ExchangeResponse>> {
    let email = body.email.trim().to_lowercase();
    let code_hash = blake3_hex(&body.code);

    let mut conn = state.auth_conn().await?;
    let entry = onrup_db::magic_link_codes::find(&mut *conn, &code_hash)
        .await?
        .ok_or_else(|| ApiError::unauthorized("auth.invalid_code"))?;

    if entry.email.to_lowercase() != email {
        return Err(ApiError::unauthorized("auth.invalid_code"));
    }
    if entry.used_at.is_some() {
        return Err(ApiError::unauthorized("auth.code_used"));
    }
    if entry.expires_at < OffsetDateTime::now_utc() {
        return Err(ApiError::unauthorized("auth.code_expired"));
    }

    let used = onrup_db::magic_link_codes::mark_used(&mut *conn, &code_hash).await?;
    if used == 0 {
        // race: another request consumed it.
        return Err(ApiError::unauthorized("auth.code_used"));
    }

    let tenant = onrup_db::tenants::find_by_email(&mut *conn, &email)
        .await?
        .ok_or_else(|| ApiError::unauthorized("auth.no_account"))?;

    let access_token = issue_session(&state.jwt, tenant.id, &tenant.role)
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("jwt issue: {e}")))?;
    let (refresh_token, refresh_hash) = make_refresh_token();
    let refresh_expires = OffsetDateTime::now_utc() + TimeDuration::days(REFRESH_TOKEN_TTL_DAYS);
    onrup_db::refresh_tokens::insert(&mut *conn, tenant.id, &refresh_hash, refresh_expires).await?;

    Ok(Json(ExchangeResponse {
        access_token,
        refresh_token,
        expires_in: 15 * 60,
        tenant_id: tenant.id.to_string(),
    }))
}

// ---- POST /v1/auth/refresh ----

#[derive(Debug, Deserialize)]
pub struct RefreshRequest {
    pub refresh_token: String,
}

#[derive(Debug, Serialize)]
pub struct RefreshResponse {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: i64,
}

pub async fn refresh(
    State(state): State<AppState>,
    Json(body): Json<RefreshRequest>,
) -> ApiResult<Json<RefreshResponse>> {
    let hash = blake3_hex(&body.refresh_token);
    let mut conn = state.auth_conn().await?;
    let row = onrup_db::refresh_tokens::find_by_hash(&mut *conn, &hash)
        .await?
        .ok_or_else(|| ApiError::unauthorized("auth.invalid_refresh"))?;

    let now = OffsetDateTime::now_utc();
    if row.revoked_at.is_some() {
        return Err(ApiError::unauthorized("auth.invalid_refresh"));
    }
    if row.expires_at < now {
        return Err(ApiError::unauthorized("auth.refresh_expired"));
    }
    if row.used_at.is_some() {
        // Reuse detected → revoke ALL tokens for this tenant.
        let _ = onrup_db::refresh_tokens::revoke_all_for_tenant(&mut *conn, row.tenant_id).await;
        return Err(ApiError::unauthorized("auth.refresh_reused"));
    }

    let _ = onrup_db::refresh_tokens::mark_used(&mut *conn, row.id).await?;
    let tenant = onrup_db::tenants::find_by_id(&mut *conn, row.tenant_id)
        .await?
        .ok_or_else(|| ApiError::unauthorized("auth.no_account"))?;
    let access_token = issue_session(&state.jwt, tenant.id, &tenant.role)
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("jwt issue: {e}")))?;
    let (new_refresh, new_hash) = make_refresh_token();
    let new_expires = now + TimeDuration::days(REFRESH_TOKEN_TTL_DAYS);
    onrup_db::refresh_tokens::insert(&mut *conn, tenant.id, &new_hash, new_expires).await?;

    Ok(Json(RefreshResponse {
        access_token,
        refresh_token: new_refresh,
        expires_in: 15 * 60,
    }))
}

// ---- POST /v1/auth/logout ----

#[derive(Debug, Deserialize)]
pub struct LogoutRequest {
    pub refresh_token: String,
}

pub async fn logout(
    State(state): State<AppState>,
    Json(body): Json<LogoutRequest>,
) -> ApiResult<StatusCode> {
    let hash = blake3_hex(&body.refresh_token);
    let mut conn = state.auth_conn().await?;
    if let Some(row) = onrup_db::refresh_tokens::find_by_hash(&mut *conn, &hash).await? {
        let _ = onrup_db::refresh_tokens::revoke(&mut *conn, row.id).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

// ---- helpers ----

fn random_token(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    OsRng.fill_bytes(&mut buf);
    URL_SAFE_NO_PAD.encode(buf)
}

fn make_refresh_token() -> (String, String) {
    let token = random_token(48);
    let hash = blake3_hex(&token);
    (token, hash)
}

fn blake3_hex(s: &str) -> String {
    blake3::hash(s.as_bytes()).to_hex().to_string()
}

async fn send_magic_email(
    transport: &EmailTransport,
    email: &str,
    code: &str,
    console_base_url: &str,
) -> anyhow::Result<()> {
    match transport {
        EmailTransport::Console => {
            // Plain stderr so it stands out in dev logs. `EmailTransport`
            // cannot be built with this variant outside ONRUP_ENV=local, so a
            // login code never reaches a production pod log.
            eprintln!("\n──────── magic link for {email} ────────");
            eprintln!("Code: {code}");
            eprintln!("Exchange via:");
            eprintln!(
                "  curl -X POST http://localhost:8080/v1/auth/exchange \\\n    -H 'content-type: application/json' \\\n    -d '{{\"email\":\"{email}\",\"code\":\"{code}\"}}'",
            );
            eprintln!("──────────────────────────────────────────\n");
            Ok(())
        }
        EmailTransport::Smtp(cfg) => send_via_smtp(cfg, email, code, console_base_url).await,
    }
}

async fn send_via_smtp(
    cfg: &SmtpConfig,
    email: &str,
    code: &str,
    console_base_url: &str,
) -> anyhow::Result<()> {
    use lettre::transport::smtp::authentication::Credentials;
    use lettre::{Message, SmtpTransport, Transport};

    let link = format!(
        "{console_base_url}/login/verify?email={}&code={}",
        urlencode(email),
        urlencode(code)
    );
    let body = format!(
        "Sign in to Onrup\n\n\
         Open this link to finish signing in:\n\n  {link}\n\n\
         Or enter this code manually: {code}\n\n\
         The link expires in {MAGIC_CODE_TTL_MIN} minutes and can be used once.\n\
         If you did not request it, you can ignore this email.\n"
    );

    let message = Message::builder()
        .from(cfg.from.parse()?)
        .to(email.parse()?)
        .subject("Your Onrup sign-in link")
        .body(body)?;

    let creds = Credentials::new(cfg.username.clone(), cfg.password.clone());
    let host = cfg.host.clone();
    let port = cfg.port;

    // lettre's async transports need the tokio1 feature set; the blocking
    // transport on a blocking thread keeps the dependency surface small and
    // this send is already detached from the request path.
    tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        let mailer = SmtpTransport::starttls_relay(&host)?
            .port(port)
            .credentials(creds)
            .build();
        mailer.send(&message)?;
        Ok(())
    })
    .await??;

    Ok(())
}

/// Minimal percent-encoding for the two values we place in a query string.
fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for byte in s.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char);
            }
            other => {
                use std::fmt::Write;
                let _ = write!(out, "%{other:02X}");
            }
        }
    }
    out
}
