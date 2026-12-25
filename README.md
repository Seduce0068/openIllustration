---
type: Project Overview
description: プロジェクトの目的、現行状況、開発手順を示す概要。
tags: [open-illustration, overview, rust]
---

# OpenIllustration / Digital Guild

OpenIllustrationは、OSSによる反検閲性、高速・軽量・クロスプラットフォームな閲覧、ほぼゼロに近い利用者手数料を目指すイラスト・小説サイトです。指定マイナアプリ/JPKI認証を利用資格の必須条件とし、認証できない利用者は閲覧を含め利用できません。有償取引・支援にはJPYCのみを用います（閲覧のみの利用にJPYC保有を求めるものではありません）。バックエンドはRust/Axumを基準にRustを優先採用します。

現在のコードはPinata/IPFS、libSQL、Leptos、開発用モック認証を用いたプロトタイプです。実JPKI認証、JPYC送金・検証、第三者検証可能な監査、分散運用は未完成であり、必須要件を満たす本番サービスではありません。

プロジェクトは GNU AGPL v3 or any later version
（SPDX: `AGPL-3.0-or-later`）でライセンスされています。詳細は [LICENSE](LICENSE) を参照してください。

## 現行プロトタイプと目標要件

- 現行プロトタイプはJPEG XL静止画・Markdown小説、CID/SHA-256照合、JWT、DB内通報・投票を備えます。
- ログは標準出力へ出し、`RUST_LOG` で制御します（例: `RUST_LOG=server=debug`。未設定時は INFO）。
  `LOG_FORMAT=json` で1行1JSONの構造化ログを出力します（詳細は [HANDOFF](docs/HANDOFF.md)）。
- `GET /metrics` で Prometheus メトリクスを公開します。代表例:
  `openillustration_http_requests_total` / `openillustration_http_errors_total` /
  `openillustration_neutralized_urls_total` / `openillustration_client_ui_errors_total` /
  `openillustration_unpin_compensation_failures_total` /
  `openillustration_token_cleanup_failures_total` / `openillustration_finalizer_*_total`
  （以上 counter、再起動でゼロに戻る）と
  `openillustration_finalizer_last_success_timestamp_seconds` / `openillustration_rate_limiter_keys`
  （以上 gauge、
  0 は「未成功／キーなし」を表す）。完全な一覧は `server/src/lib.rs` の HELP/TYPE 定義を参照。
  IP ゲート・認証の対象外のため、監視ネットワーク内に限定してください（設定例:
  [prometheus.yml.example](deploy/prometheus.yml.example)）。counter reset は
  `rate()` / `increase()` で扱います（詳細は [OPERATIONAL_POLICY](docs/OPERATIONAL_POLICY.md)）。
- クライアント側メトリクスはビルド時に `OIL_CLIENT_METRICS=0` で無効化できます（未設定時は有効）。
  `POST /metrics/client-events` に送るのは `event` と `count` のみで、URL・IP アドレス・User-Agent は送りません。
- `ALLOW_MOCK_AUTH=1` は開発専用です。指定マイナアプリ/JPKI認証の代替ではなく、本番では有効化しません。
- DB内ハッシュ連鎖は第三者検証可能な監査の要件を満たしません。改ざん不能性・否認防止・法的証拠性を保証しません。
- 模擬支援APIは501で無効化済みです。JPYC送金検証の実装まで支援・有償サービスを提供しません。
- 高速・軽量・低手数料は設計目標です。数値目標と達成状況は未決定です。
  ADR は [ADR-0011](docs/adr/ADR-0011-performance-measurement.md) の Status: Proposed（文書作成済み・合意待ち）です。
- クロスプラットフォーム性は設計目標です。対応ブラウザは Chrome・Edge・Brave・Firefox・Safari に決定済みですが、
  最小バージョンとOS・端末、JXL/JPKI/ウォレット対応の実機検証範囲は未決定です。
  ADR は [ADR-0012](docs/adr/ADR-0012-compatibility-matrix.md) の Status: Proposed（文書作成済み・合意待ち）です。

## 🛠 技術スタック

- **Backend**: Rust (Axum, libSQL/Turso, x509-parser, jsonwebtoken)
- **Frontend**: Rust (Leptos CSR, Tailwind CSS)
- **Shared**: Rust (common crate)
- **Infrastructure**: IPFS (Pinata integration)
- **Tools**: Trunk (Wasm bundler)

## 🚀 クイックスタート

設定項目の全一覧は [`.env.example`](.env.example) を参照してください（すべてダミー値）。
秘密情報は秘密管理基盤から注入し、本番でこのファイルを直接使わないでください。

### 1. 依存ツールのインストール

```bash
cargo install trunk --version 0.21.14 --locked   # CI と同じ版を推奨（E2E の前提）
rustup target add wasm32-unknown-unknown
npm ci --ignore-scripts --no-fund   # ルートの markdownlint / npm audit 用
cd client && npm ci && npm run build-css && cd ..   # Tailwind CSS（input.css 変更時は再実行）
```

本番ビルドでは API オリジンを明示してください（`OIL_API_BASE` 未設定時は開発既定
`http://localhost:3000` が埋め込まれ、HTTPS 配信下では mixed content になります）。
`OIL_MOCK_AUTH` は fail-closed で未設定時は無効ですが、意図を明示して
`OIL_API_BASE=https://<本番オリジン> OIL_MOCK_AUTH=0 trunk build --release` のように指定し、
`cargo run -p server --bin doctor -- --strict` を合わせて実行してください。
`--features dev-console` は付けないでください。dev-console は内部 URL・リクエストデータ・
スタック情報をコンソールへ出す開発専用機能で、リリース wasm には含めません。
`OIL_API_BASE` は HTTPS のオリジンのみ指定できます。スキーム後に `/` `?` `#` `@` がある値や、
`127.0.0.1` / `[::1]` / `0.0.0.0` / `localhost` を含む値はビルド時に拒否されます。

配布前に埋め込みオリジンを確認してください。

```bash
# リリースビルド（dev-console なし・本番オリジン明示）
OIL_API_BASE=https://api.example.org OIL_MOCK_AUTH=0 trunk build --release
# 生成物へ意図したオリジンが埋め込まれていることを確認する
grep -raF 'https://api.example.org' client/dist
# 配置後は開発者ツールのネットワークで API 要求が本番オリジン宛のみであることを確認する
# （開発既定値の文字列はコード内に残るため、文字列の有無ではなく実際の要求先で判定する）
```

### 2. バックエンドの起動

```bash
# JWT_SECRET に32バイト以上のランダム値を設定して起動（未設定・短すぎる場合は起動しない）
export JWT_SECRET="$(openssl rand -hex 32)"
# 任意: RS256 へ切り替える場合は PKCS#8 PEM の RSA 秘密鍵（2048bit以上）を設定する。
# 設定時は JWT_SECRET より優先され、署名アルゴリズムは起動時に確定する。
# export JWT_RSA_PRIVATE_KEY_PEM="$(cat jwt-rsa-private.pem)"
export ALLOW_IPV4_LOCALHOST=1   # ローカル開発のみ
export ALLOW_MOCK_AUTH=1          # 開発専用: mock JPKI / ゼロ署名。本番では未設定または 0
# 任意: IPFS ゲートウェイ（`{cid}` を含む URL テンプレート）とタイムアウト
export IPFS_GATEWAYS="https://ipfs.io/ipfs/{cid},https://gateway.pinata.cloud/ipfs/{cid}"
export IPFS_TIMEOUT_SECS=15
cargo run -p server
```

### 3. フロントエンドの起動

```bash
cd client
# 開発用モック認証注記を表示したい場合は OIL_MOCK_AUTH=1 を明示する（未設定時は fail-closed で非表示）
OIL_MOCK_AUTH=1 trunk serve   # http://127.0.0.1:8080
```

この構成は開発用です。`ALLOW_MOCK_AUTH=1` は本番環境で設定しないでください。
実JPKI認証、JPYC決済、第三者検証可能な監査、本番デプロイは未整備です。
設計方針と実装差分は [ADR-0001](docs/adr/ADR-0001-mvp-trust-boundaries.md)
と各設計書を参照してください。

### 4. テストの実行

```bash
# ワークスペース全体のユニット / 統合テスト
cargo test

# サーバーのみ
cargo test -p server

# 共通クレート（年齢検証・チェックサム・監査ログ）
cargo test -p common

# CI と同じローカル再現ゲート（手元で緑にしてから push する）
set -euo pipefail
rust-script scripts/test-doc-numbers.rs
for f in e2e/*.sh; do bash -n "$f" && shellcheck "$f"; done
shfmt_out="$(shfmt -l e2e/*.sh)"
[[ -z "$shfmt_out" ]] || { printf '%s\n' "$shfmt_out"; exit 1; }
npx --no-install markdownlint-cli2 "docs/**/*.md" ".amazonq/rules/**/*.md" "todo.md" "README.md" "index.md"
npm audit --audit-level=high && npm audit --prefix e2e --audit-level=high && npm audit --prefix client --audit-level=high
rust-script scripts/test-backup-rotate.rs
rust-script scripts/test-backup-cron-wrapper.rs
rust-script scripts/test-prepare-distribution.rs

# E2E（開発用・ローカル反復向け。初回は cd e2e && npm ci）
# 前提: Google Chrome 120〜140（MIN_CHROME_MAJOR / MAX_CHROME_MAJOR）・trunk v0.21.14・Node 22.12 以上。
# （client の Tailwind optional wasm 依存は 22.13+ を推奨。engine-strict では 22.13 以上を使うこと。）
# 上限超過は fail-closed。CI ランナーの Chrome 更新時は ci.yml の MAX_CHROME_MAJOR を追随させる。
# 既定は chromium のみ。firefox/webkit は E2E_PROJECTS=firefox,webkit で opt-in。
# 開発サーバーは Playwright が自動起動する。
(cd e2e && npm test)

# CI E2E ゲート（開発用モック認証 ALLOW_MOCK_AUTH=1 で実行）
# 前提: trunk v0.21.14（sha256 検証）・Google Chrome・Node 22.12 以上。
# E2E_JWT_SECRET / DATABASE_URL は ci-e2e.sh が実行ごとに生成・export するため注入不要
# （既存環境変数は上書きされる。ローカル npm test とは契約が異なる）。
# 本番相当の設定診断は doctor --strict 側（後述）で行う。
# 共通ワークフロー rust-gates.yml の extra_gates から呼ばれる。
bash e2e/ci-e2e.sh
```

`npm test` は開発用のローカル E2E 実行であり、CI の合否を決めるゲートではない。
CI では `bash e2e/ci-e2e.sh` を必ず実行し、ブラウザ（chromium / firefox / webkit）
の導入・型検査・シェル静的検査まで含めてゲートとする。ローカルで再現する場合は
`(cd e2e && npm test)` を使い、必要なら `E2E_REUSE=0` でクリーンな DB から起動する。

### 5. 運用CLI（バックアップ・監査）

サーバー起動前に `doctor --strict` で設定を診断します。本番相当の環境変数
（`ALLOW_MOCK_AUTH` 無効・OIDC/PINATA/`AUDIT_EXPECT_ROOT` 等の必須値を秘密管理基盤から注入）
を渡して実行してください。開発用の `ALLOW_MOCK_AUTH=1` のままでは本番チェックが
スキップされ、適合判定になりません。バックアップ取得・検証・リストア・
監査エクスポートの各CLIを Runbook の手順で実行します。トークン値や署名鍵の内容は
argv に渡さず、`DATABASE_TOKEN` 環境変数または権限を制限したファイルで渡します。
DB 接続3 CLI（`backup_db` / `sign_audit_export` / `verify_audit_log`）は
`DATABASE_URL` の暗黙既定値（`file:local.db`）を使わず、`--database-url` または
`DATABASE_URL` の明示設定が必須です（未設定・空・空白のみなら起動拒否、値はエコーしません）。

```bash
# Kubuntu / リポジトリルート
# ダミー本番設定で CI と同じスモークを再現（秘密値は不要）
( eval "$(rust-script scripts/doctor-ci-env.rs)" && cargo run -p server --bin doctor -- --strict )
cargo run -p server --bin backup_db -- --database-url file:/path/to/local.db --output /path/to/backup.db
cargo run -p server --bin verify_backup -- --input /path/to/backup.db
# 既存 DB を原子的に置換します。safety copy は <target>.pre-restore-<timestamp> に平文で残るため、
# 復元後の片付け手順は BACKUP_RESTORE_RUNBOOK を参照してください。
cargo run -p server --bin restore_db -- --backup /path/to/backup.db --target /path/to/local.db --force
cargo run -p server --bin sign_audit_export -- --database-url file:/path/to/local.db \
  --signing-key /secure/path/audit-signing-key.pem --output /path/to/audit-snapshot.json
cargo run -p server --bin verify_audit_export -- --snapshot /path/to/audit-snapshot.json \
  --public-key /path/to/audit-public.der
cargo run -p server --bin verify_audit_log -- --database-url file:/path/to/local.db
```

各コマンドの前提・失敗時の扱い・復旧手順は
[バックアップ・リストア Runbook](docs/BACKUP_RESTORE_RUNBOOK.md) と
[監査エクスポート Runbook](docs/AUDIT_EXPORT_RUNBOOK.md) を参照してください。
本番の systemd / cron 配置では、`ProtectHome=true` / `ProtectSystem=strict` や最小 `PATH` 下で
`rust-script` に依存しないよう、`scripts/backup-rotate.rs` と `scripts/backup-cron-wrapper.rs` を
`rustc --edition 2021 -O` で `target/release/` へ事前コンパイルして配置します（手順は
[バックアップ・リストア Runbook](docs/BACKUP_RESTORE_RUNBOOK.md) を参照）。
7 つの運用 CLI のうち `doctor` は設定診断専用の別契約で DB トークンを扱わない。
残り6つ（`backup_db` / `restore_db` / `sign_audit_export` / `verify_audit_log` /
`verify_audit_export` / `verify_backup`）はすべて `--database-token` を拒否する
（argv は ps 等で公開されるため）。トークンが必要な DB 接続3 CLI
（`backup_db` / `sign_audit_export` / `verify_audit_log`）は `DATABASE_TOKEN`
環境変数のみを使用し、`restore_db`（ローカル DB のみ）と
`verify_backup` / `verify_audit_export`（DB 非接続）はトークン自体を使わない。

## シークレットスキャン（pre-commit）

秘密情報がコミット履歴へ入る前に検出するため、pre-commit を主軸に運用します。
初回に `pre-commit install` を実行し、定期的に `pre-commit autoupdate` でフックを更新してください。
`.pre-commit-config.yaml` は Betterleaks v1 系（v1.10.1）にピン留めしています。
ローカルフックは回避され得るため、CI の extra_gates でも `betterleaks git . --redact
--log-opts="<範囲>"` を最終ゲートとして併設しています。CI は checkout 直後に
ステージングエリアが空のため `--staged` は使わず、pull_request では base..head、
push では before..HEAD、schedule / workflow_dispatch では全到達可能履歴を走査します
（マルチコミット PR も漏らしません）。`.betterleaks.toml` は `server/src/tests.rs` と `todo.md` に含まれる
`example.com` / `REDACTED` のダミー値だけをパス付きで除外します。

## 年齢/地域ポリシー（DEC-02 方針、公開設定）

- 有効な年齢/地域ポリシー設定値（非秘密）は認証不要 `GET /policy/age` で常時公開される
  （`settings_always_public=true`）。
- 既定は保守的一律ベースライン `AGE_DEFAULT_MINIMUM=21`（法的事実/適合の確定主張ではない）。
  `AGE_COUNTRY_OVERRIDES`・`AGE_TARGET_REGIONS`・`AGE_ENFORCEMENT_MODE`・
  `AGE_REQUIRE_EXPLICIT_CONFIGURATION` で運用者が構成可能。旧手動フラグ
  `AGE_POLICY_CONFIGURED` は読取を廃止し、`configuration_satisfied()` が
  `AGE_DEFAULT_MINIMUM` / `AGE_COUNTRY_OVERRIDES` / `AGE_TARGET_REGIONS` の
  実効値から充足を導出する。
- `trusted_attribute_required` は検証済み属性入力経路が未実装のため現時点でフェイルクローズ。
  現行入力は自己申告であり、本人確認済み属性ではない。詳細と制約は
  [docs/AGE_VALIDATION_POLICY.md](docs/AGE_VALIDATION_POLICY.md) を参照。
