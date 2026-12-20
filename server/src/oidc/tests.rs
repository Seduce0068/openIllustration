use super::{
    session::refresh_origin_allowed_for,
    tokens::{
        MAX_JWKS_RESPONSE_BYTES, MAX_TOKEN_RESPONSE_BYTES, constant_time_eq, exchange_code,
        fetch_jwks, verify_at_hash,
    },
    *,
};
use crate::AppError;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::{
    Router,
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn test_config(jwks_uri: String, token_endpoint: String) -> OidcConfig {
    OidcConfig {
        issuer: "https://idp.example.jp".to_string(),
        client_id: "client-1".to_string(),
        client_secret: "secret-1".to_string(),
        redirect_uri: "https://app.example.jp/auth/callback".to_string(),
        authorization_endpoint: "https://idp.example.jp/auth".to_string(),
        token_endpoint,
        jwks_uri,
        scopes: "openid".to_string(),
        cookie_secure: true,
        clock_skew_secs: DEFAULT_CLOCK_SKEW_SECS,
        required_acr: Arc::new(Mutex::new(Vec::new())),
        required_amr: Arc::new(Mutex::new(Vec::new())),
        max_auth_age_secs: Arc::new(Mutex::new(None)),
    }
}

#[test]
fn constant_time_eq_handles_equal_and_unequal_slices() {
    assert!(constant_time_eq(b"", b""));
    assert!(constant_time_eq(b"state-abc-123", b"state-abc-123"));
    assert!(!constant_time_eq(b"state-abc-123", b"state-abc-124"));
    assert!(!constant_time_eq(b"short", b"longer"));
    assert!(!constant_time_eq(b"longer", b"short"));
}

#[test]
fn verify_at_hash_accepts_match_and_rejects_mismatch() {
    let token = "access-token-sample";
    let digest = Sha256::digest(token.as_bytes());
    let expected = URL_SAFE_NO_PAD.encode(&digest[..16]);
    assert!(verify_at_hash(token, &expected));
    assert!(!verify_at_hash(token, "wrong_hash_value_00000"));
}

#[tokio::test]
async fn fetch_jwks_rejects_oversized_content_length() {
    let app = Router::new().route(
        "/jwks",
        get(|| async {
            let oversized = vec![b' '; MAX_JWKS_RESPONSE_BYTES + 1];
            (StatusCode::OK, oversized)
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = crate::build_http_client(StdDuration::from_secs(5)).expect("http client");
    let cfg = test_config(
        format!("http://{addr}/jwks"),
        format!("http://{addr}/token"),
    );
    let err = fetch_jwks(&client, &cfg)
        .await
        .expect_err("oversized JWKS must be rejected");
    match err {
        AppError::Internal(msg) => assert!(msg.contains("exceeded"), "unexpected msg: {msg}"),
        other => panic!("expected Internal error, got {other:?}"),
    }
}

#[tokio::test]
async fn fetch_jwks_rejects_oversized_chunked_stream() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        if let Ok((mut stream, _)) = listener.accept().await {
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf).await;
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
                .await;
            let chunk_size = 64 * 1024;
            let chunk_hdr = format!("{chunk_size:x}\r\n");
            let chunk_data = vec![b' '; chunk_size];
            for _ in 0..((MAX_JWKS_RESPONSE_BYTES / chunk_size) + 1) {
                if stream.write_all(chunk_hdr.as_bytes()).await.is_err()
                    || stream.write_all(&chunk_data).await.is_err()
                    || stream.write_all(b"\r\n").await.is_err()
                {
                    return;
                }
            }
            let _ = stream.write_all(b"0\r\n\r\n").await;
        }
    });

    let client = crate::build_http_client(StdDuration::from_secs(5)).expect("http client");
    let cfg = test_config(
        format!("http://{addr}/jwks"),
        format!("http://{addr}/token"),
    );
    let err = fetch_jwks(&client, &cfg)
        .await
        .expect_err("oversized chunked JWKS must be rejected");
    match err {
        AppError::Internal(msg) => assert!(msg.contains("exceeded"), "unexpected msg: {msg}"),
        other => panic!("expected Internal error, got {other:?}"),
    }
}

#[tokio::test]
async fn exchange_code_rejects_oversized_token_response() {
    let app = Router::new().route(
        "/token",
        post(|| async {
            let oversized = vec![b' '; MAX_TOKEN_RESPONSE_BYTES + 1];
            (StatusCode::OK, oversized)
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = crate::build_http_client(StdDuration::from_secs(5)).expect("http client");
    let cfg = test_config(
        format!("http://{addr}/jwks"),
        format!("http://{addr}/token"),
    );
    let Err(err) = exchange_code(&client, &cfg, "code", "verifier").await else {
        panic!("oversized token response must be rejected");
    };
    match err {
        AppError::Internal(msg) => assert!(msg.contains("exceeded"), "unexpected msg: {msg}"),
        other => panic!("expected Internal error, got {other:?}"),
    }
}

#[test]
fn is_valid_oidc_endpoint_rejects_ssrf_ip_literals_and_localhost() {
    let always_rejected = [
        "https://169.254.169.254/latest/meta-data/",
        "https://10.0.0.1/token",
        "https://172.16.0.1/token",
        "https://192.168.1.1/token",
        "https://100.64.0.1/token",
        "https://0.0.0.0/token",
        "https://0.1.2.3/token",
        "https://[::]/token",
        "https://[fe80::1]/token",
        "https://[fc00::1]/token",
        "https://[fd00::1]/token",
        "https://[::ffff:169.254.169.254]/token",
        "https://[::ffff:10.0.0.1]/token",
        "https://[::10.0.0.1]/token",
        "https://[64:ff9b::169.254.169.254]/token",
        "https://[64:ff9b:1::1]/token",
        "https://[2002:a9fe:a9fe::1]/token",
        "https://2852039166/token",
        "https://0xa9fea9fe/token",
        "http://169.254.169.254/latest/meta-data/",
        "http://10.0.0.1/token",
        "http://[::]/token",
        "http://[fe80::1]/token",
    ];
    for raw in always_rejected {
        for allow_mock_auth in [false, true] {
            assert!(
                !is_valid_oidc_endpoint(raw, allow_mock_auth),
                "SSRF endpoint must be rejected: raw={raw}, mock={allow_mock_auth}"
            );
        }
    }

    let loopback_https = [
        "https://localhost/token",
        "https://LOCALHOST./token",
        "https://sub.localhost/token",
        "https://127.0.0.1/token",
        "https://127.0.0.2/token",
        "https://2130706433/token",
        "https://0x7f000001/token",
        "https://0177.0.0.1/token",
        "https://[::1]/token",
        "https://[::ffff:127.0.0.1]/token",
        "https://[::127.0.0.1]/token",
    ];
    for raw in loopback_https {
        assert!(
            !is_valid_oidc_endpoint(raw, false),
            "loopback https must be rejected in production: raw={raw}"
        );
        assert!(
            is_valid_oidc_endpoint(raw, true),
            "loopback https should be allowed in mock mode: raw={raw}"
        );
    }

    for allow_mock_auth in [false, true] {
        assert!(is_valid_oidc_endpoint(
            "https://idp.example.jp/oauth2/token",
            allow_mock_auth
        ));
        assert!(is_valid_oidc_endpoint(
            "https://1.1.1.1/oauth2/token",
            allow_mock_auth
        ));
    }
}

#[test]
fn validate_resolved_addrs_enforces_dns_rebinding_policy() {
    use std::net::SocketAddr;

    let empty: Vec<SocketAddr> = Vec::new();
    assert!(crate::validate_resolved_addrs(empty, false).is_err());

    let public_v4: SocketAddr = "93.184.216.34:443".parse().unwrap();
    let loopback_v4: SocketAddr = "127.0.0.1:443".parse().unwrap();
    let imds_v4: SocketAddr = "169.254.169.254:443".parse().unwrap();
    let mapped_imds: SocketAddr = "[::ffff:169.254.169.254]:443".parse().unwrap();

    assert!(crate::validate_resolved_addrs(vec![public_v4], false).is_ok());
    assert!(crate::validate_resolved_addrs(vec![loopback_v4], false).is_err());
    assert!(crate::validate_resolved_addrs(vec![loopback_v4], true).is_ok());
    assert!(crate::validate_resolved_addrs(vec![imds_v4], false).is_err());
    assert!(crate::validate_resolved_addrs(vec![imds_v4], true).is_err());
    assert!(crate::validate_resolved_addrs(vec![mapped_imds], true).is_err());
    // 混在応答（パブリック + 内部 IP）も fail-closed で拒否する。
    assert!(crate::validate_resolved_addrs(vec![public_v4, imds_v4], false).is_err());
    assert!(crate::validate_resolved_addrs(vec![public_v4, loopback_v4], false).is_err());
}

#[tokio::test]
async fn production_http_client_blocks_localhost_dns_and_redacts_url_in_errors() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let app = Router::new()
        .route("/jwks", get(|| async { (StatusCode::OK, "{\"keys\":[]}") }))
        .route("/token", post(|| async { (StatusCode::OK, "{}") }));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let secret_marker = "secret-query-marker-98765";
    let client = crate::build_http_client_with_dns_policy(StdDuration::from_secs(5), false)
        .expect("http client");
    let cfg = test_config(
        format!("http://localhost:{port}/jwks?token={secret_marker}"),
        format!("http://localhost:{port}/token?token={secret_marker}"),
    );

    let jwks_err = fetch_jwks(&client, &cfg)
        .await
        .expect_err("production client must block localhost DNS");
    match jwks_err {
        AppError::Internal(msg) => {
            assert!(
                !msg.contains(secret_marker) && !msg.contains("localhost"),
                "JWKS error must redact URL: {msg}"
            );
        }
        other => panic!("expected Internal error, got {other:?}"),
    }

    let Err(token_err) = exchange_code(&client, &cfg, "code", "verifier").await else {
        panic!("production client must block localhost DNS on token exchange");
    };
    match token_err {
        AppError::Internal(msg) => {
            assert!(
                !msg.contains(secret_marker) && !msg.contains("localhost"),
                "token error must redact URL: {msg}"
            );
        }
        other => panic!("expected Internal error, got {other:?}"),
    }
}

#[test]
fn refresh_origin_allowed_rejects_duplicate_origin_and_malformed_sec_fetch_site() {
    let allowed = vec![HeaderValue::from_static("https://app.example.jp")];

    // 単一の許可 Origin + same-site は許可。
    let mut ok_headers = HeaderMap::new();
    ok_headers.insert(
        header::ORIGIN,
        HeaderValue::from_static("https://app.example.jp"),
    );
    ok_headers.insert("sec-fetch-site", HeaderValue::from_static("same-site"));
    assert!(refresh_origin_allowed_for(&allowed, &ok_headers));

    // 重複 Origin は拒否（fail-closed）。
    let mut dup_origin = HeaderMap::new();
    dup_origin.append(
        header::ORIGIN,
        HeaderValue::from_static("https://app.example.jp"),
    );
    dup_origin.append(
        header::ORIGIN,
        HeaderValue::from_static("https://evil.example"),
    );
    assert!(!refresh_origin_allowed_for(&allowed, &dup_origin));

    // 2 つ目の Sec-Fetch-Site が cross-site なら拒否（fail-closed）。
    let mut dup_sfs = HeaderMap::new();
    dup_sfs.insert(
        header::ORIGIN,
        HeaderValue::from_static("https://app.example.jp"),
    );
    dup_sfs.append("sec-fetch-site", HeaderValue::from_static("same-origin"));
    dup_sfs.append("sec-fetch-site", HeaderValue::from_static("cross-site"));
    assert!(!refresh_origin_allowed_for(&allowed, &dup_sfs));

    // 非 UTF-8 の Sec-Fetch-Site は拒否（fail-closed）。
    let mut non_utf8_sfs = HeaderMap::new();
    non_utf8_sfs.insert(
        header::ORIGIN,
        HeaderValue::from_static("https://app.example.jp"),
    );
    non_utf8_sfs.insert(
        "sec-fetch-site",
        HeaderValue::from_bytes(&[0xff]).expect("raw header"),
    );
    assert!(!refresh_origin_allowed_for(&allowed, &non_utf8_sfs));
}
