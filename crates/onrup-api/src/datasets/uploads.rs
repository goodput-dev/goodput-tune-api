//! Presigned resumable multipart upload for tenant data assets.
//!
//! ```text
//! POST   /v1/data-assets/uploads              -> {upload_id, asset_id, part_size, expires_at}
//! POST   /v1/data-assets/uploads/:id/parts    -> {part_number, url}
//! POST   /v1/data-assets/uploads/:id/complete -> {asset_id, operation_id}
//! GET    /v1/data-assets/uploads/:id          -> session + parts already stored
//! DELETE /v1/data-assets/uploads/:id          -> abort, releasing stored parts
//! ```
//!
//! The browser PUTs each part directly to object storage with a short-lived
//! presigned URL; dataset bytes never transit the API pod. That keeps a 20 GiB
//! upload from pinning a 512Mi API container and lets a dropped connection
//! resume at part granularity instead of restarting.
//!
//! Session state lives in object storage, not PostgreSQL — `docs/architecture.md`
//! reserves Postgres for identity and commerce, and it also means any replica
//! can serve a resume for an upload a different replica began. The S3 multipart
//! upload is itself the durable record of which parts have landed, so the
//! manifest only has to carry what S3 does not: the declared asset metadata.

use std::time::Duration;

use aws_sdk_s3::presigning::PresigningConfig;
use aws_sdk_s3::primitives::ByteStream;
use aws_sdk_s3::types::{CompletedMultipartUpload, CompletedPart};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use onrup_core::ids::DatasetId;
use onrup_storage::{paths, tenant::TenantClient};

use crate::error::{ApiError, ApiResult};
use crate::middleware::db::TenantDb;
use crate::state::AppState;

/// S3 requires every part except the last to be at least 5 MiB, and caps a
/// multipart upload at 10 000 parts. 16 MiB keeps a 160 GiB asset inside the
/// part limit while staying small enough that a failed part is cheap to retry.
const PART_SIZE: i64 = 16 * 1024 * 1024;
const MIN_PART_SIZE: i64 = 5 * 1024 * 1024;
const MAX_PARTS: i64 = 10_000;

/// Ceiling on a single declared asset. Above this the part count would exceed
/// `MAX_PARTS` at `PART_SIZE`.
const MAX_ASSET_BYTES: i64 = PART_SIZE * MAX_PARTS;

/// Presigned part URLs are handed out one at a time and used immediately.
const PART_URL_TTL: Duration = Duration::from_mins(15);

/// How long an abandoned session stays resumable.
///
/// Enforcement lives in `onrup storage-janitor` (daily CronJob), which aborts
/// multipart uploads older than 48h. Abandoned parts are billed and count
/// against the bucket's 50M object ceiling while being invisible to a normal
/// object LIST, so this TTL is only meaningful because that job runs.
const SESSION_TTL_HOURS: i64 = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataAssetKind {
    TrainingFull,
    TrainingSeed,
    EvaluationFull,
    EvaluationSeed,
}

/// Session manifest persisted at `tenants/<t>/data-assets/<id>/upload.json`.
#[derive(Debug, Serialize, Deserialize)]
struct UploadManifest {
    asset_id: String,
    tenant_id: String,
    kind: DataAssetKind,
    name: String,
    content_type: String,
    size_bytes: i64,
    part_size: i64,
    part_count: i64,
    /// The S3-side multipart upload identifier. Required by every subsequent
    /// UploadPart / CompleteMultipartUpload / AbortMultipartUpload call.
    s3_upload_id: String,
    object_key: String,
    created_at: String,
    expires_at: String,
}

// ---- POST /v1/data-assets/uploads ----

#[derive(Debug, Deserialize)]
pub struct CreateUploadRequest {
    pub name: String,
    pub kind: DataAssetKind,
    #[serde(default)]
    pub content_type: Option<String>,
    pub size_bytes: i64,
}

#[derive(Debug, Serialize)]
pub struct CreateUploadResponse {
    pub upload_id: String,
    pub asset_id: String,
    pub part_size: i64,
    pub expires_at: String,
}

pub async fn create_upload(
    State(state): State<AppState>,
    db: TenantDb,
    Json(body): Json<CreateUploadRequest>,
) -> ApiResult<(StatusCode, Json<CreateUploadResponse>)> {
    let tenant_id = db.auth.tenant_id;

    if body.size_bytes <= 0 {
        return Err(ApiError::bad_request(
            "uploads.invalid_size",
            "size_bytes must be positive",
        ));
    }
    if body.size_bytes > MAX_ASSET_BYTES {
        return Err(ApiError::bad_request_with(
            "uploads.too_large",
            "asset exceeds the maximum upload size",
            serde_json::json!({"max_bytes": MAX_ASSET_BYTES}),
        ));
    }
    let file_name = sanitize_file_name(&body.name)?;

    let asset_id = DatasetId::new();
    let object_key = paths::data_asset_object(&tenant_id, &asset_id, &file_name);

    let s3 = (*state.storage).clone();
    let tenant = TenantClient::new(s3.clone(), tenant_id);
    let object_key = tenant
        .scoped_key(&object_key)
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("{e}")))?
        .to_string();

    let content_type = body
        .content_type
        .filter(|c| !c.trim().is_empty())
        .unwrap_or_else(|| "application/octet-stream".to_string());

    let created = s3
        .inner()
        .create_multipart_upload()
        .bucket(tenant.bucket())
        .key(&object_key)
        .content_type(&content_type)
        .send()
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("s3 create_multipart_upload: {e}")))?;

    let s3_upload_id = created.upload_id().ok_or_else(|| {
        ApiError::Internal(anyhow::anyhow!(
            "object storage returned no multipart upload id"
        ))
    })?;

    let now = OffsetDateTime::now_utc();
    let expires = now + time::Duration::hours(SESSION_TTL_HOURS);
    let part_count = ceil_div(body.size_bytes, PART_SIZE);

    let manifest = UploadManifest {
        asset_id: asset_id.to_string(),
        tenant_id: tenant_id.to_string(),
        kind: body.kind,
        name: file_name,
        content_type,
        size_bytes: body.size_bytes,
        part_size: PART_SIZE,
        part_count,
        s3_upload_id: s3_upload_id.to_string(),
        object_key,
        created_at: rfc3339(now),
        expires_at: rfc3339(expires),
    };

    write_manifest(&state, &tenant, &asset_id, &manifest).await?;

    Ok((
        StatusCode::CREATED,
        Json(CreateUploadResponse {
            // The asset id *is* the upload id. Keeping them equal means a
            // resume needs only the id the client already stored, and there is
            // no second lookup table to keep consistent.
            upload_id: asset_id.to_string(),
            asset_id: asset_id.to_string(),
            part_size: PART_SIZE,
            expires_at: manifest.expires_at.clone(),
        }),
    ))
}

// ---- POST /v1/data-assets/uploads/:id/parts ----

#[derive(Debug, Deserialize)]
pub struct SignPartRequest {
    pub part_number: i32,
}

#[derive(Debug, Serialize)]
pub struct SignPartResponse {
    pub part_number: i32,
    pub url: String,
    pub expires_in: u64,
}

pub async fn sign_part(
    State(state): State<AppState>,
    db: TenantDb,
    Path(id): Path<String>,
    Json(body): Json<SignPartRequest>,
) -> ApiResult<Json<SignPartResponse>> {
    let tenant_id = db.auth.tenant_id;
    let asset_id = parse_asset_id(&id)?;
    let s3 = (*state.storage).clone();
    let tenant = TenantClient::new(s3.clone(), tenant_id);
    let manifest = read_manifest(&tenant, &asset_id).await?;

    if body.part_number < 1 || i64::from(body.part_number) > manifest.part_count {
        return Err(ApiError::bad_request_with(
            "uploads.invalid_part_number",
            "part_number is outside this upload's range",
            serde_json::json!({"part_count": manifest.part_count}),
        ));
    }

    let presigned = s3
        .inner()
        .upload_part()
        .bucket(tenant.bucket())
        .key(&manifest.object_key)
        .upload_id(&manifest.s3_upload_id)
        .part_number(body.part_number)
        .presigned(
            PresigningConfig::expires_in(PART_URL_TTL)
                .map_err(|e| ApiError::Internal(anyhow::anyhow!("presign config: {e}")))?,
        )
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("presign upload_part: {e}")))?;

    Ok(Json(SignPartResponse {
        part_number: body.part_number,
        url: presigned.uri().to_string(),
        expires_in: PART_URL_TTL.as_secs(),
    }))
}

// ---- POST /v1/data-assets/uploads/:id/complete ----

#[derive(Debug, Deserialize)]
pub struct CompletedPartInput {
    pub part_number: i32,
    pub etag: String,
}

#[derive(Debug, Deserialize)]
pub struct CompleteUploadRequest {
    pub parts: Vec<CompletedPartInput>,
}

#[derive(Debug, Serialize)]
pub struct CompleteUploadResponse {
    pub asset_id: String,
    pub operation_id: String,
}

pub async fn complete_upload(
    State(state): State<AppState>,
    mut db: TenantDb,
    Path(id): Path<String>,
    Json(body): Json<CompleteUploadRequest>,
) -> ApiResult<Json<CompleteUploadResponse>> {
    let tenant_id = db.auth.tenant_id;
    let asset_id = parse_asset_id(&id)?;
    let s3 = (*state.storage).clone();
    let tenant = TenantClient::new(s3.clone(), tenant_id);
    let manifest = read_manifest(&tenant, &asset_id).await?;

    if body.parts.is_empty() {
        return Err(ApiError::bad_request(
            "uploads.no_parts",
            "parts must not be empty",
        ));
    }
    if i64::try_from(body.parts.len()).unwrap_or(i64::MAX) != manifest.part_count {
        return Err(ApiError::bad_request_with(
            "uploads.incomplete",
            "the part list does not cover the declared size",
            serde_json::json!({
                "expected_parts": manifest.part_count,
                "received_parts": body.parts.len(),
            }),
        ));
    }

    // S3 requires ascending part numbers. Sort rather than reject: the client
    // may legitimately have retried parts out of order.
    let mut parts = body.parts;
    parts.sort_by_key(|p| p.part_number);

    let mut completed = Vec::with_capacity(parts.len());
    for (index, part) in parts.iter().enumerate() {
        let expected = i32::try_from(index + 1).unwrap_or(i32::MAX);
        if part.part_number != expected {
            return Err(ApiError::bad_request_with(
                "uploads.part_gap",
                "part numbers must be contiguous starting at 1",
                serde_json::json!({"expected": expected, "received": part.part_number}),
            ));
        }
        completed.push(
            CompletedPart::builder()
                .part_number(part.part_number)
                .e_tag(part.etag.trim_matches('"'))
                .build(),
        );
    }

    s3.inner()
        .complete_multipart_upload()
        .bucket(tenant.bucket())
        .key(&manifest.object_key)
        .upload_id(&manifest.s3_upload_id)
        .multipart_upload(
            CompletedMultipartUpload::builder()
                .set_parts(Some(completed))
                .build(),
        )
        .send()
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("s3 complete_multipart_upload: {e}")))?;

    // The assembled object is immutable from here. Write the intent manifest
    // that a validation Job will claim; `result.json` is written by that Job,
    // not by the API.
    let operation_id = uuid::Uuid::now_v7().to_string();
    let intent = serde_json::json!({
        "operation_id": operation_id,
        "kind": "data-asset.validate",
        "tenant_id": tenant_id.to_string(),
        "asset_id": asset_id.to_string(),
        "asset_kind": manifest.kind,
        "object_key": manifest.object_key,
        "size_bytes": manifest.size_bytes,
        "content_type": manifest.content_type,
        "created_at": rfc3339(OffsetDateTime::now_utc()),
    });
    let intent_key = paths::data_asset_intent(&tenant_id, &asset_id);
    put_json(&state, &tenant, &intent_key, &intent).await?;

    // Record the asset in the tenant's dataset list so it shows up in the
    // console. The row is a pointer to object storage, not the asset itself.
    let row = onrup_db::datasets::insert(
        db.conn(),
        tenant_id,
        &manifest.name,
        kind_source_format(manifest.kind),
        &paths::data_asset_prefix(&tenant_id, &asset_id),
    )
    .await?;
    onrup_db::datasets::update_state(db.conn(), row.id, super::STATE_VALIDATING).await?;

    // Session manifest has served its purpose; leaving it would make an
    // already-completed upload look resumable.
    let manifest_key = paths::data_asset_upload_manifest(&tenant_id, &asset_id);
    let _ = s3
        .inner()
        .delete_object()
        .bucket(tenant.bucket())
        .key(&manifest_key)
        .send()
        .await;

    Ok(Json(CompleteUploadResponse {
        asset_id: asset_id.to_string(),
        operation_id,
    }))
}

// ---- GET /v1/data-assets/uploads/:id ----

#[derive(Debug, Serialize)]
pub struct UploadStatusResponse {
    pub upload_id: String,
    pub asset_id: String,
    pub part_size: i64,
    pub part_count: i64,
    pub size_bytes: i64,
    pub expires_at: String,
    /// Parts object storage has actually stored. The client resumes from here
    /// rather than trusting its own local record, which may be stale after a
    /// crash or a browser restart.
    pub uploaded_parts: Vec<UploadedPart>,
}

#[derive(Debug, Serialize)]
pub struct UploadedPart {
    pub part_number: i32,
    pub etag: String,
    pub size: i64,
}

pub async fn upload_status(
    State(state): State<AppState>,
    db: TenantDb,
    Path(id): Path<String>,
) -> ApiResult<Json<UploadStatusResponse>> {
    let tenant_id = db.auth.tenant_id;
    let asset_id = parse_asset_id(&id)?;
    let s3 = (*state.storage).clone();
    let tenant = TenantClient::new(s3.clone(), tenant_id);
    let manifest = read_manifest(&tenant, &asset_id).await?;

    let listed = s3
        .inner()
        .list_parts()
        .bucket(tenant.bucket())
        .key(&manifest.object_key)
        .upload_id(&manifest.s3_upload_id)
        .send()
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("s3 list_parts: {e}")))?;

    let uploaded_parts = listed
        .parts()
        .iter()
        .map(|p| UploadedPart {
            part_number: p.part_number().unwrap_or_default(),
            etag: p.e_tag().unwrap_or_default().trim_matches('"').to_string(),
            size: p.size().unwrap_or_default(),
        })
        .collect();

    Ok(Json(UploadStatusResponse {
        upload_id: manifest.asset_id.clone(),
        asset_id: manifest.asset_id.clone(),
        part_size: manifest.part_size,
        part_count: manifest.part_count,
        size_bytes: manifest.size_bytes,
        expires_at: manifest.expires_at.clone(),
        uploaded_parts,
    }))
}

// ---- DELETE /v1/data-assets/uploads/:id ----

pub async fn abort_upload(
    State(state): State<AppState>,
    db: TenantDb,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let tenant_id = db.auth.tenant_id;
    let asset_id = parse_asset_id(&id)?;
    let s3 = (*state.storage).clone();
    let tenant = TenantClient::new(s3.clone(), tenant_id);
    let manifest = read_manifest(&tenant, &asset_id).await?;

    // Aborting releases the stored parts. Without it they are invisible to
    // ListObjects but still billed.
    s3.inner()
        .abort_multipart_upload()
        .bucket(tenant.bucket())
        .key(&manifest.object_key)
        .upload_id(&manifest.s3_upload_id)
        .send()
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("s3 abort_multipart_upload: {e}")))?;

    let manifest_key = paths::data_asset_upload_manifest(&tenant_id, &asset_id);
    let _ = s3
        .inner()
        .delete_object()
        .bucket(tenant.bucket())
        .key(&manifest_key)
        .send()
        .await;

    Ok(StatusCode::NO_CONTENT)
}

// ---- helpers ----

fn parse_asset_id(raw: &str) -> ApiResult<DatasetId> {
    raw.parse()
        .map_err(|_| ApiError::bad_request("uploads.invalid_id", "invalid upload id"))
}

/// Reject anything that could escape the asset prefix or confuse a downstream
/// consumer. The name is attacker-controlled: it arrives from a browser file
/// picker and is concatenated into an object key.
fn sanitize_file_name(raw: &str) -> ApiResult<String> {
    let name = raw.trim().rsplit(['/', '\\']).next().unwrap_or("").trim();
    let invalid = name.is_empty()
        || name == "."
        || name == ".."
        || name.len() > 255
        || name
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\'));
    if invalid {
        return Err(ApiError::bad_request(
            "uploads.invalid_name",
            "name must be a plain file name",
        ));
    }
    Ok(name.to_string())
}

fn kind_source_format(kind: DataAssetKind) -> &'static str {
    match kind {
        DataAssetKind::TrainingFull | DataAssetKind::TrainingSeed => "jsonl-sharegpt",
        DataAssetKind::EvaluationFull | DataAssetKind::EvaluationSeed => "jsonl-eval",
    }
}

/// `i64::div_ceil` is still unstable for signed integers; both operands are
/// validated positive before this is called.
fn ceil_div(numerator: i64, denominator: i64) -> i64 {
    (numerator + denominator - 1) / denominator
}

fn rfc3339(t: OffsetDateTime) -> String {
    t.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| t.unix_timestamp().to_string())
}

async fn write_manifest(
    state: &AppState,
    tenant: &TenantClient,
    asset_id: &DatasetId,
    manifest: &UploadManifest,
) -> ApiResult<()> {
    let key = paths::data_asset_upload_manifest(&tenant.tenant_id(), asset_id);
    let value = serde_json::to_value(manifest)
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("encode upload manifest: {e}")))?;
    put_json(state, tenant, &key, &value).await
}

async fn read_manifest(tenant: &TenantClient, asset_id: &DatasetId) -> ApiResult<UploadManifest> {
    let key = paths::data_asset_upload_manifest(&tenant.tenant_id(), asset_id);
    let key = tenant
        .scoped_key(&key)
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("{e}")))?;

    let resp = tenant
        .inner()
        .inner()
        .get_object()
        .bucket(tenant.bucket())
        .key(key)
        .send()
        .await
        // A missing manifest is the ordinary "unknown or already-finished
        // upload" case, not a server fault.
        .map_err(|_| ApiError::not_found("uploads.not_found"))?;

    let bytes = resp
        .body
        .collect()
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("read upload manifest: {e}")))?
        .into_bytes();

    let manifest: UploadManifest = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("decode upload manifest: {e}")))?;

    // The key is already tenant-scoped, so this can only trip on a manifest
    // written by an earlier, buggy version. Fail closed.
    if manifest.tenant_id != tenant.tenant_id().to_string() {
        return Err(ApiError::not_found("uploads.not_found"));
    }
    if manifest.part_size < MIN_PART_SIZE {
        return Err(ApiError::Internal(anyhow::anyhow!(
            "upload manifest declares a part size below the S3 minimum"
        )));
    }

    Ok(manifest)
}

async fn put_json(
    _state: &AppState,
    tenant: &TenantClient,
    key: &str,
    value: &serde_json::Value,
) -> ApiResult<()> {
    let key = tenant
        .scoped_key(key)
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("{e}")))?;
    let bytes = serde_json::to_vec_pretty(value)
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("encode json: {e}")))?;
    tenant
        .inner()
        .inner()
        .put_object()
        .bucket(tenant.bucket())
        .key(key)
        .content_type("application/json")
        .body(ByteStream::from(bytes))
        .send()
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("s3 put_object {key}: {e}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_cannot_escape_the_asset_prefix() {
        assert!(sanitize_file_name("../../etc/passwd").is_ok_and(|n| n == "passwd"));
        assert!(sanitize_file_name("data.jsonl").is_ok_and(|n| n == "data.jsonl"));
        assert!(sanitize_file_name("").is_err());
        assert!(sanitize_file_name("..").is_err());
        assert!(sanitize_file_name("a\u{0}b").is_err());
        assert!(sanitize_file_name(&"x".repeat(256)).is_err());
    }

    #[test]
    fn part_count_covers_the_whole_asset() {
        // A trailing partial part must still get its own part number.
        assert_eq!(ceil_div(PART_SIZE + 1, PART_SIZE), 2);
        assert_eq!(ceil_div(PART_SIZE, PART_SIZE), 1);
        assert_eq!(ceil_div(1, PART_SIZE), 1);
    }

    #[test]
    fn max_asset_stays_within_the_s3_part_limit() {
        assert!(ceil_div(MAX_ASSET_BYTES, PART_SIZE) <= MAX_PARTS);
    }
}
