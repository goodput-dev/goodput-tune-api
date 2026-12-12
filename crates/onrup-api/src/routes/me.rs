use axum::Json;
use serde::Serialize;

use crate::error::ApiResult;
use crate::middleware::db::TenantDb;

#[derive(Debug, Serialize)]
pub struct MeResponse {
    pub id: String,
    pub email: String,
    pub display_name: String,
    pub role: String,
    pub credit_balance_cents: i64,
}

pub async fn me(mut db: TenantDb) -> ApiResult<Json<MeResponse>> {
    let tenant_id = db.auth.tenant_id;

    let tenant = onrup_db::tenants::find_by_id(db.conn(), tenant_id)
        .await?
        .ok_or_else(|| crate::error::ApiError::not_found("tenant.not_found"))?;

    // credit_balance_cents lives on the tenants row but our query helper
    // doesn't surface it yet. Fetch it inline; promote to the helper if a
    // second consumer shows up.
    let row: (i64,) = sqlx::query_as("SELECT credit_balance_cents FROM tenants WHERE id = $1")
        .bind(tenant_id.as_uuid())
        .fetch_one(db.conn())
        .await?;

    Ok(Json(MeResponse {
        id: tenant.id.to_string(),
        email: tenant.email,
        display_name: tenant.display_name,
        role: tenant.role,
        credit_balance_cents: row.0,
    }))
}
