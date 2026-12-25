//! Whose tokens they are: the identity token, checked against OpenAI's keys.

use std::time::{Duration, Instant};

use serde_json::Value;

use super::{Plan, client};

impl Plan {
    async fn keys(&self, force_refresh: bool) -> Result<jsonwebtoken::jwk::JwkSet, String> {
        const JWKS_TTL: Duration = Duration::from_secs(3600);
        if !force_refresh
            && let Some((at, set)) = self.jwks.lock().await.as_ref()
            && at.elapsed() < JWKS_TTL
        {
            return Ok(set.clone());
        }
        let answer = client()
            .get(format!("{}/.well-known/jwks.json", self.issuer))
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .map_err(|_| "ChatGPT's identity keys are out of reach. Try again later.".to_string())?;
        if !answer.status().is_success() {
            return Err("ChatGPT's identity keys are out of reach. Try again later.".into());
        }
        let set: jsonwebtoken::jwk::JwkSet = answer.json().await.map_err(|_| "ChatGPT's identity keys can't be read.".to_string())?;
        if set.keys.is_empty() {
            return Err("ChatGPT gave no identity keys.".into());
        }
        *self.jwks.lock().await = Some((Instant::now(), set.clone()));
        Ok(set)
    }

    /// Checks the identity token against cached JWKS, retrying once with a fresh JWKS fetch if a
    /// key rotation caused a lookup miss.
    pub(super) async fn verify_identity(&self, token: &str, client_id: &str, nonce: Option<&str>) -> Result<(String, Option<String>), String> {
        let keys = self.keys(false).await?;
        match self.identity(token, client_id, &keys, nonce) {
            Ok(id) => Ok(id),
            Err(_) => {
                let fresh = self.keys(true).await?;
                self.identity(token, client_id, &fresh, nonce)
            }
        }
    }

    /// Checks the identity token: signed by OpenAI, for this client, with the sign-in's nonce.
    fn identity(&self, token: &str, client_id: &str, keys: &jsonwebtoken::jwk::JwkSet, nonce: Option<&str>) -> Result<(String, Option<String>), String> {
        let bad = || "ChatGPT's identity couldn't be checked. Nothing was saved; start the sign-in again.".to_string();
        let header = jsonwebtoken::decode_header(token).map_err(|_| bad())?;
        if !matches!(header.alg, jsonwebtoken::Algorithm::RS256 | jsonwebtoken::Algorithm::ES256) {
            return Err(bad());
        }
        let jwk = match &header.kid {
            Some(kid) => keys.find(kid),
            None => keys.keys.first(),
        }
        .ok_or_else(bad)?;
        let key = jsonwebtoken::DecodingKey::from_jwk(jwk).map_err(|_| bad())?;
        let mut validation = jsonwebtoken::Validation::new(header.alg);
        validation.set_issuer(&[&self.issuer]);
        validation.set_audience(&[client_id]);
        validation.leeway = 30;
        validation.set_required_spec_claims(&["sub", "exp", "iat", "iss", "aud"]);
        let data = jsonwebtoken::decode::<Value>(token, &key, &validation).map_err(|_| bad())?;
        let claims = data.claims;
        if nonce.is_some_and(|n| claims["nonce"].as_str() != Some(n)) {
            return Err(bad());
        }
        if claims["iat"].as_i64().is_some_and(|iat| iat > chrono::Utc::now().timestamp() + 30) {
            return Err(bad());
        }
        let subject = claims["sub"].as_str().filter(|s| !s.is_empty() && s.len() <= 512).ok_or_else(bad)?.to_string();
        let email = claims["email"].as_str().filter(|e| e.len() <= 320).map(str::to_string);
        Ok((subject, email))
    }
}
