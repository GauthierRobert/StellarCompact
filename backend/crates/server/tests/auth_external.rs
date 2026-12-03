//! Externally issued tokens (security review, finding 6): the server verifies JWTs signed
//! by an identity provider — keys from a JWKS URL — and mints none itself. The algorithm is
//! chosen by configuration, never by the token.

mod common;

use std::time::{SystemTime, UNIX_EPOCH};

use axum::{Json, Router, routing::get};
use common::{StompClient, TestServer};
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use serde_json::{Value, json};
use stellar_server::{
    auth::{JwtService, jwks},
    config::JwtAlgorithm,
    stomp::frame::Command,
};

const ED_PRIVATE: &str = include_str!("fixtures/jwt/ed.pem");
const ED_UNTRUSTED: &str = include_str!("fixtures/jwt/ed2.pem");
const RSA_PRIVATE: &str = include_str!("fixtures/jwt/rsa.pem");
/// The public half of `fixtures/jwt/ed.pem`, as a JWK `x`.
const ED_JWK_X: &str = "CDQUZ5gPGy55XsACXJwtImTaKxOQP7UkplqlOR_HU_w";
const ISSUER: &str = "https://issuer.example";
const AUDIENCE: &str = "stellar-compact";

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs()
}

fn claims(sub: &str) -> Value {
    json!({ "sub": sub, "iss": ISSUER, "aud": AUDIENCE, "exp": now() + 600, "iat": now() })
}

fn sign(algorithm: Algorithm, kid: &str, key: &EncodingKey, claims: &Value) -> String {
    let mut header = Header::new(algorithm);
    header.kid = Some(kid.to_owned());
    jsonwebtoken::encode(&header, claims, key).expect("sign")
}

fn ed(pem: &str) -> EncodingKey {
    EncodingKey::from_ed_pem(pem.as_bytes()).expect("test key")
}

/// An identity provider's JWKS endpoint on an ephemeral port.
async fn jwks_endpoint() -> String {
    let document = json!({ "keys": [
        { "kty": "OKP", "kid": "ed-1", "use": "sig", "alg": "EdDSA", "crv": "Ed25519", "x": ED_JWK_X }
    ]});
    let router = Router::new().route(
        "/.well-known/jwks.json",
        get(move || {
            let document = document.clone();
            async move { Json(document) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move { axum::serve(listener, router).await });
    format!("http://{addr}/.well-known/jwks.json")
}

async fn external_server() -> TestServer {
    let url = jwks_endpoint().await;
    let server = TestServer::start_with(|settings| {
        settings.auth.dev_login = false;
        settings.auth.algorithm = JwtAlgorithm::EdDsa;
        settings.auth.issuer = ISSUER.to_owned();
        settings.auth.audience = Some(AUDIENCE.to_owned());
        settings.auth.jwks_url = Some(url.clone());
    })
    .await;
    let jwt: &JwtService = &server.state.jwt;
    assert_eq!(jwt.key_count(), 0, "no key until the JWKS is fetched");
    let loaded = jwks::refresh_once(&reqwest::Client::new(), jwt, &url)
        .await
        .expect("JWKS fetched");
    assert_eq!(loaded, 1);
    server
}

async fn me(server: &TestServer, token: &str) -> (u16, Value) {
    let response = reqwest::Client::new()
        .get(format!("http://{}/api/auth/me", server.addr))
        .bearer_auth(token)
        .send()
        .await
        .expect("request");
    let status = response.status().as_u16();
    let text = response.text().await.unwrap_or_default();
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

#[tokio::test]
async fn tokens_from_the_configured_issuer_are_accepted_over_rest_and_stomp() {
    let server = external_server().await;
    let token = sign(
        Algorithm::EdDSA,
        "ed-1",
        &ed(ED_PRIVATE),
        &claims("alice@example"),
    );

    let (status, body) = me(&server, &token).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["username"], "alice@example");

    let mut client = StompClient::open_as(&server.ws_url(""), &token)
        .await
        .expect("websocket");
    let connected = client.stomp_connect("0,0").await;
    assert_eq!(connected.command, Command::Connected);
    assert_eq!(connected.get("user-name"), Some("alice@example"));

    // The server mints nothing in this mode: there is no login endpoint and no dev stand-in.
    let login = reqwest::Client::new()
        .post(format!("http://{}/api/auth/login", server.addr))
        .header("content-type", "application/json")
        .body(json!({ "username": "alice" }).to_string())
        .send()
        .await
        .expect("request");
    assert_eq!(login.status().as_u16(), 404);
    let stand_in = reqwest::Client::new()
        .get(format!("http://{}/api/auth/me", server.addr))
        .header("x-owner-token", "alice")
        .send()
        .await
        .expect("request");
    assert_eq!(stand_in.status().as_u16(), 401);
}

#[tokio::test]
async fn forged_mismatched_and_confused_tokens_are_refused() {
    let server = external_server().await;
    let good = claims("alice");
    let with = |patch: Value| {
        let mut claims = good.clone();
        for (key, value) in patch.as_object().expect("object") {
            claims[key] = value.clone();
        }
        claims
    };
    let trusted = ed(ED_PRIVATE);
    let hs = |secret: &[u8]| {
        sign(
            Algorithm::HS256,
            "ed-1",
            &EncodingKey::from_secret(secret),
            &good,
        )
    };
    let refused = [
        (
            "signed by another key",
            sign(Algorithm::EdDSA, "ed-1", &ed(ED_UNTRUSTED), &good),
        ),
        (
            "unknown kid",
            sign(Algorithm::EdDSA, "nope", &trusted, &good),
        ),
        (
            "another algorithm than the configured one",
            sign(
                Algorithm::RS256,
                "ed-1",
                &EncodingKey::from_rsa_pem(RSA_PRIVATE.as_bytes()).expect("key"),
                &good,
            ),
        ),
        // Algorithm confusion: HS256 keyed with the (public) verification key material.
        (
            "HS256 with the public key as the secret",
            hs(ED_JWK_X.as_bytes()),
        ),
        ("HS256 with the dev secret", hs(b"dev-secret")),
        (
            "wrong issuer",
            sign(
                Algorithm::EdDSA,
                "ed-1",
                &trusted,
                &with(json!({ "iss": "https://evil.example" })),
            ),
        ),
        (
            "wrong audience",
            sign(
                Algorithm::EdDSA,
                "ed-1",
                &trusted,
                &with(json!({ "aud": "another-app" })),
            ),
        ),
        (
            "expired",
            sign(
                Algorithm::EdDSA,
                "ed-1",
                &trusted,
                &with(json!({ "exp": now() - 120 })),
            ),
        ),
        ("unsigned", {
            let signed = sign(Algorithm::EdDSA, "ed-1", &trusted, &good);
            let unsigned: Vec<&str> = signed.split('.').take(2).collect();
            format!("{}.", unsigned.join("."))
        }),
    ];
    for (why, token) in refused {
        let (status, _) = me(&server, &token).await;
        assert_eq!(status, 401, "{why}");
        let mut client = StompClient::open_as(&server.ws_url(""), &token)
            .await
            .expect("websocket");
        assert_eq!(
            client.stomp_connect("0,0").await.command,
            Command::Error,
            "{why}"
        );
    }
    let (status, _) = me(&server, &sign(Algorithm::EdDSA, "ed-1", &trusted, &good)).await;
    assert_eq!(status, 200, "the control still passes");
}
