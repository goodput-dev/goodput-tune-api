//! `onrup billing-plans` — manage the plan catalogue.
//!
//! Plans are configuration, not tenant input: the API resolves a tenant's spend
//! limit and compute entitlement from this table, and never trusts a price id
//! supplied by the console. Until at least one plan with `allows_compute` exists
//! and a tenant is subscribed to it, every entitlement resolves to `free` —
//! zero spend limit, no compute — so nothing can be trained. That is the
//! intended fail-closed default, but it also means seeding this table is a
//! required deployment step, not an optional one.
//!
//! Stripe price ids are optional here. A plan without one is usable for
//! internal or trial accounts; it simply has no meter to bill against.

use clap::{Args as ClapArgs, Subcommand};
use onrup_db::pool::connect;

#[derive(Debug, Subcommand)]
pub enum PlansCmd {
    /// Create or update a plan.
    Upsert(UpsertArgs),
    /// List configured plans.
    List,
    /// Attach a tenant to a plan without going through Stripe.
    ///
    /// For internal accounts and local testing. Real subscriptions arrive via
    /// the Stripe webhook; this writes the same projection directly.
    Grant(GrantArgs),
}

#[derive(Debug, ClapArgs)]
pub struct UpsertArgs {
    /// Internal plan id, e.g. `pro`.
    #[arg(long)]
    pub id: String,
    #[arg(long)]
    pub name: String,
    /// Stripe price id. Omit for a plan with no Stripe meter.
    #[arg(long)]
    pub price_id: Option<String>,
    /// Ceiling on uninvoiced spend, in cents.
    #[arg(long)]
    pub spend_limit_cents: i64,
    /// Whether this plan may lease GPU compute.
    #[arg(long)]
    pub allows_compute: bool,
}

#[derive(Debug, ClapArgs)]
pub struct GrantArgs {
    /// Tenant email.
    #[arg(long)]
    pub email: String,
    #[arg(long)]
    pub plan: String,
    /// Stripe customer id to record. A synthetic one is generated when absent,
    /// so usage still lands in the outbox for later reconciliation.
    #[arg(long)]
    pub stripe_customer_id: Option<String>,
}

pub async fn run(cmd: PlansCmd) -> anyhow::Result<()> {
    let pool = connect(&std::env::var("DATABASE_URL")?).await?;

    match cmd {
        PlansCmd::Upsert(a) => {
            if a.spend_limit_cents < 0 {
                anyhow::bail!("--spend-limit-cents must not be negative");
            }
            if a.allows_compute && a.spend_limit_cents == 0 {
                anyhow::bail!(
                    "a plan that allows compute with a zero spend limit can never authorize \
                     a run; set --spend-limit-cents"
                );
            }
            sqlx::query(
                "INSERT INTO billing_plans
                     (id, display_name, stripe_price_id, default_spend_limit_cents, allows_compute)
                 VALUES ($1, $2, $3, $4, $5)
                 ON CONFLICT (id) DO UPDATE SET
                     display_name = EXCLUDED.display_name,
                     stripe_price_id = EXCLUDED.stripe_price_id,
                     default_spend_limit_cents = EXCLUDED.default_spend_limit_cents,
                     allows_compute = EXCLUDED.allows_compute",
            )
            .bind(&a.id)
            .bind(&a.name)
            .bind(a.price_id.as_deref())
            .bind(a.spend_limit_cents)
            .bind(a.allows_compute)
            .execute(&pool)
            .await?;
            println!("✓ plan `{}` saved", a.id);
        }

        PlansCmd::List => {
            let rows: Vec<(String, String, Option<String>, i64, bool, bool)> = sqlx::query_as(
                "SELECT id, display_name, stripe_price_id, default_spend_limit_cents,
                        allows_compute, active
                 FROM billing_plans ORDER BY default_spend_limit_cents",
            )
            .fetch_all(&pool)
            .await?;
            println!(
                "{:<12} {:<16} {:<24} {:>12}  {:<8} ACTIVE",
                "ID", "NAME", "STRIPE PRICE", "LIMIT(¢)", "COMPUTE"
            );
            for (id, name, price, limit, compute, active) in rows {
                println!(
                    "{id:<12} {name:<16} {:<24} {limit:>12}  {:<8} {active}",
                    price.unwrap_or_else(|| "-".into()),
                    compute
                );
            }
        }

        PlansCmd::Grant(a) => {
            let email = a.email.trim().to_lowercase();
            let tenant: Option<(uuid::Uuid,)> =
                sqlx::query_as("SELECT id FROM tenants WHERE email = $1")
                    .bind(&email)
                    .fetch_optional(&pool)
                    .await?;
            let tenant_id = tenant
                .ok_or_else(|| anyhow::anyhow!("no tenant with email `{email}`"))?
                .0;

            let plan_exists: Option<(bool,)> =
                sqlx::query_as("SELECT allows_compute FROM billing_plans WHERE id = $1")
                    .bind(&a.plan)
                    .fetch_optional(&pool)
                    .await?;
            let allows_compute = plan_exists
                .ok_or_else(|| anyhow::anyhow!("no plan `{}`; run `billing-plans list`", a.plan))?
                .0;

            let customer_id = a
                .stripe_customer_id
                .unwrap_or_else(|| format!("cus_local_{}", &tenant_id.simple().to_string()[..12]));

            sqlx::query(
                "INSERT INTO stripe_customers (tenant_id, stripe_customer_id)
                 VALUES ($1, $2)
                 ON CONFLICT (tenant_id) DO UPDATE SET stripe_customer_id = EXCLUDED.stripe_customer_id",
            )
            .bind(tenant_id)
            .bind(&customer_id)
            .execute(&pool)
            .await?;

            // Same projection the webhook writes, so entitlement resolution
            // takes exactly one code path regardless of how it got here.
            sqlx::query(
                "INSERT INTO stripe_subscriptions
                     (stripe_subscription_id, tenant_id, plan_id, status)
                 VALUES ($1, $2, $3, 'active')
                 ON CONFLICT (stripe_subscription_id) DO UPDATE SET
                     plan_id = EXCLUDED.plan_id, status = 'active', updated_at = now()",
            )
            .bind(format!("sub_local_{tenant_id}"))
            .bind(tenant_id)
            .bind(&a.plan)
            .execute(&pool)
            .await?;

            println!("✓ {email} → plan `{}` (compute: {allows_compute})", a.plan);
            if !allows_compute {
                println!("  note: this plan cannot lease compute; runs will still be refused");
            }
        }
    }
    Ok(())
}
