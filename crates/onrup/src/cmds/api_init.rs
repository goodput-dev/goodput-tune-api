//! `onrup api init` — generate a JWT signing key + print env paste.

use clap::Args as ClapArgs;
use onrup_api::auth::jwt::JwtKeys;

#[derive(Debug, ClapArgs)]
pub struct Args {}

pub async fn run(_a: Args) -> anyhow::Result<()> {
    let keys = JwtKeys::generate();
    println!("Generated Ed25519 signing keypair (kid: {}).", keys.kid);
    println!();
    println!("Add this line to your .env (or paste into the env at deploy time):");
    println!();
    println!("JWT_SIGNING_KEY={}", keys.export_base64());
    println!();
    println!("Keep the value secret. Rotating in production replaces it; old session JWTs");
    println!("become invalid (which is the desired behaviour for a key rotation).");
    Ok(())
}
