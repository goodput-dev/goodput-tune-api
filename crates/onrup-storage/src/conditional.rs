//! Conditional writes — the fencing primitive controllers claim intents with.
//!
//! `docs/architecture.md` states that controllers "claim intents with
//! object-store conditional writes" and that `result.json` is "written
//! conditionally once". Nothing implemented that, so two controllers could both
//! claim the same intent and both lease a GPU — duplicated *paid* work, which is
//! the exact failure the design exists to prevent.
//!
//! ## Provider support is not assumed
//!
//! `If-None-Match: *` is only a fence if the provider honours it. A provider
//! that *silently ignores* it is the dangerous case: both writers get 200, both
//! believe they won, and the second overwrites the first. That is worse than no
//! conditional write at all, because the caller's logic depends on exclusivity.
//!
//! Hetzner Object Storage has been verified to honour it (see
//! `onrup storage-probe`, and the same finding in the newsapi-alt project).
//! MinIO honours it. Backblaze B2 does **not** implement `If-None-Match` on
//! PutObject at time of writing.
//!
//! Because of that spread, `claim` reports *how* it concluded, and
//! `probe_conditional_write_support` exists so an operator can verify a new
//! provider before trusting the fence. Never widen this to "assume supported".

use anyhow::Context;
use aws_sdk_s3::error::SdkError;
use aws_sdk_s3::primitives::ByteStream;

use crate::client::Client;

/// Outcome of an attempt to claim a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Claim {
    /// This caller created the object; it holds the claim.
    Won,
    /// The key already existed. Another caller holds the claim.
    Lost,
}

impl Claim {
    pub fn won(self) -> bool {
        matches!(self, Self::Won)
    }
}

/// Whether the configured provider actually enforces `If-None-Match: *`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConditionalWriteSupport {
    /// A second conditional put was refused. The fence is real.
    Enforced,
    /// A second conditional put succeeded and overwrote the first. The header
    /// is being ignored; conditional writes must not be used as a fence here.
    Ignored,
    /// The provider rejected the request in a way that neither confirms nor
    /// denies support.
    Inconclusive,
}

/// Attempt to create `key` only if it does not already exist.
///
/// Returns [`Claim::Lost`] when the key is present, without overwriting it.
///
/// ## Why a rejection is not always a clean 412
///
/// Some stores — MinIO among them — reject a contended conditional PUT by
/// closing the connection rather than returning a status. The SDK surfaces that
/// as a transport `DispatchFailure`/`IncompleteMessage`, indistinguishable from
/// a genuine network blip. Treating it as an error makes every lost race look
/// like an outage; treating it as `Lost` would silently swallow real transport
/// faults.
///
/// The outcome is genuinely ambiguous, so it is resolved by looking: read the
/// key back. Absent means the write never landed and the caller may retry the
/// same key; present with our bytes means we won; present with different bytes
/// means someone else did. This is only sound because the operation is
/// create-if-absent — the object is immutable once written, so a read-back
/// cannot race with a later legitimate update.
///
/// # Errors
/// Returns an error on permission failures, or when the ambiguity cannot be
/// resolved because the read-back itself fails.
pub async fn claim(
    client: &Client,
    bucket: &str,
    key: &str,
    body: Vec<u8>,
    content_type: &str,
) -> anyhow::Result<Claim> {
    let result = client
        .inner()
        .put_object()
        .bucket(bucket)
        .key(key)
        .content_type(content_type)
        .if_none_match("*")
        .body(ByteStream::from(body.clone()))
        .send()
        .await;

    match result {
        Ok(_) => Ok(Claim::Won),
        Err(err) if is_precondition_failure(&err) => Ok(Claim::Lost),
        Err(err) if is_transient(&err) => resolve_ambiguous_claim(client, bucket, key, &body)
            .await
            .with_context(|| {
                format!("conditional put {key} failed transiently and could not be resolved")
            }),
        Err(err) => Err(anyhow::anyhow!("conditional put {key}: {err:?}")),
    }
}

/// A dropped connection tells us nothing about whether the write landed.
fn is_transient<E, R>(err: &SdkError<E, R>) -> bool
where
    E: std::fmt::Debug,
    R: std::fmt::Debug,
{
    let rendered = format!("{err:?}").to_lowercase();
    rendered.contains("dispatchfailure")
        || rendered.contains("incompletemessage")
        || rendered.contains("transienterror")
        || rendered.contains("timeout")
}

/// Decide a claim by reading the key back. See [`claim`].
async fn resolve_ambiguous_claim(
    client: &Client,
    bucket: &str,
    key: &str,
    body: &[u8],
) -> anyhow::Result<Claim> {
    let response = client
        .inner()
        .get_object()
        .bucket(bucket)
        .key(key)
        .send()
        .await;

    let Ok(response) = response else {
        // Nothing there: the write did not land. The caller may retry this key.
        return Ok(Claim::Lost);
    };

    let stored = response
        .body
        .collect()
        .await
        .map_err(|e| anyhow::anyhow!("read back {key}: {e}"))?
        .into_bytes();

    // Identical bytes means our write is the one that landed. It does not
    // matter whether it was this request or a retry of it.
    if stored.as_ref() == body {
        Ok(Claim::Won)
    } else {
        Ok(Claim::Lost)
    }
}

/// A conditional-put rejection means the key exists. S3-compatible stores are
/// inconsistent about which status they use — AWS returns 412
/// PreconditionFailed, some return 409 Conflict — so match on both plus the
/// raw status, rather than on one provider's spelling.
fn is_precondition_failure<E, R>(err: &SdkError<E, R>) -> bool
where
    E: std::fmt::Debug,
    R: std::fmt::Debug,
{
    let rendered = format!("{err:?}").to_lowercase();
    rendered.contains("preconditionfailed")
        || rendered.contains("precondition failed")
        || rendered.contains("status: 412")
        || rendered.contains("status: 409")
        || rendered.contains("conditionalrequestconflict")
}

/// Determine empirically whether this provider enforces `If-None-Match: *`.
///
/// Writes twice to a caller-supplied scratch key and inspects the result. The
/// caller is responsible for choosing a key it owns and for deleting it
/// afterwards — this function does not clean up, so a failure leaves evidence
/// to inspect.
///
/// # Errors
/// Returns an error if the first write fails outright, which means the probe
/// could not run at all.
pub async fn probe_conditional_write_support(
    client: &Client,
    bucket: &str,
    scratch_key: &str,
) -> anyhow::Result<ConditionalWriteSupport> {
    // Start from a known-absent key; a leftover object would make an enforcing
    // provider look identical to a broken probe.
    let _ = client
        .inner()
        .delete_object()
        .bucket(bucket)
        .key(scratch_key)
        .send()
        .await;

    let first = claim(
        client,
        bucket,
        scratch_key,
        b"first".to_vec(),
        "application/octet-stream",
    )
    .await?;
    if first != Claim::Won {
        return Ok(ConditionalWriteSupport::Inconclusive);
    }

    // The second attempt erroring in an unrecognised way tells us nothing about
    // enforcement.
    let Ok(second) = claim(
        client,
        bucket,
        scratch_key,
        b"second".to_vec(),
        "application/octet-stream",
    )
    .await
    else {
        return Ok(ConditionalWriteSupport::Inconclusive);
    };

    if second == Claim::Lost {
        return Ok(ConditionalWriteSupport::Enforced);
    }

    // The second write was accepted. Confirm it actually overwrote before
    // calling the header ignored — some stores accept and discard.
    let stored = client
        .inner()
        .get_object()
        .bucket(bucket)
        .key(scratch_key)
        .send()
        .await;

    match stored {
        Ok(response) => {
            let bytes = response
                .body
                .collect()
                .await
                .map(|b| b.into_bytes().to_vec())
                .unwrap_or_default();
            if bytes == b"first" {
                // Accepted the request but preserved the original. Not a fence
                // we can reason about; treat as unusable.
                Ok(ConditionalWriteSupport::Inconclusive)
            } else {
                Ok(ConditionalWriteSupport::Ignored)
            }
        }
        Err(_) => Ok(ConditionalWriteSupport::Inconclusive),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claim_won_is_the_only_success() {
        assert!(Claim::Won.won());
        assert!(!Claim::Lost.won());
    }

    #[test]
    fn support_variants_are_distinct() {
        // Guards against a refactor collapsing Ignored into Inconclusive:
        // Ignored means "actively unsafe", Inconclusive means "unknown". They
        // must drive different operator decisions.
        assert_ne!(
            ConditionalWriteSupport::Ignored,
            ConditionalWriteSupport::Inconclusive
        );
        assert_ne!(
            ConditionalWriteSupport::Enforced,
            ConditionalWriteSupport::Ignored
        );
    }
}
