---
type: Playbook
title: "AGENTS.md for openIllustration"
description: "openIllustration 固有の制約とグローバル規約との差分。"
tags:
  - agents
  - openillustration
  - rust
generated:
  by: opencode
  at: "2026-10-31T00:27:37+09:00"
---

## プロジェクト概要

イラスト・小説サイトのプロトタイプ。バックエンドは Rust/Axum、
フロントエンドは Leptos CSR。指定マイナアプリ/JPKI 認証と JPYC 決済が
本番要件で、現行のモック認証は開発専用。

## プロジェクト構成

- `Cargo.toml`: Rust ワークスペース（`common` / `server` / `client`、`resolver = "3"`、
  `rust-version = "1.88"`）。
- `server/`: Axum バックエンドおよび運用バイナリ（`doctor`、`verify_backup`、
  `restore_db` 等）。
- `client/`: Leptos CSR フロントエンド（`wasm32-unknown-unknown` ターゲット）。
- `common/`: `server` / `client` 共有型・チェックサム処理。
- `e2e/`: Playwright E2E テストと `e2e/ci-e2e.sh`（`trunk build` を含む）。
- `scripts/`: バックアップ・配布・環境診断・ドキュメント整合スクリプト
  （`test-doc-numbers.rs` 等。互換 `.sh` 併存）。
- `deploy/`: systemd unit / timer / `/etc/cron.d` テンプレート。
- `docs/`: 設計書・ADR・Runbook・棚卸し（`docs/TASK_INVENTORY.md` 等）。

## グローバル設定との関係

- 共通規約はグローバル `~/.agents/AGENTS.md` を継承する。
- 本ファイルは本プロジェクト固有の差分だけを記述する。グローバルと
  重複する規約は追加せず、差分がある場合にのみ上書きする。
- 本プロジェクト固有の TODO はリポジトリルートの `todo.md` を正とする。
  クロスレビューで採用した項目もここへ追記する。
- グローバル TODO は `~/.config/opencode/todo.md`。複数プロジェクト
  横断のタスクのみをそこに置き、本プロジェクト固有のタスクは混在させない。
- 詳細な残タスク棚卸しは `docs/TASK_INVENTORY.md`、レビュー履歴は
  `docs/REVIEW_REPORT.md` で管理する。
- 本ファイルとグローバルが矛盾する場合は、本ファイルの記述を優先する。

## プロジェクト固有の制約

- `ALLOW_MOCK_AUTH=1` は開発専用。本番環境では設定しない。
- `JWT_SECRET` は 32 バイト以上のランダム値を使う。未設定または短すぎる
  場合はサーバが起動しない。
- 秘密情報（`JWT_SECRET`、JPYC 鍵、認証情報）を commit しない。
- 模擬支援 API は 501 で無効。JPYC 送金検証の実装まで支援・有償サービスを
  提供しない。
- DB 内ハッシュ連鎖は第三者検証可能な監査ではない。監査要件として扱わない。
- Markdown は `.markdownlint-cli2.jsonc`（行長 120 文字、OKF frontmatter）と
  `scripts/test-doc-numbers.rs`（互換: `.sh`）に準拠する。

## 検証

ローカルでは fmt / clippy / test / wasm ビルドおよびドキュメント・依存ゲートを
実行する。E2E は CI の `bash e2e/ci-e2e.sh` で実行する。

```bash
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings -A clippy::module-inception -D clippy::undocumented_unsafe_blocks
cargo test --locked
cargo build -p client --target wasm32-unknown-unknown --locked
cargo deny check licenses && cargo deny check advisories && cargo deny check bans sources
npx --no-install markdownlint-cli2 "docs/**/*.md" ".amazonq/rules/**/*.md" "todo.md" "README.md" "index.md"
rust-script scripts/test-doc-numbers.rs  # 互換: bash scripts/test-doc-numbers.sh
# デプロイ前ゲート: 本番相当の環境変数を注入して実行（秘密値は秘密管理基盤から）
cargo run -p server --bin doctor -- --strict
```

CI は `.github/workflows/ci.yml` から SHA 固定の
`Seduce0068/workflows` `rust-gates.yml`（`locked: true`、`timeout_minutes: 30`）へ
委譲している。
