//! Minimal Stripe client: webhook signature verification plus the handful of
//! REST calls the control plane actually makes.
//!
//! A full SDK is not warranted here — the surface is meter events, a customer
//! lookup, and reading back invoices — and a hand-rolled client keeps the
//! signature verification, which is the security-critical part, visible.

use hmac::{Hmac, Mac};
use serde::Deserialize;
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

/// Stripe retries webhooks for up to three days. A signature is only accepted
/// inside this window so a captured request cannot be replayed indefinitely.
const SIGNATURE_TOLERANCE_SECS: i64 = 300;

#[derive(Debug, thiserror::Error)]
pub enum StripeError {
    #[error("stripe is not configured")]
    NotConfigured,
    #[error("malformed Stripe-Signature header")]
    MalformedSignature,
    #[error("signature timestamp is outside the tolerance window")]
    StaleSignature,
    #[error("signature did not match")]
    BadSignature,
    #[error("stripe api: {0}")]
    Api(String),
    #[error("stripe transport: {0}")]
    Transport(#[from] reqwest::Error),
}

#[derive(Clone)]
pub struct StripeConfig {
    pub secret_key: String,
    pub webhook_secret: String,
    pub meter_event_name: String,
    pub api_base: String,
}

impl std::fmt::Debug for StripeConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never render the secret key or webhook secret.
        f.debug_struct("StripeConfig")
            .field("meter_event_name", &self.meter_event_name)
            .field("api_base", &self.api_base)
            .finish_non_exhaustive()
    }
}

impl StripeConfig {
    /// Read Stripe settings from the environment.
    ///
    /// Returns `Ok(None)` when Stripe is not configured at all, which is a
    /// valid local-dev posture. A *partial* configuration is an error: booting
    /// with a secret key but no webhook secret would accept unauthenticated
    /// webhook payloads.
    ///
    /// # Errors
    /// Returns an error when only some of the required variables are present.
    pub fn from_env() -> anyhow::Result<Option<Self>> {
        let secret_key = non_empty("STRIPE_SECRET_KEY");
        let webhook_secret = non_empty("STRIPE_WEBHOOK_SECRET");

        match (secret_key, webhook_secret) {
            (None, None) => Ok(None),
            (Some(secret_key), Some(webhook_secret)) => Ok(Some(Self {
                secret_key,
                webhook_secret,
                meter_event_name: non_empty("STRIPE_METER_EVENT_NAME")
                    .unwrap_or_else(|| "onrup_compute".to_string()),
                api_base: non_empty("STRIPE_API_BASE")
                    .unwrap_or_else(|| "https://api.stripe.com".to_string()),
            })),
            (Some(_), None) => anyhow::bail!(
                "STRIPE_SECRET_KEY is set but STRIPE_WEBHOOK_SECRET is not; \
                 the webhook endpoint would accept unsigned payloads"
            ),
            (None, Some(_)) => anyhow::bail!(
                "STRIPE_WEBHOOK_SECRET is set but STRIPE_SECRET_KEY is not; \
                 meter events could never be delivered"
            ),
        }
    }
}

fn non_empty(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.trim().is_empty())
}

/// Verify a `Stripe-Signature` header against the **raw** request body.
///
/// The body must be the exact bytes received. Deserializing and re-serializing
/// changes key order and whitespace, and the signature will not match — which
/// is why the webhook handler takes `Bytes` rather than `Json<T>`.
///
/// # Errors
/// Returns [`StripeError`] when the header is malformed, outside the tolerance
/// window, or does not match any provided signature.
pub fn verify_signature(
    secret: &str,
    header: &str,
    raw_body: &[u8],
    now_unix: i64,
) -> Result<(), StripeError> {
    let mut timestamp: Option<i64> = None;
    let mut signatures: Vec<&str> = Vec::new();

    for element in header.split(',') {
        let mut kv = element.trim().splitn(2, '=');
        match (kv.next(), kv.next()) {
            (Some("t"), Some(v)) => timestamp = v.parse().ok(),
            // Stripe may send several v1 signatures during secret rotation.
            (Some("v1"), Some(v)) => signatures.push(v),
            _ => {}
        }
    }

    let timestamp = timestamp.ok_or(StripeError::MalformedSignature)?;
    if signatures.is_empty() {
        return Err(StripeError::MalformedSignature);
    }
    if (now_unix - timestamp).abs() > SIGNATURE_TOLERANCE_SECS {
        return Err(StripeError::StaleSignature);
    }

    let mut mac =
        HmacSha256::new_from_slice(secret.as_bytes()).map_err(|_| StripeError::NotConfigured)?;
    mac.update(timestamp.to_string().as_bytes());
    mac.update(b".");
    mac.update(raw_body);
    let expected = mac.finalize().into_bytes();

    for candidate in signatures {
        let Ok(decoded) = hex_decode(candidate) else {
            continue;
        };
        // `ct_eq` rather than `==`: a byte-at-a-time comparison leaks the
        // matching prefix length and makes the signature forgeable.
        if decoded.len() == expected.len() && constant_time_eq(&decoded, &expected) {
            return Ok(());
        }
    }
    Err(StripeError::BadSignature)
}

fn hex_decode(s: &str) -> Result<Vec<u8>, ()> {
    if !s.len().is_multiple_of(2) {
        return Err(());
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|_| ()))
        .collect()
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Minimal shape of the Stripe event envelope we act on.
#[derive(Debug, Deserialize)]
pub struct StripeEvent {
    pub id: String,
    #[serde(rename = "type")]
    pub event_type: String,
    pub data: StripeEventData,
}

#[derive(Debug, Deserialize)]
pub struct StripeEventData {
    pub object: serde_json::Value,
}

#[derive(Clone)]
pub struct StripeClient {
    http: reqwest::Client,
    config: StripeConfig,
}

impl std::fmt::Debug for StripeClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StripeClient")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl StripeClient {
    pub fn new(config: StripeConfig) -> Self {
        Self {
            http: reqwest::Client::new(),
            config,
        }
    }

    pub fn config(&self) -> &StripeConfig {
        &self.config
    }

    /// Send one meter event.
    ///
    /// `identifier` is the globally unique usage event id from object storage.
    /// Stripe deduplicates on it, so redelivering after an ambiguous timeout
    /// converges instead of double-billing. It is also sent as the
    /// idempotency key so a retry that never reached the meter is safe too.
    ///
    /// # Errors
    /// Returns [`StripeError::Api`] on a non-success response.
    pub async fn send_meter_event(
        &self,
        event_name: &str,
        stripe_customer_id: &str,
        quantity: i64,
        identifier: &str,
        occurred_at_unix: i64,
    ) -> Result<(), StripeError> {
        let url = format!("{}/v1/billing/meter_events", self.config.api_base);
        let response = self
            .http
            .post(&url)
            .bearer_auth(&self.config.secret_key)
            .header("Idempotency-Key", identifier)
            .form(&[
                ("event_name", event_name),
                ("identifier", identifier),
                ("timestamp", &occurred_at_unix.to_string()),
                ("payload[stripe_customer_id]", stripe_customer_id),
                ("payload[value]", &quantity.to_string()),
            ])
            .send()
            .await?;

        if response.status().is_success() {
            return Ok(());
        }
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        Err(StripeError::Api(format!("{status}: {body}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "whsec_test_secret";

    fn sign(body: &[u8], timestamp: i64, secret: &str) -> String {
        let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(timestamp.to_string().as_bytes());
        mac.update(b".");
        mac.update(body);
        let sig = mac.finalize().into_bytes();
        let hex: String = sig.iter().fold(String::new(), |mut acc, b| {
            use std::fmt::Write;
            let _ = write!(acc, "{b:02x}");
            acc
        });
        format!("t={timestamp},v1={hex}")
    }

    #[test]
    fn accepts_a_valid_signature() {
        let body = br#"{"id":"evt_1","type":"invoice.paid"}"#;
        let header = sign(body, 1_700_000_000, SECRET);
        assert!(verify_signature(SECRET, &header, body, 1_700_000_000).is_ok());
    }

    #[test]
    fn rejects_a_tampered_body() {
        let body = br#"{"id":"evt_1","type":"invoice.paid"}"#;
        let header = sign(body, 1_700_000_000, SECRET);
        let tampered = br#"{"id":"evt_1","type":"invoice.void"}"#;
        assert!(matches!(
            verify_signature(SECRET, &header, tampered, 1_700_000_000),
            Err(StripeError::BadSignature)
        ));
    }

    #[test]
    fn rejects_the_wrong_secret() {
        let body = b"{}";
        let header = sign(body, 1_700_000_000, "whsec_other");
        assert!(matches!(
            verify_signature(SECRET, &header, body, 1_700_000_000),
            Err(StripeError::BadSignature)
        ));
    }

    #[test]
    fn rejects_a_replayed_signature() {
        let body = b"{}";
        let header = sign(body, 1_700_000_000, SECRET);
        // Same bytes, same signature, replayed an hour later.
        assert!(matches!(
            verify_signature(SECRET, &header, body, 1_700_003_600),
            Err(StripeError::StaleSignature)
        ));
    }

    #[test]
    fn rejects_malformed_headers() {
        let body = b"{}";
        for header in ["", "v1=abc", "t=notanumber,v1=abc", "t=1700000000"] {
            assert!(verify_signature(SECRET, header, body, 1_700_000_000).is_err());
        }
    }

    #[test]
    fn accepts_any_of_several_rotated_signatures() {
        let body = b"{}";
        let good = sign(body, 1_700_000_000, SECRET);
        let good_hex = good.split("v1=").nth(1).unwrap();
        let header = format!("t=1700000000,v1=deadbeef,v1={good_hex}");
        assert!(verify_signature(SECRET, &header, body, 1_700_000_000).is_ok());
    }
}
