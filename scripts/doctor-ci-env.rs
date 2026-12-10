#!/usr/bin/env rust-script
#![forbid(unsafe_code)]

// CI の `doctor --strict` ゲート向け本番相当ダミー設定。
// すべてダミー値で、秘密情報・実オリジン・実鍵は一切含まない。
// Rust バイナリは親シェルの環境を変更できないため、export/unset 文を
// stdout に出力する。`eval "$(doctor-ci-env)"` で適用する。
// 共通ワークフローの env_vars が extra_gates へ伝播しても本番相当を保つため、
// doctor が警告対象とする開発用フラグを明示的に落とす（伝播仕様への暗黙依存を排除）。

fn main() {
    println!("unset ALLOW_MOCK_AUTH");
    println!("unset ALLOW_IPV4_LOCALHOST");
    println!("unset EXPOSE_INTERNAL_ERRORS");
    println!("unset ALLOW_UNENCRYPTED_BACKUP");
    println!("export DATABASE_URL='file:/tmp/oil-doctor-test.db'");
    println!("export JWT_SECRET='0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef'");
    println!("export ALLOWED_ORIGINS='https://app.example.org'");
    println!("export OIDC_ISSUER='https://issuer.example.org'");
    println!("export OIDC_JWKS_URI='https://issuer.example.org/jwks'");
    println!("export OIDC_CLIENT_ID='test-client'");
    println!("export OIDC_CLIENT_SECRET='dummy-client-secret'");
    println!("export OIDC_REDIRECT_URI='https://api.example.org/auth/oidc/callback'");
    println!("export OIDC_AUTHORIZATION_ENDPOINT='https://issuer.example.org/authorize'");
    println!("export OIDC_TOKEN_ENDPOINT='https://issuer.example.org/token'");
    println!("export OIDC_REQUIRED_ACR='urn:example:acr'");
    println!("export OIDC_REQUIRED_AMR='[\"pwd\"]'");
    println!("export PINATA_JWT='dummy-pinata-jwt'");
    println!("export IPFS_GATEWAYS='https://gateway.example.org/ipfs/{{cid}}'");
    println!("export AUDIT_EXPECT_ROOT='0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef'");
    println!("export BACKUP_GPG_RECIPIENT='dummy-gpg-recipient'");
    println!("export TZ='Asia/Tokyo'");
}