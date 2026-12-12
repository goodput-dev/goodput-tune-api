//! Dataset HTTP handlers.
//!
//! - `POST /v1/datasets`           — multipart upload
//! - `GET  /v1/datasets`           — list tenant's datasets
//! - `GET  /v1/datasets/{id}`      — detail (with available formats)
//! - `GET  /v1/datasets/{id}/report` — full validation report JSON

use aws_sdk_s3::primitives::ByteStream;
use axum::extract::{Multipart, Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde::Serialize;

use onrup_core::ids::DatasetId;
use onrup_storage::{paths, tenant::TenantClient, Client as S3Client};

use super::adapters::{sharegpt_to_chatml, SourceFormat};
use super::judge::{validate_sharegpt_jsonl, Verdict};
use super::{STATE_FORMATTED, STATE_READY, STATE_VALIDATING, STATE_VALIDATION_FAILED};
use crate::error::{ApiError, ApiResult};
use crate::middleware::db::TenantDb;
use crate::state::AppState;

// Presigned resumable multipart upload lives in its own module; re-exported
// here so the router refers to one dataset route namespace.
pub use super::uploads::{abort_upload, complete_upload, create_upload, sign_part, upload_status};

#[derive(Debug, Serialize)]
pub struct DatasetResponse {
    pub id: String,
    pub name: String,
    pub state: String,
    pub source_format: String,
    pub s3_raw_prefix: String,
    pub validation_report_key: Option<String>,
    pub created_at: String,
    pub formats: Vec<DatasetFormatResponse>,
}

#[derive(Debug, Serialize)]
pub struct DatasetFormatResponse {
    pub id: String,
    pub target_format: String,
    pub state: String,
    pub s3_prefix: String,
}

#[derive(Debug, Serialize)]
pub struct UploadResponse {
    pub id: String,
    pub state: String,
    pub validation: ValidationSummary,
    pub formats: Vec<DatasetFormatResponse>,
}

#[derive(Debug, Serialize)]
pub struct ValidationSummary {
    pub verdict: String,
    pub row_count: usize,
    pub report_key: Option<String>,
}

// ---- POST /v1/datasets ----

pub async fn upload(
    State(state): State<AppState>,
    mut db: TenantDb,
    mut form: Multipart,
) -> ApiResult<(StatusCode, Json<UploadResponse>)> {
    let tenant_id = db.auth.tenant_id;
    // Pull fields from the multipart payload. Two text fields + one file.
    let mut name: Option<String> = None;
    let mut source_format: Option<String> = None;
    let mut target_formats: Vec<String> = Vec::new();
    let mut file_bytes: Option<Vec<u8>> = None;
    let mut file_name: Option<String> = None;

    while let Some(field) = form
        .next_field()
        .await
        .map_err(|e| ApiError::bad_request("datasets.multipart", e.to_string()))?
    {
        let field_name = field.name().unwrap_or("").to_string();
        match field_name.as_str() {
            "name" => name = Some(read_text(field).await?),
            "source_format" => source_format = Some(read_text(field).await?),
            "target_formats" => {
                let raw = read_text(field).await?;
                target_formats = raw
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
            "file" => {
                file_name = field.file_name().map(str::to_string);
                let bytes = field
                    .bytes()
                    .await
                    .map_err(|e| ApiError::bad_request("datasets.upload_io", e.to_string()))?
                    .to_vec();
                file_bytes = Some(bytes);
            }
            _ => {}
        }
    }

    let name = name
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| ApiError::bad_request("datasets.name_required", "name is required"))?;
    let source_format = source_format
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            ApiError::bad_request(
                "datasets.source_format_required",
                "source_format is required",
            )
        })?;
    let bytes = file_bytes
        .ok_or_else(|| ApiError::bad_request("datasets.file_required", "file is required"))?;
    let file_name = file_name.unwrap_or_else(|| "data.jsonl".to_string());

    if SourceFormat::parse(&source_format).is_none() {
        return Err(ApiError::bad_request_with(
            "datasets.unsupported_source_format",
            &format!("unsupported source_format `{source_format}`"),
            serde_json::json!({"supported": ["jsonl-sharegpt"]}),
        ));
    }

    // Default target_formats: convert sharegpt → sft-chatml.
    if target_formats.is_empty() {
        target_formats.push("sft-chatml".to_string());
    }
    for tf in &target_formats {
        if tf != "sft-chatml" {
            return Err(ApiError::bad_request_with(
                "datasets.unsupported_target_format",
                &format!("unsupported target_format `{tf}`"),
                serde_json::json!({"supported": ["sft-chatml"]}),
            ));
        }
    }

    // 1) Insert the row in Uploading.
    let row = onrup_db::datasets::insert(db.conn(), tenant_id, &name, &source_format, "").await?;

    // 2) PutObject to s3://onrup/tenants/<tenant>/datasets/<id>/raw/<file_name>
    let s3 = (*state.storage).clone();
    let tenant = TenantClient::new(s3.clone(), tenant_id);
    ensure_bucket(&s3, tenant.bucket()).await?;

    let raw_prefix = paths::dataset_raw_prefix(&tenant_id, &row.id);
    let raw_key = format!("{raw_prefix}{file_name}");
    let raw_key_checked = tenant
        .scoped_key(&raw_key)
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("{e}")))?;
    s3.inner()
        .put_object()
        .bucket(tenant.bucket())
        .key(raw_key_checked)
        .body(ByteStream::from(bytes.clone()))
        .send()
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("s3 put_object raw: {e}")))?;

    // Update s3_raw_prefix on the row (we know it now).
    sqlx::query("UPDATE datasets SET s3_raw_prefix = $2 WHERE id = $1")
        .bind(row.id.as_uuid())
        .bind(&raw_prefix)
        .execute(db.conn())
        .await?;

    // 3) Validate (inline LLM-judge stub).
    onrup_db::datasets::update_state(db.conn(), row.id, STATE_VALIDATING).await?;
    let report = validate_sharegpt_jsonl(&bytes);

    // Write _report.json regardless of verdict.
    let report_key = paths::dataset_validation_report(&tenant_id, &row.id);
    let report_key_checked = tenant
        .scoped_key(&report_key)
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("{e}")))?;
    let report_bytes = serde_json::to_vec_pretty(&report)
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("encode validation report: {e}")))?;
    s3.inner()
        .put_object()
        .bucket(tenant.bucket())
        .key(report_key_checked)
        .body(ByteStream::from(report_bytes))
        .send()
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("s3 put_object report: {e}")))?;
    onrup_db::datasets::set_validation_report_key(db.conn(), row.id, &report_key).await?;

    if report.verdict == Verdict::Fail {
        onrup_db::datasets::update_state(db.conn(), row.id, STATE_VALIDATION_FAILED).await?;
        return Ok((
            StatusCode::CREATED,
            Json(UploadResponse {
                id: row.id.to_string(),
                state: STATE_VALIDATION_FAILED.into(),
                validation: ValidationSummary {
                    verdict: "fail".into(),
                    row_count: report.stats.row_count,
                    report_key: Some(report_key),
                },
                formats: Vec::new(),
            }),
        ));
    }

    onrup_db::datasets::update_state(db.conn(), row.id, STATE_READY).await?;

    // 4) Run each requested format adapter inline.
    let mut format_responses = Vec::new();
    for tf in &target_formats {
        let validated_prefix = paths::dataset_validated_prefix(&tenant_id, &row.id, tf);
        let validated_key = format!("{validated_prefix}data.jsonl");
        let validated_key_checked = tenant
            .scoped_key(&validated_key)
            .map_err(|e| ApiError::Internal(anyhow::anyhow!("{e}")))?;
        let (out_bytes, _rows_in, _rows_out) = sharegpt_to_chatml(&bytes).map_err(|e| {
            ApiError::Internal(anyhow::anyhow!("format adapter sharegpt→chatml: {e}"))
        })?;
        s3.inner()
            .put_object()
            .bucket(tenant.bucket())
            .key(validated_key_checked)
            .body(ByteStream::from(out_bytes))
            .send()
            .await
            .map_err(|e| ApiError::Internal(anyhow::anyhow!("s3 put_object validated: {e}")))?;

        let fmt = onrup_db::datasets::insert_format(
            db.conn(),
            row.id,
            tf,
            "Formatted",
            &validated_prefix,
        )
        .await?;
        format_responses.push(DatasetFormatResponse {
            id: fmt.id.to_string(),
            target_format: fmt.target_format,
            state: fmt.state,
            s3_prefix: fmt.s3_prefix,
        });
    }

    // The dataset itself stays Ready; per-format rows are Formatted. (Dataset
    // FSM table allows Ready→Formatted as a per-(dataset,format) transition,
    // not a global one. The dataset row's state is the *highest* state across
    // formats — in v0.1 we just leave it at Ready and let the format rows
    // carry the per-format truth.)
    let _ = STATE_FORMATTED;

    Ok((
        StatusCode::CREATED,
        Json(UploadResponse {
            id: row.id.to_string(),
            state: STATE_READY.into(),
            validation: ValidationSummary {
                verdict: format!("{:?}", report.verdict).to_lowercase(),
                row_count: report.stats.row_count,
                report_key: Some(report_key),
            },
            formats: format_responses,
        }),
    ))
}

async fn read_text(field: axum::extract::multipart::Field<'_>) -> ApiResult<String> {
    field
        .text()
        .await
        .map_err(|e| ApiError::bad_request("datasets.field_io", e.to_string()))
}

async fn ensure_bucket(s3: &S3Client, bucket: &str) -> ApiResult<()> {
    // Production provisions the bucket out of band. Local development keeps
    // this guard, but must not issue CreateBucket for every upload: some
    // S3-compatible stores erase the useful AlreadyExists code when mapping
    // the response into the generic SDK error.
    if s3.inner().head_bucket().bucket(bucket).send().await.is_ok() {
        return Ok(());
    }

    let create_result = s3.inner().create_bucket().bucket(bucket).send().await;
    if create_result.is_ok() || s3.inner().head_bucket().bucket(bucket).send().await.is_ok() {
        Ok(())
    } else {
        Err(ApiError::Internal(anyhow::anyhow!(
            "object-storage bucket `{bucket}` is unavailable"
        )))
    }
}

// ---- GET /v1/datasets ----

pub async fn list(mut db: TenantDb) -> ApiResult<Json<Vec<DatasetSummary>>> {
    let tenant_id = db.auth.tenant_id;
    let rows = onrup_db::datasets::list_by_tenant(db.conn(), tenant_id).await?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let formats = onrup_db::datasets::list_formats(db.conn(), r.id).await?;
        out.push(DatasetSummary {
            id: r.id.to_string(),
            name: r.name,
            state: r.state,
            source_format: r.source_format,
            created_at: r.created_at.to_string(),
            formats: formats
                .into_iter()
                .map(|f| DatasetFormatResponse {
                    id: f.id.to_string(),
                    target_format: f.target_format,
                    state: f.state,
                    s3_prefix: f.s3_prefix,
                })
                .collect(),
        });
    }
    Ok(Json(out))
}

#[derive(Debug, Serialize)]
pub struct DatasetSummary {
    pub id: String,
    pub name: String,
    pub state: String,
    pub source_format: String,
    pub created_at: String,
    pub formats: Vec<DatasetFormatResponse>,
}

// ---- GET /v1/datasets/{id} ----

pub async fn detail(mut db: TenantDb, Path(id): Path<String>) -> ApiResult<Json<DatasetResponse>> {
    let tenant_id = db.auth.tenant_id;
    let id: DatasetId = id
        .parse()
        .map_err(|_| ApiError::bad_request("datasets.invalid_id", "invalid dataset id"))?;
    let row = onrup_db::datasets::find_by_id(db.conn(), tenant_id, id)
        .await?
        .ok_or_else(|| ApiError::not_found("datasets.not_found"))?;
    let formats = onrup_db::datasets::list_formats(db.conn(), row.id).await?;
    Ok(Json(DatasetResponse {
        id: row.id.to_string(),
        name: row.name,
        state: row.state,
        source_format: row.source_format,
        s3_raw_prefix: row.s3_raw_prefix,
        validation_report_key: row.validation_report_key,
        created_at: row.created_at.to_string(),
        formats: formats
            .into_iter()
            .map(|f| DatasetFormatResponse {
                id: f.id.to_string(),
                target_format: f.target_format,
                state: f.state,
                s3_prefix: f.s3_prefix,
            })
            .collect(),
    }))
}

// ---- GET /v1/datasets/{id}/report ----

pub async fn report(
    State(state): State<AppState>,
    mut db: TenantDb,
    Path(id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    let tenant_id = db.auth.tenant_id;
    let id: DatasetId = id
        .parse()
        .map_err(|_| ApiError::bad_request("datasets.invalid_id", "invalid dataset id"))?;
    let row = onrup_db::datasets::find_by_id(db.conn(), tenant_id, id)
        .await?
        .ok_or_else(|| ApiError::not_found("datasets.not_found"))?;
    let key = row
        .validation_report_key
        .ok_or_else(|| ApiError::not_found("datasets.no_report_yet"))?;

    let s3 = (*state.storage).clone();
    let tenant = TenantClient::new(s3.clone(), tenant_id);
    let key_checked = tenant
        .scoped_key(&key)
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("{e}")))?;
    let resp = s3
        .inner()
        .get_object()
        .bucket(tenant.bucket())
        .key(key_checked)
        .send()
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("s3 get_object report: {e}")))?;
    let bytes = resp
        .body
        .collect()
        .await
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("s3 read body: {e}")))?
        .into_bytes();
    let json: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::Internal(anyhow::anyhow!("decode report: {e}")))?;
    Ok(Json(json))
}
