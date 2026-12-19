use reqwest::Client;
use reqwest::redirect::Policy;
use std::sync::Arc;
use std::time::Duration;

use crate::*;

/// DNS 解決結果を SSRF 防御ポリシーで検証する純粋関数（fail-closed）。
///
/// 解決結果が空、または 1 つでも許可されない IP（本番は非グローバル IP 全般、
/// mock 時はループバック以外の非グローバル IP）を含む場合は拒否する。
pub(crate) fn validate_resolved_addrs(
    addrs: Vec<std::net::SocketAddr>,
    allow_loopback: bool,
) -> std::io::Result<Vec<std::net::SocketAddr>> {
    if addrs.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AddrNotAvailable,
            "DNS returned no addresses",
        ));
    }
    if addrs
        .iter()
        .any(|addr| !network::is_allowed_outbound_ip(addr.ip(), allow_loopback))
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "DNS resolved to a disallowed IP address",
        ));
    }
    Ok(addrs)
}

/// DNS 再バインド（TOCTOU）を防ぐカスタム DNS リゾルバ。
///
/// `reqwest` が接続先ソケットを確立する直前の解決結果のみを検証し、
/// 検証済みの `SocketAddr` 群をそのまま接続層へ渡す。
pub(crate) struct SafeDnsResolver {
    allow_loopback: bool,
}

impl SafeDnsResolver {
    const fn new(allow_loopback: bool) -> Self {
        Self { allow_loopback }
    }
}

impl reqwest::dns::Resolve for SafeDnsResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_string();
        let allow_loopback = self.allow_loopback;
        Box::pin(async move {
            let resolved: Vec<std::net::SocketAddr> =
                tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            let allowed = validate_resolved_addrs(resolved, allow_loopback)?;
            let iter: reqwest::dns::Addrs = Box::new(allowed.into_iter());
            Ok(iter)
        })
    }
}

/// 本番・テスト共通の HTTP クライアントを組み立てる（DNS ポリシー明示版）。
///
/// `Policy::none()` で全リダイレクトを拒否し、`SafeDnsResolver` で DNS 解決結果の
/// 非グローバル IP（DNS 再バインドを含む）を接続前に fail-closed で遮断する。
/// 3xx は追従されず、そのままレスポンスとして呼び出し側へ返る。
pub(crate) fn build_http_client_with_dns_policy(
    timeout: Duration,
    allow_loopback: bool,
) -> reqwest::Result<Client> {
    Client::builder()
        .timeout(timeout)
        .redirect(Policy::none())
        .dns_resolver(Arc::new(SafeDnsResolver::new(allow_loopback)))
        .build()
}

/// テスト共通の HTTP クライアントを組み立てる（ローカルモックサーバ接続を許可）。
#[cfg(test)]
pub(crate) fn build_http_client(timeout: Duration) -> reqwest::Result<Client> {
    build_http_client_with_dns_policy(timeout, true)
}

/// ログへ出す URL から userinfo と query / fragment を除去する。
/// ゲートウェイ URL に認証情報やトークンが含まれても記録しない。
/// パース失敗時のフォールバックは `scheme://` 形のみ authority を走査し、
/// スキームレス URL（`//` 始まりを含む）は authority 対象外で userinfo を除去しない。
pub fn redact_url(url: &str) -> String {
    // 文字列ベースのフォールバック（set_username/set_password が失敗した
    // cannot-be-a-base URL でも userinfo を確実に落とすために再利用する）。
    fn fallback(url: &str) -> String {
        // 先に authority（scheme:// 直後から最初の '/' まで）だけを切り出して userinfo を
        // 除去し、その後にクエリ/フラグメントを除去する。順序を逆にすると userinfo 内の
        // '?' / '#' がクエリ開始と誤判定され、userinfo の一部が残存する。
        let redacted = if let Some(scheme_end) = url.find("://") {
            let authority_start = scheme_end + 3;
            let rest = &url[authority_start..];
            // authority 内に '@' が無ければ URL 全体をそのまま残す。
            let authority_end = rest.find('/').unwrap_or(rest.len());
            let authority = &rest[..authority_end];
            if let Some(at) = authority.rfind('@') {
                let mut s = String::with_capacity(url.len());
                s.push_str(&url[..authority_start]);
                s.push_str(&rest[at + 1..]);
                s
            } else {
                url.to_string()
            }
        } else {
            url.to_string()
        };
        redacted
            .split(['?', '#'])
            .next()
            .unwrap_or(&redacted)
            .to_string()
    }
    match reqwest::Url::parse(url) {
        Ok(mut parsed) => {
            // cannot-be-a-base URL では set_username/set_password が Err を返し、
            // 無視すると userinfo が残る。失敗時は文字列フォールバックへ倒す。
            if parsed.set_username("").is_err() || parsed.set_password(None).is_err() {
                return fallback(url);
            }
            parsed.set_query(None);
            // フラグメントにもトークン等の秘密が入り得るため除去する。
            parsed.set_fragment(None);
            parsed.to_string()
        }
        Err(_) => fallback(url),
    }
}

/// `reqwest::Error` の詳細には URL が含まれ得るため、分類だけを返す。
pub(crate) fn describe_reqwest_error(error: &reqwest::Error) -> &'static str {
    if error.is_timeout() {
        "timeout"
    } else if error.is_connect() {
        "connection failed"
    } else if error.is_body() {
        "body error"
    } else if error.is_decode() {
        "decode error"
    } else {
        "request failed"
    }
}
