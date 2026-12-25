//! "Continue with ChatGPT", against a stand-in for OpenAI on this computer.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::{Json, Router, http::{HeaderMap, StatusCode}, routing::{get, post}};
use base64::Engine as _;
use engine_codex::Plan;
use ring::signature::KeyPair as _;
use serde_json::json;

/// OpenAI: signs an identity token with a key made for this test, for the nonce it is given.
async fn openai(nonce: Arc<Mutex<String>>, revoked: Arc<Mutex<bool>>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let rng = ring::rand::SystemRandom::new();
    let alg = &ring::signature::ECDSA_P256_SHA256_FIXED_SIGNING;
    let der = ring::signature::EcdsaKeyPair::generate_pkcs8(alg, &rng).unwrap();
    let pair = ring::signature::EcdsaKeyPair::from_pkcs8(alg, der.as_ref(), &rng).unwrap();
    let point = pair.public_key().as_ref()[1..].to_vec();
    let b64 = |b: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b);
    let keys = json!({ "keys": [{ "kty": "EC", "crv": "P-256", "kid": "k1", "alg": "ES256", "use": "sig", "x": b64(&point[..32]), "y": b64(&point[32..]) }] });
    let signer = jsonwebtoken::EncodingKey::from_ec_der(der.as_ref());
    let (b1, b2) = (base.clone(), base.clone());
    let trade = move |body: String| {
        let form: HashMap<String, String> = reqwest::Url::parse(&format!("http://x/?{body}")).unwrap().query_pairs().into_owned().collect();
        let answer = if form["code"] != "the-code" || form["client_id"] != "client-123" || form["code_verifier"].len() < 40 {
            (StatusCode::BAD_REQUEST, Json(json!({ "error": "invalid_grant" })))
        } else {
            let now = chrono::Utc::now().timestamp();
            let claims = json!({ "iss": b1, "aud": "client-123", "sub": "user-1", "email": "person@example.com", "nonce": *nonce.lock().unwrap(), "iat": now, "exp": now + 600 });
            let mut header = jsonwebtoken::Header::new(jsonwebtoken::Algorithm::ES256);
            header.kid = Some("k1".into());
            let id = jsonwebtoken::encode(&header, &claims, &signer).unwrap();
            (StatusCode::OK, Json(json!({ "access_token": "at-1", "token_type": "Bearer", "expires_in": 3600, "id_token": id, "scope": "openid chatgpt.tokens.use.direct", "refresh_token": "rt-1" })))
        };
        async move { answer }
    };
    let models = |headers: HeaderMap| async move {
        assert_eq!(headers["authorization"], "Bearer at-1");
        Json(json!({ "models": [{ "slug": "gpt-6", "display_name": "GPT-6", "visibility": "list" }, { "slug": "x", "display_name": "Hidden", "visibility": "hide" }] }))
    };
    let router = Router::new()
        .route("/.well-known/jwks.json", get(move || async move { Json(keys) }))
        .route("/.well-known/openid-configuration", get(move || async move { Json(json!({ "issuer": b2, "revocation_endpoint": format!("{b2}/revoke") })) }))
        .route("/revoke", post(move || async move { *revoked.lock().unwrap() = true; }))
        .route("/api/accounts/oauth/token", post(trade))
        .route("/v1/models", get(models));
    tokio::spawn(async move { axum::serve(listener, router).await });
    base
}

async fn visit(page: &str, code: &str, state: &str) -> u16 {
    let mut url = reqwest::Url::parse(page).unwrap();
    url.query_pairs_mut().append_pair("code", code).append_pair("state", state).append_pair("client_id", "client-123");
    reqwest::Client::builder().no_proxy().build().unwrap().get(url).send().await.unwrap().status().as_u16()
}

#[tokio::test]
async fn the_plan_signs_in_lists_models_and_signs_out() {
    let (nonce, revoked, dir) = (Arc::new(Mutex::new(String::new())), Arc::new(Mutex::new(false)), tempfile::tempdir().unwrap());
    let base = openai(nonce.clone(), revoked.clone()).await;
    let plan = Arc::new(Plan::at(dir.path().join("chatgpt/account"), &base));
    assert!(!plan.signed_in());
    let (tx, mut ended) = tokio::sync::mpsc::unbounded_channel();
    let page = plan.start(move || { let _ = tx.send(()); }).await.unwrap();
    let ask: HashMap<String, String> = reqwest::Url::parse(&page).unwrap().query_pairs().into_owned().collect();
    assert_eq!((ask["client_id"].as_str(), ask["code_challenge_method"].as_str()), ("dynamic_agent_client", "S256"));
    *nonce.lock().unwrap() = ask["nonce"].clone();
    // A visit with another state is turned away; the browser's own finishes it.
    assert_eq!(visit(&ask["redirect_uri"], "the-code", "wrong").await, 400);
    assert_eq!(visit(&ask["redirect_uri"], "the-code", &ask["state"]).await, 200);
    tokio::time::timeout(Duration::from_secs(20), ended.recv()).await.unwrap();
    let shown = plan.snapshot();
    assert_eq!((shown["signedIn"].as_bool(), shown["email"].as_str()), (Some(true), Some("person@example.com")), "{shown}");
    assert!(!shown.to_string().contains("at-1") && !shown.to_string().contains("rt-1"), "no token reaches a page");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(dir.path().join("chatgpt/account/credentials.json")).unwrap().permissions().mode() & 0o777, 0o600);
    }
    assert_eq!(plan.models().await.unwrap().into_iter().map(|m| m.id).collect::<Vec<_>>(), ["gpt-6"]);
    assert!(plan.sign_out().await.unwrap() && *revoked.lock().unwrap() && !plan.signed_in());
}

#[tokio::test]
async fn an_identity_for_another_sign_in_saves_nothing() {
    let (nonce, dir) = (Arc::new(Mutex::new("someone else's".to_string())), tempfile::tempdir().unwrap());
    let base = openai(nonce, Arc::default()).await;
    let plan = Arc::new(Plan::at(dir.path().join("chatgpt/account"), &base));
    let (tx, mut ended) = tokio::sync::mpsc::unbounded_channel();
    let page = plan.start(move || { let _ = tx.send(()); }).await.unwrap();
    let ask: HashMap<String, String> = reqwest::Url::parse(&page).unwrap().query_pairs().into_owned().collect();
    assert_eq!(visit(&ask["redirect_uri"], "the-code", &ask["state"]).await, 200);
    tokio::time::timeout(Duration::from_secs(20), ended.recv()).await.unwrap();
    assert!(plan.snapshot()["signIn"]["phase"] == "failed" && !dir.path().join("chatgpt/account/credentials.json").exists());
}
