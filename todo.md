---
type: Todo
title: "openIllustration プロジェクトTODO"
description: "openIllustration 固有のタスクを管理するプロジェクト内 TODO。複数プロジェクト横断のタスクはグローバルTODOへ置く。"
tags:
  - todo
  - openillustration
  - tasks
generated:
  by: dsh (lead)
  at: "2026-11-18T18:14:23+09:00"
status: current
---

## 進行中

- [x] プロジェクト全体の6パス・クロスレビュー（統合完了:
  [UNKNOWN_TASKS_INVESTIGATION.md](docs/UNKNOWN_TASKS_INVESTIGATION.md) §6.3）
- [x] **OIDC エンドポイントの https 要件を doctor 診断へ反映** — 根拠
  `server/src/bin/doctor.rs:91-100` / `server/src/oidc.rs:249-314` / 発掘 R9 / 中。
  `oidc.rs` と同様に `doctor` も `oidc_endpoint_urls` で5エンドポイントURLの https を検証
  （mock 有効時のみ localhost の http 許容、設定値は非出力）。doctor は54テスト。
- [x] **エクスポート応答の value（機微値）漏洩を精査・是正** — 根拠
  `server/src/lib.rs:4486-4511` / `client/src/lib.rs:811-818` / 発掘 R9 / 中。
  エクスポートのレスポンス値・表示値に機微情報が混ざらないことを確認し是正済み。
  `e2e/tests/real-api.spec.ts` の既知シークレット値比較をキー名へも拡張。
- [x] **価格境界 E2E の「実送信」表現をモック応答と明記へ是正** — 根拠
  `docs/TEST_SPECIFICATION.md:1020` / `e2e/tests/upload.spec.ts:177-204` / 発掘 R9 / 中。
  `/content/upload` は `page.route` + `route.fulfill` のモックであることを仕様側へ明記済み。
  E2E の test 名・定義件数は不変。
- [x] **report/vote 二重送信ガードの E2E を追加** — 根拠
  `client/src/lib.rs:2205-2237` / `e2e/tests/moderation.spec.ts:629-735` / 発掘 R9 / 中。
  実装は `claim_submission` + `BusyGuard` で対応済み。二重クリックで POST が1本だけであることを
  検証する REPORT-GUARD-01 / VOTE-GUARD-01 を追加済み（moderation.spec.ts 全14件）。

## 未着手

### 優先度: 高

- [ ] **CI `env_vars` 入力契約の恒久的な機械検証を追加** — 根拠 `.github/workflows/ci.yml:41-47` /
  `rust-gates.yml@v1:126` / swarm R4 / 中。呼び出し側 `env_vars` は再利用ワークフローにより
  `$GITHUB_ENV` へそのまま書き出され、行頭 `#` のコメントが job 失敗を起こす（2026-11-24 に発生、
  2026-11-28 にコメント移動で回避済み）。恒久対策は上流 `Seduce0068/workflows` 側のコメント除外＋
  不正行 fail-fast（v1 タグ移動は破壊的操作で事前承認が必要）またはローカル pre-commit フック
  （仕様変更で事前合意が必要）。今回は未実施。詳細は
  [TASK_INVENTORY.md](docs/TASK_INVENTORY.md) §5 の `[未検証]` 項目を参照。

- [x] **鍵ローテーション手順を systemd 配布の秘密注入経路へ結線** — 2026-11-28 対応済み。
  根拠 `docs/KEY_ROTATION_RUNBOOK.md:78,82,96-97` / `deploy/openillustration.service:25-30` / d3-OPS / 高。
  `server.env`（0600）更新 → doctor --strict（開発フラグ明示 unset） → `systemctl restart` →
  `/health` / `/ready` 確認を各段階へ追記。旧 kid 削除後は旧トークン拒否を明記。export 例は開発用と明記。
  検証: markdownlint 0 issues / doc-numbers OK / CI run 46139120712 green。
- [x] **IPFS チェックサム不一致の応答コード記述を 401→502 へ是正** — 2026-11-28 対応済み。
  根拠 `docs/DETAILED_DESIGN.md:76` / `server/src/lib.rs:974-975,1010-1013` / d2-FG / 中。
  `AppError::BadGateway`（502・JSON `error` 本文）へ更新。WARN 記録・fail-closed 契約は維持。
  検証: markdownlint 0 issues / CI run 46139120712 green。
- [ ] **認証前アクセスの例外集合を単一情報源化** — 根拠 `docs/adr/ADR-0001-mvp-trust-boundaries.md:27` /
  `docs/REQUIREMENTS_SPECIFICATION.md:22` / `docs/DETAILED_DESIGN.md:22-33` / `server/src/lib.rs:3796-3818` /
  d2-FG / 中。ADR は `/policy/age` 不含、要件仕様は4種類「のみ」、実装は callback / backchannel / metrics 等も
  未認証公開。「のみ」表現と実装の矛盾を裁定し両文書へ反映（方針判断を含む）。
- [ ] **固定英文プレースホルダのフォーム要素へ `lang="en"` を付与** — 根拠
  `client/src/lib.rs:2922-2946,4275-4323` / `e2e/tests/integrity.spec.ts:653` / d3-OPS / 中。
  検索2要素（TITLE OR DESCRIPTION / TAG）とアップロード3要素（TITLE / DESCRIPTION / FANTASY, SCIFI）が未付与。
  周辺 label は lang=en 済み。新規 test を作らず既存 a11y ケース内へアサーション追加（E2E69件維持）。
  **REASON textarea は対象外**: 自由入力への lang 付与を意図的に拒否した過去決定（`todo.md:966`、
  `e2e/tests/integrity.spec.ts:657` の否定 assertion）を維持する。TARGET CID input は付与済み。
- [ ] **E2E 失敗時 `error-context` のログ出力をサニタイズ** — 根拠 `e2e/ci-e2e.sh:599-600` /
  `e2e/global-setup.ts:24-27` / d1-CI / 中。global-setup は sanitizeForLog を通すが、こちらは
  `head -c 20000` で無サニタイズ。フォーム入力の機微値が CI ログへ残る可能性。制御文字除去と長さ制限、
  またはアーカイブのみへ残す対応を選択。

- [x] **LOG OUTのrefresh Cookie失効を修正** — 2026-11-22 実装済み（`credentials: Include`）。E2Eはlocalhost/127.0.0.1別ホストのためCookie送信は未検証、同一サイト構成で検証可能な旨を記録。
- [x] **未適用マイグレーションのカーソルを閉じてからBEGIN** — 根拠 `server/src/migration.rs:283` / review R2-ER / high。
- [x] **auth_verify失効閾値削除をDB正本先行へ** — 根拠 `server/src/lib.rs:2936` / review R2-ER / high。
 メモリ先行だとDB失敗時に再起動前後で判定が分岐する。
- [x] **空migrationsディレクトリを拒否** — 根拠 `server/src/migration.rs:146` / review R2-ER / 中。
- [x] **DATABASE_TOKEN非UTF-8をEnvValue分類へ** — 根拠 `server/src/lib.rs:1334` / review R2-ER / 中。
- [x] **bind_walletをtx内でstatus再確認** — 根拠 `server/src/payments.rs:579` / review R2-ER / 中。
- [x] **6 CLIのargvパーサを共通化** — 根拠 `server/src/bin/*` / review R1-AR / 中。
- [x] **cargo deny bansを実効ゲート化** — 根拠 `deny.toml:74` / review R1-AR+R3-TQ / 中。warn+ワイルドカードskipで実質無効。
- [x] **APIオリジンの平文HTTPを本番fail-closed化** — 根拠 `client/src/lib.rs:39` / review R3-AU / 中。
- [x] **Back-Channel Logoutトークンにiat/nbf新鮮性検証** — 根拠 `server/src/oidc.rs:861` / review R3-AU / 中。再送で後続セッションを失効させない。
- [x] **IPFSゲートウェイのhttpを本番拒否** — 根拠 `server/src/lib.rs:1818` / review R3-AU / 低。
- [x] **gpg実暗号化テストの黙スキップを防止** — 根拠 `scripts/test-backup-rotate.sh:690` / discovery R3-TQ / 中。
- [x] **CIクロスブラウザ選定を導入前に修正** — 根拠 `e2e/ci-e2e.sh:315` / discovery R3-TQ / 中。検出がinstall前に走りchromiumへ自己完結フォールバック。
- [x] **依存監査の定期実行とnpm audit** — 根拠 `.github/workflows/ci.yml:10` / discovery R3-TQ / 中。
- [x] **deny.toml先頭コメントを4ゲート実態へ** — 根拠 `deny.toml:1` / review R1-AR / 低。
- [x] **todo.md doctor件数43→53** — 根拠 `todo.md:22` / review R1-AR / 低。
- [x] **OPERATIONAL_POLICYのALLOW_MOCK_AUTH改行損壊を修正** — 根拠 `docs/OPERATIONAL_POLICY.md:20` / review R1-AR / 低。
- [x] **ADR-0001へStatus/Accepted表示を付与** — 根拠 `docs/adr/index.md:3` / review R4 / 低。
- [x] **SC2016除外を行単位へ縮小** — 根拠 `.github/workflows/ci.yml:54` / review R4 / 低。
- [x] **wasm-bindgen-test未使用依存を整理** — 根拠 `client/Cargo.toml:41` / review R1-AR / 低。
- [x] **Runbook/TASK_INVENTORYのmigration件数を履歴明示** — 根拠 `docs/BACKUP_RESTORE_RUNBOOK.md:459` / discovery R5-VU / 低。
- [x] **E2Eエラーパスの行番号コメントをシンボル参照へ** — 根拠 `e2e/tests/error-paths.spec.ts:8` / discovery R5-VU / 低。
- [x] **aria-live件数をエラー時にゲート** — 根拠 `client/src/lib.rs:2168` / discovery R5-VU / 中。
- [x] **ファイル選択のタブ停止を1つへ** — 根拠 `client/src/lib.rs:3086` / discovery R5-VU / 中。
- [x] **warn_history_update_onceをdev-consoleゲートへ** — 根拠 `client/src/lib.rs:1502` / discovery R5-VU / 中。
- [x] **エラー文言の日英混在を統一方針化** — 根拠 `client/src/lib.rs:2328` / discovery R5-VU / 中。

- [x] **AGE_* 非UTF-8をfail-closed化（env分類器へ統一）**
  — 根拠 `common/src/age.rs:110` / `server/src/bin/doctor.rs:440` / review R1-AR+R2-ER / high。
  std::env::var(key).ok() が NotUnicode を None 化し明示設定必須・信頼属性必須を解除し得る。
- [x] **ALLOWED_ORIGINSを本番起動ゲートへ**
  — 根拠 `docs/OPERATIONAL_POLICY.md:333` / `server/src/lib.rs:1268` / review R1-AR / high。
  doctor は必須とするが run() の config_errors に無く、未設定でも起動して CORS/refresh が全拒否になる。
- [x] **本番UIのモック認証表示を整備** — 根拠 `client/src/lib.rs:1774` / `README.md:22` / discovery R5-VU / high。
  「CONNECT WITH JPKI」と表示しつつ mock_token を送信。501時に「本番認証は未実装」文言へ。
- [x] **shfmt -d を実効ゲートへ** — 根拠 `.github/workflows/ci.yml:57` / review R4-OPS / high。
  差分があっても終了コード0で書式ゲートが無効。shfmt -l の出力非空を失敗にする。
- [x] **AUDIT_EXPECT_ROOTの更新ライフサイクルを定義** — 根拠 `docs/BACKUP_RESTORE_RUNBOOK.md:75` / discovery R5-VU / high。
  監査ログ追加以後の root 再取得・世代保存・リストア時選択の手順が無く毎日のバックアップが失敗し得る。
- [x] **prepare-distribution.shの出力先検証を回帰テストへ** — 根拠 `scripts/test-prepare-distribution.sh` / discovery R3-TQ / high。
  '..'成分・repo_root置換・jq/cargo欠落・INT/TERMrollback・旧成果物削除失敗が未検証。

- [x] **リモートDBでJWT失効がメモリに閉じ込められる問題を是正** — 根拠 `server/src/lib.rs` AuthClaims抽出器 / review R1-AR / 重大度 high。
  revoked_sessions/revoked_subs_before がプロセス内のみで、複数インスタンス構成では logout/BAN が他インスタンスへ波及しない。
  DB照会または単一インスタンス強制でfail-closedにする。
- [x] **instance lock読取失敗のfail-closed化** — 根拠 `server/src/lib.rs` acquire_instance_lock / review R2-DI / 重大度 high。
  read_to_stringのErrを空内容として扱い有効ロックを奪取し得る。最初の読取を?伝播し再読込も失敗時bailする。
- [x] **deny のRUSTSEC ignoreを本番リモートDB構成ですり抜けないように** — 根拠 `deny.toml:48` / review R3-DE / 重大度 high。
  h2/rustls系ignoreの理由が「リモートDB接続時のみ」なのに本番推奨構成そのものが到達経路を持つ。
  構成別denyプロファイルまたはリモートDB検出ゲート、あるいは依存更新。
- [x] **アップロード/通報失敗をrole=alertで告知**
  — 根拠 `client/src/lib.rs` upload-status / `docs/OPERATIONAL_POLICY.md:202` / discovery R5-VU / 重大度 high。
  成功はrole=statusのまま、失敗時のみrole=alert専用領域へ。E2E既存2件内へアサーション、69件維持。
- [x] **maxlengthをUTF-8バイト基準へ**
  — 根拠 `client/src/lib.rs` REPORT_REASON_MAX_LEN 等 / `server/src/lib.rs` validate_content_metadata / discovery R5-VU
    重大度 high。
  ブラウザmaxlengthはUTF-16 code unitsでサーバはUTF-8バイト。日本語67文字超で400になる。
  TextEncoderでバイト数ゲートするかサーバをUnicode文字数へ。E2E既存2件内へ日本語ケース、69件維持。
- [x] **定期バックアップとinstance.lockの衝突を解消**
  — 根拠 `deploy/openillustration-backup.timer` / `scripts/backup-rotate.sh` / review R5-DR / 重大度 high。
  常時稼働環境では03:17の実行が必ず失敗する。停止→backup→起動のオーケストレーションまたはオンライン快照方式へ。
- [x] **検証済み年齢属性の user_hash を signed_subject 由来へ変更**
  — 根拠 `server/src/lib.rs` auth_verify (verified_age 分岐) / review R3-AU / 重大度 high。
  verified_claims 受理時に `sha256(birthdate:country)` を user_hash としており、同一生年月日・居住国の
  ユーザーが subject 衝突する。実証明書接続時に本番の主体分離が崩れるため、署名済み subject を
  主体識別子とし、birthdate/country は年齢判定専用に留める。
- [x] **非 UTF-8 環境変数を fail-closed 起動拒否へ**
  — 根拠 `server/src/lib.rs` bool_env_at_startup / `server/src/oidc.rs` validate_oidc_config_with / review R2-ER
    重大度 high。
  `std::env::var` の Err を全て「未設定」として飲み込み、NotUnicode が起動拒否をすり抜ける。
  `var_os` で None と非 UTF-8 を区別し、doctor/per-request 読込も同じ lookup 契約へ統一する（値は非エコー）。
- [x] **DATABASE_URL のサーバー既定をfail-closed化しdoctor診断を追加**
  — 根拠 `server/src/lib.rs` run() / `server/src/bin/doctor.rs` production / review R1-CF / 重大度 high。
  CLI3本は未設定起動拒否なのにサーバーは `file:local.db` へ暗黙フォールバックし、doctor も診断しない。
  本番相当では未設定起動拒否、または既定値使用を production カテゴリへ警告追加。
- [x] **cron 配布テンプレートの MAILTO をプレースホルダ化** — 根拠 `deploy/openillustration-backup.cron:5` / review R4-DR / 重大度 high。
  `admin@example.com` が残っており、そのまま導入するとバックアップ失敗通知が届かない。
  `__SET_ME__` 等へ変更し、Runbook に差し替え手順と ALERT_CMD 必須化を追記。
- [x] **JWT 期限切れ (401) の自動 refresh を有効化（基盤は実装済み・既定無効）**
  2026-11-22: 共有トークン signal・api_fetch/api_fetch_request（再試行・単一フライト）・
  CORS allow_credentials を実装済み。当初 `ENABLE_AUTO_REFRESH=false` で段階導入していたが、
  呼び出し側のエラー表示を refresh 非依存へ移行し、2026-11-22 に `true` へ反転済み
  （現行コード・TEST_SPECIFICATION と整合）。履歴として記録する。
  — 根拠 `client/src/lib.rs` fetch 系ハンドラ群 / `docs/UNKNOWN_TASKS_INVESTIGATION.md` / discovery R5-VU / 重大度 high。
  `/auth/refresh` がクライアントに存在せず、期限切れ後は全ビューが固定エラーで固まる。
  共通 fetch ラッパーで401を1回 refresh 再試行する基盤を追加。失敗時は元の401を返し
  各ビューの固定文言で案内する契約（有効化時に画面遷移の要否を再設計）。E2E69件維持。

P0（本番公開前に解消すべきセキュリティ／データ完全性）:

- [x] **JPKI 証明書の暗号学的自己署名検証を追加（DN 迂回の遮断）** — 根拠 `server/src/jpki.rs:98-108` / R3-AU02 / 重大度 high。
  2026-11-21 対応: `x509-parser` の `verify` feature を有効化し `cert.verify_signature(None).is_ok()` を
  DN 比較と OR で判定。issuer 名を変えた同一鍵署名リーフを拒否する回帰テストを追加。
  信頼アンカー照合・チェーン構築・OCSP/CRL は外部要因（ADR-0002）のため未実装のまま。
- [x] **[完了:DEC-01 adapter 配線]** **auth_verify へ年齢属性の署名済み入力と共通ゲートを結線**
  — 根拠 `server/src/lib.rs:2376-2384,4416-4444` / R3-AU03 / 重大度 high。
  クライアント送信の `birth_date`/`country_code` を生のまま判定しており改ざんで閾値を回避できる。
  検証済みクレーム由来のみ受け付け、JPKI 経路でも `ensure_age_policy_configured` を呼ぶ（DEC-01 の入力経路確定と simultaneous）。
- [x] **リフレッシュトークンの BAN 判定順序は現状維持（対応不要と裁定）** — 根拠 `server/src/oidc.rs:1127-1175` / R2-ER01 / 重大度 high。
  2026-11-21 吟味の結果却下: BAN 判定を消費前に移動する実装を試したが、実環境の `ban_user()` は
  `revoked_subs` 記録＋未使用トークン消費を先に行うため refresh 側の BAN 判定には到達せず、
  既存の 401（再利用検知／失効 sub）が fail-closed に働く。BAN ユーザーは延長できず、
  DB 一時障害時も `ensure_user_not_banned` の Err が UPDATE 前に伝播する点も R4 が確認。
  既存の BAN 失効テスト期待値（トークン消費）と整合させるため差分は差し戻し。
- [x] **ban_user / backchannel_logout の失効を DB コミット先行へ統一** — 根拠
  `server/src/lib.rs:3496-3522` / `server/src/oidc.rs:1235-1261` / R2-ER02〜03 / 重大度 high。
  2026-11-21 対応: ban_user は revoked_subs UPSERT を users 更新と同じ tx へ移動し、
  backchannel_logout の sub 分岐は DB UPSERT を refresh 消費・メモリ更新より前にコミット。
  revoke_session（DB先・メモリ後）は既に安全なため無変更。単一tx化は write_lock 自己
  デッドロック回避のため見送り、再起動窓の回帰2テストを追加。
- [x] **監査スナップショットのマスク判定を完全一致へ** — 根拠 `common/src/lib.rs:400-415` / R2-IV04 / 重大度 high。
  2026-11-21 対応: `reason_is_masked` を `^\[redacted:\d+ bytes\]$` の正規形完全一致へ変更（空文字は維持）。
  平文が `[redacted:` で始まるだけでマスク済みと誤判定される経路を塞ぎ、回帰テスト5件を追加。
  `mask_reason` の出力形式と verify_chain / sign_audit_snapshot の契約は不変。
- [x] **[完了:AGE 設定充足導出]** **AGE_POLICY_CONFIGURED を実際の設定充足から導出**
  — 根拠 `common/src/age.rs:63,163,334` / R1-CF03 / 重大度 high。
  手動フラグ 1 だけで既定値（21歳・target_regions 空）のまま `AGE_REQUIRE_EXPLICIT_CONFIGURATION` を通過できる。
  2026-11-21 部分対応: doctor の age_policy カテゴリへフラグ単独＋既定値の固定警告を追加（check23不変）。
  フラグを充足結果へ導出すると /policy/age の公開値とゲート契約が変わるため後方互換のため見送り、未着手を維持。
- [x] **[完了:DATABASE_URL 未設定時起動拒否]** **DATABASE_URL の既定値を CLI と deploy 設定例で統一** — 根拠 `server/src/bin/backup_db.rs:202` /
  `deploy/openillustration-backup.cron:20` / R1-CF01 / 重大度 high。
  CLI 既定 `file:local.db` と deploy の `/var/lib/openillustration/local.db` が別 DB を指し、
  2026-11-21 部分対応: CLI コメントと OPERATIONAL_POLICY へ差異と明示設定の案内を追記（既定値は後方互換のため不変）。
  既定値の統一と doctor 診断対象への追加は未着手を維持。
- [x] **README の --database-token 拒否を実契約へ修正** — 根拠 `README.md:111-117` / R3-FG03 / 重大度 high。
  2026-11-21 対応: 6 運用 CLI（backup_db / restore_db / sign_audit_export / verify_audit_log /
  verify_audit_export / verify_backup）が拒否し doctor は別契約である旨を明記。各 CLI の
  DATABASE_TOKEN 利用有無（3 CLI のみ環境変数を使用）も記載。
- [x] **投票ボタンを「REJECT (VOTE)」へ変更** — 根拠 `client/src/lib.rs:2615` /
  `e2e/tests/moderation.spec.ts:73` / R1-UX02 / 重大度 high。
  2026-11-21 対応: ADR-0004 の「7日後確定・自動BANなし」に合わせラベルと E2E アサーションを更新。
  E2E 件数69件は不変。

- [x] 年齢ゲートの OIDC バイパスを遮断（R1-17、2026-11-18 未コミット対応）: callback / refresh が
  共通ゲート `ensure_age_policy_configured` を state / Cookie の消費前に呼び、
  `TrustedAttributeRequired` と `ConfigurationRequired`（実効値から導出した
  `configuration_satisfied()` が false）を 403 にする。
  AGE-03 のサーバー側テスト1件（AGE-02 の旧ゲートは 2026-11-17 対応済み）
- [x] 年齢判定の基準日を `TZ` ローカル日付へ（2026-11-18 対応済み・未コミット、AGE-04）:
  `validate_age` が `TZ` を読み、`Asia/Tokyo`（UTC+9）/`Etc/GMT±N`（POSIX 符号反転）を解釈、
  未設定・未対応名は UTC へフォールバック。JST 深夜境界（`2003-01-02` 生まれが JST で21歳・UTC で20歳）
  を含むサーバー側テスト2件
- [x] 信頼できる年齢属性の実入力経路（外部 OP/JPKI のクレーム仕様確定後: DEC-01）
- [x] 通報中・却下コンテンツの直接 CID 取得を 404 化（R2-09、2026-11-17 対応済み）
- [x] refresh Cookie の `Path` を `/auth` へ広げ、logout 時のファミリ失効を有効化（R1-18、2026-11-17 対応済み）
- [x] ウォレット bind を DB に記録し verify の必須条件にする（R1-24、2026-11-17 対応済み）
- [x] 本番起動時に OIDC 必須設定と `PINATA_JWT` を検査し fail-closed 化（R4-01 / R4-04、2026-11-17 対応済み）
- [x] アップロード UI の file パートへ MIME を設定（R1-09、2026-11-17 対応済み）
- [x] Tailwind をビルド時 CSS 化し、外部 CDN/フォント依存と無 SRI を解消（R1-10、2026-11-17 対応済み）

### 優先度: 中

- [ ] **シェル静的ゲートをサブディレクトリへ再帰化** — 根拠 `.github/workflows/ci.yml:181-187` / d1-CI / 中。
  `scripts/*.sh e2e/*.sh` の glob 固定のため、将来 `scripts/lib/*.sh` 等を追加すると検査をすり抜ける。
  `find scripts e2e -type f -name '*.sh' -print0` ＋ `xargs -0` または `shfmt -l scripts e2e` へ変更。
- [ ] **CI ツールキャッシュを実効化** — 根拠 `.github/workflows/ci.yml:53-60,155-167` / `e2e/ci-e2e.sh:227-241` /
  d1-CI / 中。actions/cache 未接続で `cache_hit` は常に 0、毎回コールドインストール。上流の
  `cache-directories` 入力または actions/cache で version+checksum キー永続化（上流変更は承認が必要）。
- [ ] **pre-commit へ静的ゲートを追加** — 根拠 `.pre-commit-config.yaml:4-9` / `.github/workflows/ci.yml:148,154,184-185` /
  d1-CI / 中。現在は Betterleaks のみで markdownlint / doc-numbers / shellcheck / shfmt がコミット前に走らない。
  新規フック追加は仕様変更のため事前合意が必要。
- [ ] **Playwright CI リトライ成功を可視化** — 根拠 `e2e/playwright.config.ts:86` / `scripts/test-doc-numbers.sh:39-46` /
  d1-CI / 中。`retries: 2` で 1〜2 回目失敗が 3 回目成功なら green になりフレーキーが隠れる。
  `::warning::` アノテーションまたはフレーキー率閾値ゲートを追加（方針判断を含む）。
- [x] **AUDIT_EXPECT_ROOT の形式記述を64桁 hex へ統一** — 2026-11-28 対応済み。
  根拠 `docs/DETAILED_DESIGN.md:706-708` / `docs/OPERATIONAL_POLICY.md:639` /
  `server/src/lib.rs:1709-1717` / d2-FG / 低。64桁固定・大小文字混在可・前後空白不可を明記。
  検証: doc-numbers OK / CI run 46139120712 green。
- [x] **設計書の /metrics「8種」を実一覧へ更新** — 2026-11-28 対応済み。
  根拠 `docs/DETAILED_DESIGN.md:32` / `server/src/lib.rs:601-642,697-702` / d2-FG / 低。
  固定数を削除し、完全一覧は `server/src/lib.rs` の HELP/TYPE 定義参照へ統一。
  検証: doc-numbers OK / CI run 46139120712 green。
- [x] **verify_backup のトークン契約を設計書から是正** — 2026-11-28 対応済み。
  根拠 `docs/DETAILED_DESIGN.md:735-738` / `server/src/bin/verify_backup.rs:12-19` /
  `README.md:192-197` / d2-FG / 低。DB 非接続・トークン不使用、`--database-token` は拒否のみへ更新。
  検証: markdownlint 0 issues / CI run 46139120712 green。
- [ ] **LOG_FORMAT=json の必須化と Runbook/unit への設定例** — 根拠 `docs/KEY_ROTATION_RUNBOOK.md:129-130` /
  `server/src/lib.rs:1280-1281` / `server/src/bin/doctor.rs:265-271` / `deploy/openillustration.service:25-30` /
  d3-OPS / 中。未設定は人間向け text で、Runbook が前提とする構造化証跡が成立しない。
- [ ] **バックアップ鮮度チェックへ `.last-success` 内容検証を追加** — 根拠 `docs/BACKUP_RESTORE_RUNBOOK.md:53-58` /
  `deploy/openillustration-backup.cron:24-37` / d3-OPS / 中。cron 例は mtime のみで、UTC RFC3339 値と
  世代 stamp の照合が無い。壊れた/旧世代の stamp を当日成功と誤判定し得る。
- [ ] **署名鍵漏えい時の sub 失効手順を実行可能化** — 根拠 `docs/KEY_ROTATION_RUNBOOK.md:103-105` /
  `docs/HANDOFF.md:351` / `server/src/lib.rs:5619-5622` / d3-OPS / 中。書き込み経路は BAN/back-channel のみで
  任意 sub を失効させる CLI が無い。SQL 例（unix 秒・前進のみ UPSERT）または専用 CLI を追加。

- [x] **投票一覧取得失敗時に古い通報を表示し投票ボタンを有効にしない** — 根拠 `client/src/lib.rs:3529` / discovery R5-VU / 中。
- [x] **監査タイムラインを再オープン時に再取得** — 根拠 `client/src/lib.rs:2597` / discovery R5-VU / 中。
- [x] **アップロード送信中のファイル差し替えを防止** — 根拠 `client/src/lib.rs:3056` / discovery R5-VU / 中。
- [x] **TOCアンカー後のgoBackで直前viewへ戻る** — 根拠 `client/src/lib.rs:1686` / discovery R5-VU / 中。
- [x] **logout API失敗をrole=alertで通知** — 根拠 `client/src/lib.rs:1753` / discovery R5-VU / 中。
- [x] **集計GENERATED_ATをformat_local_datetimeで整形** — 根拠 `client/src/lib.rs:736` / discovery R5-VU / 低。
- [x] **export object URL revokeを保存開始に結び付ける** — 根拠 `client/src/lib.rs:1514` / discovery R5-VU / 低。
- [x] **exportボタンのaria-labelをbusy状態へ同期** — 根拠 `client/src/lib.rs:2395` / discovery R5-VU / 低。
- [x] **READMEへCI E2Eゲートを追記** — 根拠 `README.md:76` / discovery R5-VU / 低。
- [x] **CONTENT-01 10MiBちょうどの受理テスト** — 根拠 `server/src/tests.rs:4106` / discovery R3-TQ / 中。
- [x] **CONTENT-06/MOD-08 送信前ゲートHTTP0本のE2E検証** — 根拠 `e2e/tests/upload.spec.ts` / discovery R3-TQ / 中。
- [x] **/auth/verify 501→固定文言のE2E検証** — 根拠 `e2e/tests/auth.spec.ts` / discovery R3-TQ / 中。
- [x] **tokio-test未使用依存を削除** — 根拠 `server/Cargo.toml:51` / discovery R3-TQ / 低。
- [x] **finalizer部分コミットのprocessedメトリクス過小計上を是正** — 根拠 `server/src/lib.rs:2099` / review R2-ER / 中。
- [x] **readiness 503をgraceful shutdown開始前に設定** — 根拠 `server/src/lib.rs:1692` / review R2-ER / 中。
- [x] **JWT/IPFS/決済のEnvValue取りこぼしを解消** — 根拠 `server/src/lib.rs:1505` / review R2-ER / 中。
- [x] **RSA検証鍵のkidと公開鍵の整合を検証** — 根拠 `server/src/jwt.rs:104` / review R2-ER / 低。
- [x] **UNIQUE違反判定のメッセージ文字列依存を排除** — 根拠 `server/src/payments.rs:672` / review R2-ER / 低。
- [x] **auth.spec.ts refreshモックをVerifyResponse契約へ** — 根拠 `e2e/tests/auth.spec.ts:84` / review R1-AR / 低（前ラウンド対応済み・完了扱いで記録）。
- [x] **doctor OIDC_COOKIE_SECURE警告文からsession Cookie言及を削除** — 根拠 `server/src/bin/doctor.rs:414` / review R1-AR / 低。
- [x] **E2E失敗側refreshモックを共有ヘルパへ** — 根拠 `e2e/tests/*.spec.ts` / review R1-AR / 低。

- [x] **auth_verifyのBANチェックを原子的化** — 根拠 `server/src/lib.rs:3015` / review R2-ER / 中。
  BANチェックとiat採番が別時点で、同時BANを新規JWTがすり抜ける。
- [x] **CI shellcheck契約記述を統一** — 根拠 `.github/workflows/ci.yml:65` / review R4 / 中。
- [x] **REVIEW_REPORTへ2026-11-22レビュー履歴を追記** — 根拠 `docs/REVIEW_REPORT.md:580` / review R4 / 中。
- [x] **バックアップ失敗通知の実設定手順を必須化** — 根拠 `docs/BACKUP_RESTORE_RUNBOOK.md:490` / review R4 / 中。
- [x] **TRUSTED_PROXY_CIDRSをread_env分類へ** — 根拠 `server/src/network.rs:98` / review R1-AR / 低。値エコーも廃止。
- [x] **TZをread_env単一情報源化** — 根拠 `server/src/lib.rs:2921` / review R1-AR / 低。
- [x] **真偽値env→Result変換をcommonへ集約** — 根拠 `common/src/env.rs` / review R1-AR / 低。3箇所の重複。
- [x] **監査reasons_maskedの不変条件を検証側でも強制** — 根拠 `common/src/lib.rs:677` / review R2-ER / 低。
- [x] **sign_audit_exportをatomic publishへ** — 根拠 `server/src/bin/sign_audit_export.rs:137` / review R2-ER / 低。
- [x] **client/jxl.rsの3テストをdoc-numbers照合へ** — 根拠 `scripts/test-doc-numbers.sh:579` / discovery R3-TQ / 中。
- [x] **E2E test()抽出をコメント除外へ堅牢化** — 根拠 `scripts/test-doc-numbers.sh:30` / discovery R3-TQ / 低。
- [x] **UNKNOWN_TASKS R1-05の古い根拠を更新** — 根拠 `docs/UNKNOWN_TASKS_INVESTIGATION.md:57` / review R4 / 低（対応済み・完了扱いで記録）。
- [x] **client/Cargo.tomlのuuidコメント訂正** — 根拠 `client/Cargo.toml:35` / review R1-AR / 低（対応済み・完了扱いで記録）。

- [x] **リフレッシュトークン回転をアトミック化** — 根拠 `server/src/oidc.rs:1384` / review R2-ER / 中。
  消費コミット後にbanチェック・発行が失敗すると旧トークン消費済み・新規未発行でファミリ失効する。
- [x] **OIDC_MAX_AUTH_AGE_SECSに上限を設定** — 根拠 `server/src/oidc.rs:42` / review R2-ER / 中。
  u64::MAX等が受理されauth_time検証が実質無効化されるfail-open。
- [x] **verify_order MISMATCH更新のCAS影響件数 checking** — 根拠 `server/src/payments.rs:736` / review R2-ER / 中。
- [x] **doctor FK検査の未設定/非UTF-8時スキップ** — 根拠 `server/src/lib.rs:1194` / review R1-AR+R2-ER / 中。
  file:local.dbへフォールバックし無関係DBを「production」として報告する。
- [x] **PINATA判定を真の単一情報源へ** — 根拠 `server/src/lib.rs:980` / review R1-AR / 中。
  production_config_errorsとpinata_jwt_production_likeが同一比較を再実装している。
- [x] **instance.lock/resolve_database_url判定をcommonへ集約** — 根拠 `server/src/bin/backup_db.rs:118` / review R1-AR / 中。
  3CLIで約40行ずつ複製されfail-closed判定がdriftし得る。
- [x] **session Cookie未使用の露出を解消** — 根拠 `server/src/oidc.rs:1284` / review R3-AU / 中。
  Path=/ SameSite=Laxで全リクエストに送られ logout時も削除されない。
- [x] **/metrics/client-eventsのcount改ざん防止** — 根拠 `server/src/lib.rs:429` / review R3-AU / 中。
  匿名でcount=1000まで加算できメトリクスを押し上げられる。
- [x] **通報失敗時に進捗文言をクリア** — 根拠 `client/src/lib.rs:3525` / discovery R5-VU / 中。
- [x] **小説本文の不正UTF-8をDECODE FAILEDへ** — 根拠 `client/src/lib.rs:2514` / discovery R5-VU / 中。
- [x] **/content 401に再ログイン導線を追加** — 根拠 `client/src/lib.rs:2000` / discovery R5-VU / 中。
- [x] **公開集計の解析失敗をStatsFailure::Parseへ** — 根拠 `client/src/lib.rs:3414` / discovery R5-VU / 低。
- [x] **暗号化バックアップの復元パスを統一** — 根拠 `docs/BACKUP_RESTORE_RUNBOOK.md:155` / discovery R5-VU / 中。
- [x] **cron版にオーケストレーション完成例を同梱** — 根拠 `deploy/openillustration-backup.cron:24` / discovery R5-VU / 中。
- [x] **SC2034除外を関数単位へ限定** — 根拠 `.github/workflows/ci.yml:54` / review R4-OPS / 低。
- [x] **README/REVIEW_REPORTのADR状態記述を是正** — 根拠 `README.md:26` / `docs/REVIEW_REPORT.md:507` / discovery+review / 低。
- [x] **旧プロジェクト名とconsole.logを整理** — 根拠 `server/src/lib.rs:1` / `client/src/lib.rs:2233` / review+discovery / 低。
- [x] **lang=jaと英語ラベルの不一致を解消** — 根拠 `client/index.html:2` / discovery R5-VU / 低。
- [x] **全文検索/sha3保留/iss-aud要件を棚卸しへ追記**
  — 根拠 `docs/DETAILED_DESIGN.md:587` / `docs/HANDOFF.md:341` / `todo.md:872` / discovery / 低。
- [x] **request_idと4xx本文のオラクルを仕様へ** — 根拠 `docs/TEST_SPECIFICATION.md` / discovery R3-TQ / 低。

- [x] **AUDIT_EXPECT_ROOTをサーバ起動ゲートへ**
  — 根拠 `server/src/bin/doctor.rs` / `server/src/lib.rs` production_config_errors / review R1-CF / 中。
  doctor --strict独自必須で起動は未設定のまま通る。hex検証をproduction_config_errorsへ追加するか「推奨」へ格下げ。
- [x] **全bool_env検証をDB接触前に集約** — 根拠 `server/src/lib.rs:1277` JWT_REQUIRE_KID / review R2-ER / 中。
  JWT_REQUIRE_KIDだけがmigrate/lock/FK検査後に検証され、不正値で部分適用状態を残す。
- [x] **公開集計のSELECTを読み取りトランザクション化** — 根拠 `server/src/lib.rs` public_mod_stats / review R2-DI / 中。
  3クエリが別トランザクションで並行書き込みとスナップショット不一貫。me_exportと境界を統一。
- [x] **TZ判定・PINATA_JWT分類の単一情報源化**
  — 根拠 `server/src/bin/doctor.rs` policy_fixed_offset再実装 / `server/src/lib.rs` production_config_errors / review R1-CF
    中。
- [x] **/auth/refreshのOrigin検証とnullオリジン拒否**
  — 根拠 `server/src/oidc.rs` refresh / `server/src/lib.rs` is_origin_shape / review R3-AU / 中。
  credentialed CORSと組み合わせ別オリジンからJWT再発行の余地。Sec-Fetch-Site/Origin照合、null明示拒否。
- [x] **XFFデコード不能ヘッダのfail-closed化とsafety copy権限**
  — 根拠 `server/src/network.rs` forwarded_client_ip / `server/src/bin/restore_db.rs` / review R2-ER + R5-VU / 中。
- [x] **systemd/cronバックアップの排他と通知経路**
  — 根拠 `docs/BACKUP_RESTORE_RUNBOOK.md` / `deploy/openillustration-backup.service` / review R5-VU + R5-DR / 中。
- [x] **sha256便宜crate削除とwasm-bindgen-test整理** — 根拠 `server/Cargo.toml:29` / `client/Cargo.toml` / discovery R4-DP / 中。
  sha2+hexへ置換し重複バージョンskipを外す。未使用のwasm-bindgen-testは削除または実ゲート追加。
- [x] **doc-numbersへクライアント単体テスト名とJPKI件数照合を追加** — 根拠 `scripts/test-doc-numbers.sh` / discovery R4-DP / 中。
- [x] **CIへシェル静的ゲート(bash -n/shellcheck/shfmt)を追加** — 根拠 `.github/workflows/ci.yml:47` / review R5-CI / 中。
- [x] **脆弱性受容件数11/12不一致とADR状態記述を是正**
  — 根拠 `docs/SECURITY_ADVISORIES.md:22` / `docs/DOCUMENT_STATUS.md:39` / `README.md:26` / review R5-DC + discovery R5
    中。
- [x] **/mod/reports と finalize へ運用者認可を追加** — 根拠 `server/src/lib.rs` list_reports / finalize_report / review R3-AU / 中。
  任意の認証済みユーザーが通報キュー閲覧と確定を実行でき、運用判断を代行できる。
  `require_moderation_operator` を ban_user と同じ位置で呼ぶ（スケジューラ専用なら別トークン分離）。
- [x] **doctor が OIDC 空値ハードエラーを警告へ流す** — 根拠 `server/src/bin/doctor.rs` oidc_* カテゴリ / review R2-ER / 中。
  hard_errors のうち OIDC_EMPTY_VALUE_ERROR 等が警告化されず、起動は拒否されるのに --strict が exit 0 になる。
- [x] **URL 同期の履歴失敗・冪等性を堅牢化** — 根拠 `client/src/lib.rs` navigate() / current_content_query() / review R2-DI / 中。
  履歴 API の Result を破棄し set_view を先に行うため URL と画面が不整合になり得る。
  成功後に set_view、popstate ガード、生 search の双方向一致比較で正規化へ。
- [x] **ADR-0008 段階2 (公開集計ルート) を実装** — 根拠 `docs/adr/ADR-0008...` / `server/src/lib.rs` ルート表 / discovery R1-FG / 中。
  Status Accepted の公開範囲（件数・月次分布・generated_at、機微除外）が未実装。
  未認証401・認証済み200・機微キー非含有をサーバー/E2E で固定（69件維持）。
- [x] **外部キー孤立行の fail-closed 方針を決定** — 根拠 `server/src/lib.rs` find_foreign_key_violations / discovery R1-OPS / 中。
  warn のみで起動継続。本番相当でエラー化するか現状維持を裁定し、コードコメントと運用方針へ明記。
- [x] **Runbook のテスト数と export E2E 記述を実測へ**
  — 根拠 `docs/BACKUP_RESTORE_RUNBOOK.md`, `docs/AUDIT_EXPORT_RUNBOOK.md`, `docs/TEST_SPECIFICATION.md` / review R5-DC
    中。
  verify_backup 17→19、verify_audit_export 17→20、export E2E「2/2 pass」→3件。doc-numbers 照合対象外。
- [x] **CI の deny ゲートへ bans/sources を追加**
  — 根拠 `.github/workflows/ci.yml:40-42`, `deny.toml` / review R3-DE + discovery R4-DP / 中。
  licenses/advisories のみで重複バージョン・未知レジストリを検出できていない。
- [x] **E2E ブラウザフォールバックを可視化** — 根拠 `e2e/ci-e2e.sh` 選択ロジック / discovery R4-OPS / 中。
  firefox/webkit 不可時の chromium フォールバックが stderr 警告のみで、1ブラウザ green が見えない。
  ::warning:: アノテーションとジョブサマリへ選択プロジェクトを出力。
- [x] **性能/互換ゲート PERF-01/COMPAT-01/COMPAT-02 の測定条件を確定** — 根拠 `docs/TEST_SPECIFICATION.md:159-161` / discovery R4 / 中。
  閾値・環境未決定のまま名目ゲート。E2E69件を増やさず既存 spec 内へ計測を統合。
- [x] **doc-numbers の照合対象を拡張** — 根拠 `scripts/test-doc-numbers.sh` / review R1-CF + discovery R4-OPS / 中。
  Runbook・todo.md・CLI (Test_SPEC/DETAILED_DESIGN 以外) とクライアント単体テスト名が対象外。
  E2E カウントの `^  test(` インデント依存も `test(` 全般＋describe 除外へ。

P1（本番運用の健全性）:

- [x] **logout の refresh Cookie 削除を OidcConfig.cookie_secure に統一** — 根拠 `server/src/oidc.rs:133-144` / R1-AP06 / 中。
  2026-11-21 対応: `delete_refresh_cookie(secure)` を追加し、発行側と同じ `config.cookie_secure`
  （OIDC 未構成時は fail-closed で true）を共有。env 直接再読込を削除、回帰2テストを追加。
- [x] **全フラグの真偽値解釈を共通 parse_bool_env へ統一** — 根拠 `common/src/age.rs:212-221` /
  `server/src/lib.rs:1424-1428` / `server/src/bin/doctor.rs:157` / R1-AR03+R1-CF05 / 中。
  AGE_* は未定義値を起動拒否する一方 JWT_REQUIRE_KID / OIDC_COOKIE_SECURE / ALLOW_IPV4_LOCALHOST は「0/false 以外」を真とし、
  doctor は pub ヘルパを使わず再実装。不正値は fail-closed、doctor とランタイムで同一関数を呼ぶ。
- [x] **get_content の chunk() エラーでもゲートウェイフェイルオーバー** — 根拠 `server/src/lib.rs:2783-2806` / R2-ER05 / 中。
  2026-11-21 対応: chunk() エラーを `describe_reqwest_error` で分類記録し次のゲートウェイへ進む。
  全失敗時 fail-closed・checksum/サイズ契約は不変。回帰2テストを追加。
- [x] **refresh/logout の refresh_token Cookie 重複を拒否** — 根拠 `server/src/oidc.rs:212-242` / R2-IV06 / 中。
  2026-11-21 対応: `refresh_cookie_from_headers` を state Cookie と同じ基準で追加し refresh/logout の双方で利用。
  複数出現時は 401／ファミリ失効スキップ。回帰2テストを追加。
- [x] **amount_wei を u128 数値比較へ** — 根拠 `server/src/payments.rs:166-174,722-730` / R2-IV08 / 中。
  2026-11-21 対応: `parse_amount_wei` で両側 u128 パース比較。非数値/オーバーフローは Internal fail-closed。
  先頭ゼロ受理・非数値拒否・u128 超過の回帰を追加。DB 保存形式と既存 MISMATCH 400 は不変。
- [x] **BIP44 derivation_index の non-hardened 上限を明示エラーへ** — 根拠 `server/src/payments.rs:200-211` / R2-BV07 / 中。
  2026-11-21 対応: `derivation_index_to_u32` を `0..2^31` 範囲チェックへ変更。上限到達前に Internal で
  拒否し、注文がすべて 500 になる問題を解消。境界回帰テストを追加。
- [x] **doctor へバックアップ必須設定と TZ の診断を追加** — 根拠 `server/src/bin/doctor.rs:163-189,459-486` / R1-CF02,CF07 / 中。
  2026-11-21 対応: production カテゴリへバックアップ3条件（recipient/OFFSITE片方/ALERT_CMD実行不可）、
  age_policy へ TZ 未設定と地域オフセット不整合の固定文言警告を追加（check23不変）。
  4変数は backup-rotate.sh と同じ生値判定（空白のみも設定あり）に統一。回帰4テストを追加。
- [x] **--include-reasons へ本番ガードと break-glass を追加** — 根拠 `server/src/bin/sign_audit_export.rs:139-170` / R1-CF08 / 中。
  2026-11-21 対応: 本番相当では `AUDIT_EXPORT_INCLUDE_REASONS=1` の明示オプトインが無ければ拒否。
  `ALLOW_MOCK_AUTH=1` は認証を無効化するため逃げ道に使わない設計。回帰2テストを追加。
- [x] **OIDC 設定バリデータを doctor と run() の共通 API へ** — 根拠 `server/src/oidc.rs:287-340` /
  `server/src/bin/doctor.rs:84-94` / R1-AR07 / 中。
  from_env_with が pub(crate) のため doctor が必須変数・URL・cookie_secure を再実装し、ルール追加時にドリフトする。
- [x] **検索条件と SPA ビューを URL / history へ同期** — 根拠 `client/src/lib.rs:116-138,895-1002` / R1-UX03,UX04 / 中。
  リロード・共有で条件が消え、ブラウザ「戻る」が画面遷移と連動しない。hash ベースでも双方向同期＋popstate。
- [x] **マイグレーション SQL 分割器を quote 対応へ** — 根拠 `server/src/migration.rs:204-271` / R1-ST04 / 中。
  2026-11-21 対応: `split_statements` を新設し single/double quote と行コメントを認識。
  クォート内の `;` / `--` を保持、チェックサムと既存 migration 001-013 は不変。回帰2テストを追加。

- [x] 認証・アップロード・注文作成へレート制限と同時実行上限を導入（R4-02、2026-11-18 対応済み）
- [x] OIDC HTTP タイムアウト設定キーを追加（R4-03、2026-11-18 対応済み）
- [x] `/auth/login` を `ALLOW_MOCK_AUTH` でゲートし設計書と実装を整合（C2 / R1-21、2026-11-17 対応済み）
- [x] `verify_order` へ CAS とトランザクションを導入し確定後不変を担保（R1-25、2026-11-18 対応済み）
- [x] メトリクスカウンタを差分アサーション＋注入可能設計へ変更（R3-01、2026-11-18 対応済み）
- [x] `observe_metrics` を `Router` 最外側へ移動し 429 / IPv4 403 / 413 /
  CORS プリフライト OPTIONS 204 を計上（2026-11-18 対応済み・未コミット、
  MET-02 サーバー側テスト4件）
- [x] 決済 bind 署名を v2 化（order_id / chain_id / wallet_address /
  recipient_address / amount_jpy）し、注文IDのみの旧形式署名を401拒否
  （盲署名対策、2026-11-18 対応済み・未コミット、PAY-05）
- [x] 監査 CLI（`sign_audit_export`）を硬化: 鍵権限 0600/0400・親 0700、
  `DATABASE_TOKEN` 環境変数限定（`--database-token` 廃止）、出力 `create_new` 上書き拒否
  （2026-11-18 対応済み・未コミット、AUDIT-02。bin 内に9テスト追加済み）
- [x] 3CLIへ自動テスト追加と契約の明文化（2026-11-18 対応済み・未コミット）:
  `doctor` の `parse_args_from` / `check_all_with` / `should_fail` を純粋化し24テスト、
  `verify_audit_export` に `--expect-root` と `VerificationOutcome` / `verify_export` の
  純粋化で17テスト、`verify_backup` は `--database-token` を argv で拒否（
  `DATABASE_TOKEN` 環境変数のみ）＋sidecar fail-closed で17テスト。
  全て `server/src/bin/` のサーバー側 bin テストであり E2E は40件のまま（CLI-01〜03）
- [x] SSRF リダイレクト無効化と XFF/IPv4-compatible 形式の hardened 解釈
  （2026-11-18 対応済み・未コミット、SSRF 2件 + XFF 11件のサーバー側テスト、
  `Policy::none()` で 3xx は追従せずフェイルオーバー、NET-05 / NET-06）
- [x] `doctor --strict` の警告対象へ `ALLOW_IPV4_LOCALHOST` / `TRUSTED_PROXY_CIDRS` を追加
  （2026-11-18 対応済み・未コミット、11→13カテゴリ・20→24テスト、CLI-01 / CFG-01）
- [x] `/me/export` の12表読み取りを単一の読み取りトランザクション化（2026-11-18 対応済み・未コミット、
   EXPORT-09 / EXPORT-10）: `BEGIN DEFERRED` で包み、`debug_assert!(!db.is_autocommit())` と明示
   `tx.commit()` を追加。別接続の未コミット BAN 書き込み下で書き込み前の単一時点スナップショットを
   返す検証を含むサーバー側テスト2件。E2E は40件のまま
- [x] 監査タイムラインの理由マスク（2026-11-18 対応済み・未コミット、AUDIT-03）:
   `get_content_audit` が `reason` に `summarize_reason` を適用し、ハッシュ検証用の `entry_hash`
   は DB の生値を維持。DB 全文も不変。サーバー側テスト1件
- [x] 投票署名を v2 化（2026-11-18 対応済み・未コミット、MOD-12）:
   `moderation_vote_message_v2` が `domain: "moderation-vote-v2"` / `report_id` / `result` /
   `juror_hash` を署名対象とし、`mod_vote` は v2 のみ受理。旧形式署名と別投票者向け署名の
   転用は401拒否。ADR-0004 の決定事項として追記、サーバー側テスト4件
- [x] 主要画面に実サーバー認証を使うスモーク E2E を1本追加（C1、2026-11-17 対応済み）

### 優先度: 低

- [ ] **CI apt 導入ツールのバージョンを固定** — 根拠 `.github/workflows/ci.yml:36-40` / d1-CI / 低。
  shellcheck / shfmt / gpg / golang-go / systemd が未ピンで、ランナー更新時に無関係コミットが赤くなり得る。
  固定版コンテナまたは `--version` 検証 fail-fast を検討。
- [ ] **Node バージョン検証を単一情報源化** — 根拠 `.github/workflows/ci.yml:136-146` / `e2e/ci-e2e.sh:267-287` /
  d1-CI / 低。extra_gates と ci-e2e.sh で二重実装され、前者は `10#` 無し算術比較・閾値固定。
  共通ヘルパへ集約し環境変数上書きでゲートを緩められないようにする。
- [ ] **エラー詳細文言のコントラストを計測・是正** — 根拠 `client/src/lib.rs:3769,3781,3799,3808,3814` / d3-OPS / 中。
  `text-gray-500` ＋ `text-[8px]` は黒背景で約 4.3:1 と WCAG 1.4.3 の 4.5:1 を下回る可能性。
  `text-gray-400` 以上へ変更し、実背景で計測して axe/E2E にアサーション追加。

- [x] **k-匿名性の要否を裁定 — 却下（2026-11-22）** — 根拠 `todo.md:709` / discovery R5-VU / 保留(speculative)。
  公開集計の小セル推論（review R3-AU medium）と同一課題。ADR-0008と照らして採用/却下を決定。
  裁定メモ: 未リリースで小規模デプロイの想定はない。ADR-0008 の公開範囲はホワイトリストの集計値のみで、
  個別情報（CID / `user_hash` / 理由本文・要約 / 個別行）は既に除外済み。必要になった場合は Level 1（受入）で再評価。

- [x] **E2E解析失敗フェーズを既存2件へ統合** — 根拠 `e2e/tests/export.spec.ts` / `e2e/tests/moderation.spec.ts` / discovery R4 / 低。
  EXPORT-11(不正JSON)とREPORTS-ERR(型壊れJSON)を既存test内へ。69件維持。
- [x] **ADR-0011の3層計測と実装の差分を解消** — 根拠 `docs/adr/ADR-0011` / `e2e/tests/metrics.spec.ts` / discovery R5 / 低。
  層3(転送量/wasmサイズ)と3回中央値を追加するか、Level 0は部分計測と明記。
- [x] **ADR-0012の互換マトリクス実体を作成** — 根拠 `docs/adr/ADR-0012` / discovery R5 / 低。
- [x] **監査Reasonの「全文は署名付きエクスポート」案内を到達可能な表現へ** — 根拠 `client/src/lib.rs:2708` / discovery R5 / 低。
- [x] **doc-numbersのコメント「実害なし」根拠を実態へ** — 根拠 `scripts/test-doc-numbers.sh:36` / review R5 / 低。
- [x] **UI 文言を日本語へ統一（日英混在解消）** — 根拠 `client/src/lib.rs` alert/status/sr-only 文言 / discovery R5-VU / 中。
  `<html lang="ja">` と Intl ja-JP なのにナビ・エラーが英語固定。読み上げ部分を優先して辞書化。
- [x] **通報フォームの必須入力と dedicated エラーを追加** — 根拠 `client/src/lib.rs` submit_report / discovery R5-VU / 中。
  TARGET CID / REASON に required・maxlength が無く、空送信が汎用 "Report failed." になる。
- [x] **検索0件の条件付き文言とクリア導線** — 根拠 `client/src/lib.rs` 空状態 / discovery R5-VU / 中。
  条件指定時も「承認済みコンテンツはありません」でサイト側問題と誤認される。
- [x] **無題イラストの aria-label フォールバック** — 根拠 `client/src/lib.rs` canvas role=img / discovery R5-VU / 中。
  title 空で aria-label="" になり画像が無名。cid 短縮形か「無題のイラスト」を表示。
- [x] **監査 Reason が要約表示である注記** — 根拠 `client/src/lib.rs` audit reason / discovery R5-VU / 低。
- [x] **クライアントテレメトリの告知とオプトアウト** — 根拠 `client/src/lib.rs` /metrics/client-events 送信 / discovery R5-VU / 低。
- [x] **E2E コメントの陳腐化行番号を識別子参照へ** — 根拠 `e2e/tests/error-paths.spec.ts`, `moderation.spec.ts` / discovery R5 / 低。

P2（品質・保守・プロダクト拡張）:

- [x] **ドキュメントの数値・記述を現行実装へ同期** — 根拠 `docs/DETAILED_DESIGN.md:602`（E2E 当時59件→現在69件）/
  `docs/TEST_SPECIFICATION.md:25`（実測は全69件）/ `docs/OPERATIONAL_POLICY.md:255,274`（全CLIの`--database-token`拒否・TZ）/
  `README.md:19,114-116`（RUST_LOG / 全CLIの`--database-token`拒否）/ `~/.agents/AGENTS.md:1`（共通正本）/
  `docs/UNKNOWN_TASKS_INVESTIGATION.md:4,16,175,181`（status: historical 済み、当時9/35件→現在69件/12 spec）/ R3-FG01〜11 / 低。
- [x] **finalizer/purge メトリクス5種と POST /metrics/client-events を設計・運用仕様へ追記** — 根拠
  `server/src/lib.rs:361-375,2169` / R3-FG01,FG02 / 低。実装済みだと仕様から見えない。
- [x] **支援オーバーレイをタッチ到達可能へ / UTC 日時をローカライズ / スキップリンク追加** — 根拠
  `client/src/lib.rs:1800-1808,1859,949-987` / R1-UX05,UX06,UX10 / 低。WCAG 2.1.1 / 2.4.1 観点。

- [x] 現行状態を謳う設計・状態ドキュメントを更新（C4 / R2-17〜R2-21、2026-11-18 対応済み）
- [x] セキュリティ勧告の受容根拠を RS256 本番署名に合わせて再評価（C6、2026-11-18 対応済み）
- [x] firefox / webkit プロジェクトを追加し Chrome 固定を解消（R3-09、2026-11-18 対応済み・オプトイン）
- [x] 設定検証 CLI（`doctor`）を追加（R5-06、2026-11-18 対応済み、`b39aba5`）
- [x] 機能提案 R5-10（小説 TOC と見出しアンカー、2026-11-18 対応済み）
- [x] 機能提案 R5-01（メタデータと検索・絞り込み、2026-11-18 対応済み）
- [x] 機能提案 R5-02（お気に入り / ブックマーク、2026-11-18 対応済み）
- [x] 機能提案 R5-09（透明性ダッシュボード、運用者限定の認証内集計、2026-11-18 対応済み）
- [x] 既存 /mod/reports の通報理由を要約化（2026-11-18 対応済み、ADR-0004 §9 に整合）
- [x] R5-04 のエクスポートのみ（2026-11-18 対応済み、削除権は法務・外部アンカー決定後）
- [x] client のエラー表示: /auth/verify 500 と /content/{cid}/audit 500 のサイレント失敗を修正（2026-11-18 対応済み）
- [x] CID 厳密検証（REVIEW_REPORT 残課題、2026-11-18 対応済み）: common::is_valid_cid で CIDv0/v1 を検証し全入力へ適用、mock CID も正規形式へ修正。
- [x] 中立化URLの件数指標（2026-11-18 対応済み）: POST /metrics/client-events で event/count のみ送信、
  openillustration_neutralized_urls_total を /metrics へ公開。URL本文・IP・UA は送らない。
- [x] 価格単位の型エイリアス固定（2026-11-18 対応済み）: AmountJpy = u64、wei と明確に区別。
- [x] 敵対的レビュー対応（2026-11-18）: CIDv0 の multihash prefix 検証、dag-cbor codec 対応、
  クライアントイベントの未知キー拒否、CORS 最外側化、API オリジンのビルド時注入。
- [x] BAN の `duration_days` を期限判定へ反映（2026-11-18 対応済み）: migration 013 で `users.ban_until` を追加し、
  `ban_user` が 1〜3650日（null=無期限）の期限を設定、`ensure_user_not_banned` が期限切れを判定上のみ解除。
  `unban` で NULL に戻し、`/me/export` の users 行にも含める（回帰テスト6件追加）。
- [x] 残指摘 R1-26: payment_orders の derivation_index 採番を書き込みロック＋トランザクション内へ移動し、
  受取先派生と INSERT を原子的化（2026-11-18 対応済み）。並行注文で連番の index と異なる受取先を
  割り当てる回帰テスト4件を追加。一意性は migration 003 の既存部分 UNIQUE インデックスで担保。
- [x] 残指摘対応（2026-11-18）: R1-23 OIDC pending 上限（1024件・429）と期限切れ回収、
  R1-14 アップロードの unwrap 連鎖を排除し失敗時に Processing 固まりを解消。
- [x] 敵対的レビュー対応（2026-11-18）: インスタンスロックの PID+starttime 検証と
  compare-and-delete、migration ファイル名・連続性の fail-closed 検証。
- [x] 敵対的レビュー対応（2026-11-18）: OIDC pending の起動時・周期 sweep、
  バックアップ時の生存ロック検査、監査スナップショットのマスク整合/版数検証。
- [x] E2E セレクタ堅牢化（2026-11-18）: alert を testid で特定、.group 依存を content-card へ変更。
  expect.poll の配列完全一致は過剰再フェッチ検出のため維持。
- [x] 投票フィードバック（2026-11-18）: 投票の成功通知・失敗エラーを表示（vote-error / vote-notice）、
  E2E 3件追加（当時37件、2026-11-20 時点65件 → 11-21 時点66件 → 現在69件）。
- [x] クライアント堅牢化（2026-11-18）: TOC スラッグ O(N²) を O(1) 化（8千件で約257倍）、
  検索の250msデバウンス＋世代チェック、投票一覧のエラー表示（NO_PENDING_VOTES誤表示解消）。
  E2E 定義数は当時37件（2026-11-18）、11-20 時点65件 → 11-21 時点66件 → 現在69件。
- [x] クライアント操作の堅牢化（2026-11-18）: お気に入りの二重送信防止・401案内、
  ダウンロード開始失敗のエラー表示とrevoke遅延延長。E2E 当時56件（2026-11-18）→ 現在69件。
- [x] テスト強化（2026-11-18）: JPKI 証明書のエラーパス5件（mutation 3パターン検出）、
  proptest を dev-dependencies 化して long-standing unused 警告を解消＋property test 4件。
- [x] セキュリティヘッダ/同時実行の強化（2026-11-18）: CORS プリフライト含む全応答へ nosniff/DENY、
  logout 時の refresh Cookie 削除（Max-Age=0 / Path=/auth）、同時リクエスト上限の境界・動作テスト。
- [x] 運用スクリプトの硬化（2026-11-18）: cron env を制限付き KEY=VALUE パーサへ変更し
  source/eval を撤廃、所有者・symlink・権限を検証。backup-rotate は umask 077 と
  mktemp+atomic rename、deploy へ UMask=0077。
- [x] sign_audit_export の鍵権限チェックに自動テスト9件を追加（2026-11-18 対応済み）。
  0600受理/0644拒否/親0777拒否/0755警告/symlink解決/--database-token拒否/上書き拒否/新規生成。
  mutation で検出力を確認。
- [x] JWT/E2E のカバレッジと安定性（2026-11-18）: 検証鍵JSON・alg混同・kid境界など10テスト追加、
  favorites の固定sleep/`toHaveLength` と economy の opacity 待ちを修正（3回連続安定）。
- [x] 年齢 property test の実効化（2026-11-18）: 2/29・不正日・未来日・全角・TZ境界を追加、
  独立オラクルを同語反復から実判定へ変更。国別しきい値は AgePolicy 責務として現行仕様を維持。
- [x] 一覧の価格 NULL を購入不可0として返す（2026-11-18 対応済み・未コミット、CONTENT-10）:
   `COALESCE(price, 0) AS price` で NULL 行も500にならず0を返す。サーバー側テスト1件
- [x] エクスポート解析失敗の固定文言表示（2026-11-18 対応済み・未コミット、EXPORT-11）:
   `export_status_message` が解析失敗時に `エクスポート結果の解析に失敗しました。` を返し、
   「0 件」成功表示へ落とさない。クライアント側単体テスト1件
- [x] 型境界とビルドゲート（2026-11-18）: 注文のNULL価格を400へ統一、CSS側CDN参照と
  非数値nodeバージョンを拒否、trunk検証の静的回帰を追加。E2E 56件。
  ※ 本番投票は実JPKI署名が未実装のため現状401（外部要因DEC-01）。
- [x] トランザクション安全性（2026-11-18）: exportのBEGINをwrite_lock配下へ、
  期限切れ更新と固定アドレス注文INSERTをtx内へ統一（高リスクの500を解消）。
  ドロップ順序は現状(guard,tx)が安全なため維持。`verify_order` の期限 TOCTOU も修正し、
  検証完了後の CAS 前に tx 内の最新 `expires_at` で再判定して期限切れを EXPIRED＋400 にした。
- [x] 周期タスクの停止性と型安全（2026-11-18）: finalize/purge のロック待機を2秒に限定し
  取得後はSQLを完了まで実行、insert_payment_order を &Transaction 引数へ固定。
- [x] 起動/周期タスクの停止性（2026-11-18）: ロック待機に30秒上限を設定し、
  shutdown watch で即停止、周期finalizeはロック取得後は全件完了（誤報warnを解消）。
- [x] swarm-coding（mixed, R1〜R6, 2026-11-18）: 認証/CLI/client の10件を修正。
  JWT検証鍵2048bit、clock skew範囲+doctor、自己署名JPKI拒否、Pinata CID検証、
  auth_verifyのDB失効削除と自己デッドロック解消、DBトークンargv拒否、
  restoreのinstance lock検査、Dashboard/favorite/ContentViewerのエラー表示、cid encode。
- [x] 定数単一情報源化とエラー表示（2026-11-18）: clock skew 定数を pub use で共有、
  favorite 再試行クリアの E2E、Ledger の /transactions 失敗表示（role=alert）。
  E2E 56件。
- [x] クライアント境界の硬化（2026-11-18）: 中立化URL件数を描画ソース単位で1回に抑制、
  protocol-relative/UNC URL を拒否、ファイル選択解除時に古い File をクリア。
- [x] E2E契約の監査対応（2026-11-18）: 件数矛盾(37→45)・MOD-07/10/11・Ledger/METシナリオ
  を是正、vote-notice role=status、dashboard-error/content-load-error のtestid検証、
  protocol-relative URL と再送抑制のE2Eを追加。
- [x] 入力境界のDoS対策（2026-11-18）: JPKIトークン/envelope/DER長、RSA署名(DER)長、
  Ethereum hex事前長チェック、list_reports/get_content_audit のLIMIT(500)。
- [x] 監査ログAPI顺序の是正（2026-11-18）: get_content_audit が最新500件を新しい順に返すよう変更。
  古い行はAPIから参照不可のため完全検証には署名付きエクスポート/DBを使用。
- [x] 境界テストの補完（2026-11-18）: RSA-3072/4096の署名長・DER上限非誤拒否を実測、
  JPKI envelope の certificate / verifiableCredential 両方を長さ検査。
- [x] 監査タイムラインの仕様化（2026-11-18）: APIが最新500件を新着順で返す契約を
  設計・テスト仕様へ反映し、FORENSIC_TIMELINEの表示順E2Eを追加（46件）。
- [x] ドキュメント数値の自動照合（2026-11-18）: scripts/test-doc-numbers.sh を追加し
  E2E件数・内訳・doctor check数・migration範囲を CI ゲート化。8進数解釈バグを修正。
- [x] ゲートと設定判定の整合（2026-11-18）: EXPOSE_INTERNAL_ERRORS の true 解釈、
  doc-numbers の動的内訳・8進数対策、backup-rotate の先頭ゼロ拒否、AGENTS.md のclippy整合。
- [x] テスト名の実在照合をゲート化（2026-11-18）: doc-numbers がドキュメント記載の
  Rustテスト名99件を実コードと照合。古い `test_jwt_require_kid_from_env` を検出し修正。
- [x] fail-open・境界・アクセシビリティ（2026-11-18）: Chromeバージョン抽出ガード、
  amount_jpy_from_wei境界テスト、監査パネル/ファイル選択/Moderation/upload のARIA、
  backup-rotate のディレクトリ権限 fail-closed、運用記述を是正。
- [x] wei変換と価格フォームの整合（2026-11-18）: amount_jpy_from_wei の0円をfail-closed拒否、
  アップロード価格inputへid/name/min/maxとラベル関連付けを追加。
- [x] a11y属性のE2E検証（2026-11-18）: Auditトグルのaria-expanded/dialog/Escape、
  ファイル選択ラベルのキーボード操作と価格input範囲を検証（48件）。
  aria-expandedは"true"/"false"文字列を返すよう実装を修正。
- [x] E2Eシナリオ仕様の是正（2026-11-18）: 11件の未反映を反映。MET ID衝突を
  NEUT-URL-02/03へ分離、a11y/CONTENT-ERR/favorites/export/GOV-01のオラクルを明記。
- [x] dialog/フォーカスとE2E堅牢性（2026-11-18）: aria-modal+初期フォーカス+Tab trap、
  label role=button、CLOSE/SpaceのE2E、否定アサーションの状態確定、MET poll延長。
  E2E 56件。
- [x] Audit dialog のARIA整合（2026-11-18）: 実挙動（背景操作可のnon-modal）に合わせ
  aria-modal を削除し、初期フォーカスとTab/Shift+TabトラップをE2Eで検証。
- [x] fail-closed・設定診断の実効化（2026-11-18/19）: backup find失敗伝播、CDNゲートの
  grep/findエラー、doctorの3カテゴリ死コード、OIDC_MAX_AUTH_AGE不正値起動拒否、
  restore_db必須引数、ライセンス本文コピー、未使用user_hash/allowを整理。
- [x] 本番設定診断と起動の整合（2026-11-19）: doctorへ5カテゴリ追加(14→19・34テスト)、
  OIDC起動エラーをpanicからanyhow化、EXPOSE_INTERNAL_ERRORS/ALLOWED_ORIGINS診断、
  restore_db/verify_audit_exportの--database-token拒否を統一。
- [x] CLI引数値の境界（2026-11-19）: take_valueヘルパでハイフン始まりの値を拒否し、
  unknown argument経由の秘密値エコーを防止（5 CLI）。
- [x] **[完了:DEC-04 公開範囲 ADR-0008]** R5-05 / R5-08 は一次ソース確認と設計が先
  - R5-03（クリエイターページ）は migration 不要だが、owner_hash の第三者公開範囲
    （DEC-04）が未決定のため見送り。認証必須・マスキング方針の合意後に再検討。

### 2026-11-19 全体レビューで追加（高）

- [x] **[完了:JPKI PoP mock 結線]** **JPKI 提示に所有証明（nonce 署名検証）を追加** — 根拠 `server/src/jpki.rs:27-45` / R3-AU01 / 重大度 critical。
  現状は証明書の公開鍵を取り出すだけで秘密鍵保持を検証せず、他人の公開証明書でなりすまし可能。
- [x] **OIDC callback に BAN チェックを追加** — 根拠 `server/src/oidc.rs:846-900` / R3-AU01 / 重大度 high。
  auth_verify/refresh は確認するが callback は欠落し、BAN 済み sub が再認証でセッション取得可能。
  2026-11-19 対応: INSERT 前に ensure_user_not_banned、mutation 検証・回帰テスト追加。
- [x] **API レスポンスへの CSP 付与** — 根拠 `server/src/lib.rs:241-247` / R1-ST01 / 重大度 high。
  2026-11-20 対応: `default-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'`
  を nosniff/DENY と同じ二層ミドルウェアで付与（contains_key ガード・プリフライト両対応）。
  配信側 CSP（dist/index.html のインライン script に nonce/hash が必要）は本番配信構成の設計判断のため別タスク。
  2026-11-20 再評価: サーバは HTML を配信せず（Leptos CSR は trunk serve が描画）、API 側 CSP は
  nosniff の多層化に留まり実益が限定的。配信側 CSP は dist/index.html のインライン script に
  nonce/hash が必要で本番配信構成（reverse proxy 等）の設計判断が先。段階: API 側 default-src 'none'
  等を nosniff と同じ二層へ追加 → 配信側は別タスク。
  security_headers は X-Content-Type-Options/X-Frame-Options のみ。CSP は本番構成確定時に別途設計と明記済み。
- [x] **外部キー制約を有効化** — 根拠 `server/src/lib.rs:851-858` / R2-DI01 / 重大度 high。
  libSQL は既定 foreign_keys=OFF。`PRAGMA foreign_keys=ON` と起動時 `foreign_key_check` を追加。
  2026-11-19 対応: migration前にON、孤立行はwarn、3テスト追加。
- [x] **CORS の allow_methods に DELETE を追加** — 根拠 `server/src/lib.rs:1773` / R1-AP01 / 重大度 high。
  remove_favorite は DELETE だが許可メソッドは GET/POST のみ。2026-11-19 対応済み。
- [x] **doctor --strict をデプロイ前ゲートへ組み込み（ローカル／Runbook）** — 根拠 `AGENTS.md:53` / R4-DR01 / 重大度 high。
  2026-11-20 対応: AGENTS.md / HANDOFF.md の検証コマンドと OPERATIONAL_POLICY の Runbook へ追加。
  CI の extra_gates は `ALLOW_IPV4_LOCALHOST=1` で strict が必ず失敗するため未変更（別ジョブ化が条件）。
  共通ワークフロー @v1 参照は不変。
  現状 doctor は警告のみで呼び出し経路が無い。
- [x] **backup-rotate に audit log 検証の自動統合を追加** — 根拠 `scripts/backup-rotate.sh:190-194` / R4-DR01 / 重大度 high。
  Runbook は両方成功を条件とするが自動取得は verify_backup のみだった。2026-11-20 対応済み:
  `verify_backup` 直後に生成直後の平文 tmp_db へ `verify_audit_log --database-url file:${tmp_db}` を実行し、
  失敗時は成果物を公開せず一時平文を清掃して `ALERT_CMD` で通知する（fail-closed）。
- [x] **暗号化後復号検証のテスト限定自動化** — 根拠 `scripts/test-backup-rotate.sh:637-709` / R4-DR01 / 重大度 high。
  2026-11-20 対応: ケース8で一時 GNUPGHOME の使い捨て鍵による暗号化→復号→バイト一致を検証。
  秘密鍵は一時領域にのみ存在し trap で削除、gpg 不在時はスキップ PASS。本番は鍵非保持設計を維持。
  2026-11-20 再評価: 本番は作成者が復号鍵を持たない設計を維持し、自動化はテスト内の使い捨て GPG
  鍵（mktemp GNUPGHOME + trap、リポジトリへ秘密鍵を置かない）で暗号化→復号→バイト一致を検証する
  スコープへ絞るのが妥当。gpg 未インストール環境では skip するゲートが必要。本番自動化は外部運用
  判断（鍵保管場所・復号担当者・検証タイミング）が確定するまで保留。
  復号には GPG 秘密鍵が必要だが、バックアップ作成者が復号鍵を持たない運用が安全なため自動化は対象外。
  鍵の保管場所・復号担当者・検証タイミングは外部運用側の判断待ち（未着手）。現状はリストア時の手動検証で担保。
- [x] **backup-rotate の失敗時一時ディレクトリ・平文 DB を清掃** — 根拠 `scripts/backup-rotate.sh:91-105` / R4-DR01 / 重大度 high。
  EXIT trap は rotation_list のみ削除し、平文 tmp_db が残置される。2026-11-19 対応済み。
- [x] **定足数を QUORUM_VOTES 定数へ集約** — 根拠 `server/src/lib.rs:2816,2834,3773` / R1-AR01 / 重大度 high。
  SQL と Rust で `3` が個別ハードコードされ、変更時に確定ロジックと集計が食い違う。2026-11-19 対応済み。
- [x] **リクエスト相関 ID とアクセスログを追加** — 根拠 `server/src/lib.rs:234-251` / R4-OB01 / 重大度 high。
  x-request-id 生成・伝播と method/path/status/duration ログが無く、Internal エラーの事後調査不可。
  2026-11-19 対応: tower-http trace feature、MatchedPathベースのJSONログ、3テスト。
- [x] **単一ライター・ロックの stale 回収 TOCTOU を解消** — 根拠 `server/src/lib.rs:840-882` / R2-BV01 / 重大度 high。
  2026-11-20 吟味の結果却下（対応済みとしてクローズ）: 現行実装は stale 判定後の再読込一致チェックと
  create_new の AlreadyExists 拒否を備え、同時起動では必ず片方が失敗するため排他は破れない。
  OS の flock への置換は不要（追加依存・プラットフォーム差のリスクのみ）。
- [x] **通報送信 (/mod/report) の失敗系 E2E を追加** — 根拠 `e2e/tests/moderation.spec.ts:102` / disc TQ / 重大度 high。
  HTTP 500/network abort の固定文言・サーバー本文非表示が未検証。2026-11-19 対応済み。
- [x] **ビルドゲート E2E を実バイナリ改ざんの統合テストへ** — 根拠 `e2e/tests/build-gate.spec.ts:5-8` / R5-TS01 / 重大度 high。
  現状はシェル文字列パターンのみで fail-open 回帰を実挙動で担保できていない。
  2026-11-19 対応: 検証をverify_trunk_archive.shへ抽出し実改ざんでexit1/未展開を検証（E2E54件）。
- [x] **GOV-01 要約 E2E を生 PII 入力→[redacted] 表示へ** — 根拠 `e2e/tests/moderation.spec.ts:9-14` / R5-TS01 / 重大度 high。
  却下してクローズ（2026-11-19 判断、本ファイル「メモ」の Runtime Proof と整合）。要約は
  `common::summarize_reason` がサーバー側で行い、`e2e/tests/moderation.spec.ts:6-8` のとおり
  E2E は要約済み値をモックから返す設計。生 PII を E2E 入力へ入れると DOM に露出し実装と
  矛盾するため却下（R5-TS01 / 過去の判断を維持）。担保は Rust 単体・property テスト。
- [x] **Upoad 価格境界 E2E を属性存在→実送信へ** — 根拠 `e2e/tests/upload.spec.ts:172-174` / R5-TS01 / 重大度 high。
  min/max 属性だけでは JS/API バリデーション回帰を検出できない。2026-11-19 対応済み。
- [x] **ADR-0002/0003 の「提案」残存を確定記述へ** — 根拠 `docs/adr/ADR-0002-jpki-authentication.md:35` / R5-DC01 / 重大度 high。
  Status: Accepted なのに本文・tags が proposed のまま。2026-11-19 対応済み。
- [x] **ADR/Runbook/OPERATIONAL_POLICY の矛盾を是正** — 根拠 `docs/HANDOFF.md:84`,
  `docs/BACKUP_RESTORE_RUNBOOK.md:264`, `docs/OPERATIONAL_POLICY.md:97-99` / R5-DC01 / 重大度 high。
  ADR-0004 を Proposed とする記載、暗号化・オフサイトの未解決重複、--database-token 付与例と文命題切れ。
  2026-11-19 対応済み（R4 指摘で保持期間・「のみ」表現も修正）。

### 2026-11-19 全体レビューで追加（中）

- [x] **verify_audit_export へ take_value を追加（5 CLI の取り残し）** — 根拠
  `server/src/bin/verify_audit_export.rs:33-50` / disc FG / 優先度 中。2026-11-20 対応済み。
- [x] **IPFS チェックサム不一致を 401 ではなく 502/409 へ** — 根拠 `server/src/lib.rs:2294` / R1-AP01 / 中。
  2026-11-20 対応: `AppError::BadGateway` を 502 で返し、`#[error]` と IntoResponse 本文を
  `Upstream content failed integrity verification` へ統一（409 は採用せず 502 へ集約）。
  全ゲートウェイ失敗の 500→502 統一は設計判断で範囲拡大のため見送り。
- [x] **一覧 API のページネーション共通化（段1）** — 根拠 `server/src/lib.rs:2849-2873` / R1-AP01 / 中。
  2026-11-20 対応: limit/offset 解析を `parse_pagination` へ抽出し `parse_content_query` が委譲。
  既定50・範囲1..=100・offset>=0・trim・フォールバック・レスポンスは不変。単体テスト2件追加。
  段2（/transactions・/mod/reports への省略可 limit/offset）と段3（page/per_page+メタデータ）は
  利用側の要求が確認できてから別タスク（既存の裸配列レスポンスを壊さないため）。
- [x] **エラー本文スキーマを code/message/status へ統一** — 根拠 `server/src/lib.rs:548-576` / R1-AP01 / 中。
  2026-11-20 吟味の結果却下（対応済みとしてクローズ）: AppError の全バリアントとミドルウェアの
  エラー応答は既に `{"error": message}` に統一済み。`code/message/status` への変更はクライアントの
  `body.error` 依存を壊す破壊的変更で、現状の利益を上回らない。/ready の `{"status": ...}` は
  ヘルスチェックの状態表現でエラー契約とは用途が異なる。
- [x] **note 注文期限・refresh purge の RFC3339 文字列比較をパース比較へ** — 根拠 `server/src/payments.rs:524-526` / R2-BV01 / 中。
  2026-11-20 対応: is_order_expired をパース比較＋fail-closed、purge を datetime() 正規化。
- [x] **JPKI 発行セッションへ sid を付与し logout を有効化** — 根拠 `server/src/lib.rs:2046-2051` / R3-AU01 / 中。
  2026-11-20 対応: auth_verify の Claims に sid 付与、logout を冪等化（lib.rs:2221, 2285）。
- [x] **OIDC state を UA/クッキーへバインド（ログイン CSRF）** — 根拠 `server/src/oidc.rs:353-381` / R3-AU01 / 中。
  2026-11-20 対応: double-submit Cookie を本番（`cookie_secure=true`）では
  `__Host-oidc_state` / Path=/ / Secure、mock では従来の `oidc_state` / Path=/auth で
  発行・検証（start と callback で同名・同 Path）。同一名 Cookie の重複は攻撃の兆候として
  401 で拒否。PKCE / nonce / 年齢ゲート順序 / state 検証位置は不変。
- [x] **OIDC エンドポイント URL へ https 必須化** — 根拠 `server/src/oidc.rs:249-276` / R3-AU01 / 中。
  2026-11-20 対応: `from_env_with` が全5エンドポイントを検証し https のみ受理、`ALLOW_MOCK_AUTH`
  有効時のみ localhost 系の http を許容（fail-closed・設定値はエコーしない、実装は oidc.rs:280-314）。
  R5 で R4 採用指摘を反映し、エラー文言を実判定へ整合（`test_oidc_from_env_with_endpoint_url_scheme_validation`
  の期待値も同一文言へ更新）。判定条件・mock 許容ロジックは不変。
- [x] **BAN 時に既存セッション/リフレッシュトークンを即失効** — 根拠 `server/src/lib.rs:2951-2985` / R3-AU01 / 中。
  2026-11-20 対応: コミット後に DB 閾値→refresh 消費の順で失効、閾値は単調増加（lib.rs:3207-3235）。
- [x] **[完了:payment_orders 却下 ADR-0009]** **payment_orders の tx_hash=NULL 重複を部分 UNIQUE で防止** — 根拠
  `server/migrations/002_payment_orders.sql:16` / R2-DI01 / 中。
  2026-11-20 吟味の結果却下: order_id は毎回新規 UUID で同じ ppid/cid の複数注文（再購入）
  が正当。固定受取アドレスの同一 (chain, recipient, amount) 3回テストが 500 になる回帰を
  Runtime Proof で確認。DB制約ではなくアプリ側の冪等性設計を維持。
- [x] **[完了:refresh_tokens migration 014]** **refresh_tokens.expires_at の時刻形式を RFC3339 へ統一**
  — 根拠 `server/migrations/006_refresh_tokens.sql:7` / R2-DI01 / 中。
- [x] **GRACEFUL_DRAIN/MODERATION_FINALIZE を doctor フォールバック検出へ** — 根拠 `server/src/lib.rs:1342,1354` / R1-CF01 / 中。
  2026-11-20 対応: 2カテゴリ追加（19→21 check(s)、29→36テスト）。
- [x] **ALLOWED_ORIGINS の doctor 判定を allowed_origins() 結果へ** — 根拠 `server/src/bin/doctor.rs:354-369` / R1-CF01 / 中。
  2026-11-20 対応: 実パーサ結果で判定、警告文を実態に合わせ修正、check数21不変。
- [x] **wasm リリースから console_log/panic_hook をゲート** — 根拠 `client/Cargo.toml:13-14` / R3-DE01 / 中。
  2026-11-20 対応: optional + dev-console feature、既定off、main()をcfgでゲート。
- [x] **JXL デコーダにサイズ・次元上限と fuzz を追加** — 根拠 `client/Cargo.toml:26` / R3-DE01 / 中。
  2026-11-20 対応: `dimensions_allowed` が `MAX_DIMENSION` / `MAX_PIXELS` を `saturating_mul` で検査し、
  決定論的 xorshift64* による 10,000 通りの fuzz プロパティテストを追加。R5 で R4 採用指摘を反映し、
  「独立オラクル」表現を「上限定義との整合を再確認する」へ是正、`expected` に既に含まれる
  冗長な面積 assert を削除（fuzz 本体・10,000 サンプリングは維持）。
- [x] **再利用ワークフロー参照をコミット SHA 固定へ** — 根拠 `.github/workflows/ci.yml:26` / R3-DE01 / 中。
  2026-11-20 再評価の結果「対応しない」としてクローズ: 共通指示（~/.agents/AGENTS.md:85）と
  リポジトリ AGENTS.md:55 が `rust-gates.yml@v1` タグピンを明記しており、SHA 固定は方針と矛盾。
  変更するなら提供側 Seduce0068/workflows のタグ運用設計が必要で本リポジトリのスコープ外。
- [x] **npx --yes を package-lock + npm ci へ** — 根拠 `.github/workflows/ci.yml:38` / R3-DE01 / 中。
  2026-11-20 対応: CI は `npm ci --ignore-scripts --no-audit --no-fund` の後に
  `npx markdownlint-cli2` でローカル固定版を実行。`package.json` へ
  `engines.node = ">=22"` を明記（markdownlint-cli2 0.24.0 が Node>=22 を要求）。
  `package-lock.json` は依存記述のみで差分不要（親が `npm ci` で確認）。
- [x] **[完了:E2E 条件付き3ブラウザ]** **E2E の既定ブラウザを 3 プロジェクトへ** — 根拠 `e2e/ci-e2e.sh:121` / R4-CI01 / 中。
- [x] **E2E の npm ci を --ignore-scripts 統一** — 根拠 `e2e/ci-e2e.sh:211` / R4-CI01 / 中。
  2026-11-20 対応: client と同一引数（--ignore-scripts --no-audit --no-fund）。
- [x] **監視パス (/health,/ready,/metrics) を observe_metrics から除外** — 根拠 `server/src/lib.rs:315-319` / R4-OB01 / 中。
  2026-11-20 対応: GET スクレイプのみ除外し、POST /metrics などの非 GET は
  requests / errors へ計上（非 GET 計上テストを追加）。/ready の 503 も GET
  スクレイプとして除外し、readiness は /ready レスポンス自体で監視（新規メトリクスなし）。
- [x] **finalizer/purge のカウンタを /metrics へ公開** — 根拠 `server/src/lib.rs:346-392` / R4-OB01 / 中。
  2026-11-20 対応: ticks / processed / lock_busy / failures / last_success を
  HELP/TYPE 付きで公開。`test_metrics_expose_finalizer_counters` と
  `test_periodic_finalize_lock_wait_is_bounded` で差分検証（purge 3 + finalize 1）。
- [x] **起動時 IPFS 警告の生 URL を redact_url 経由へ** — 根拠 `server/src/lib.rs:1071-1074` / R4-OB01 / 中。
  2026-11-20 確認: 起動時ログは URL ではなく gateway 件数のみを出力し、
  取得時エラーは `redact_url` 経由（lib.rs:2679 / 2721 / 2737）で生 URL を残さない。
- [x] **投票・通報フォームへ二重送信ガード** — 根拠 `client/src/lib.rs:2205-2237` / disc VU / 中。
  2026-11-20 対応: `claim_submission` による同期判定と `BusyGuard` のスコープ離脱時解除を実装し、
  `disabled` は bool のまま、`aria-busy` を `"true"` / `"false"` 文字列列挙値へ整合。
  通報と投票の横断排他は意図的分離の可能性があるため今回は見送り。
- [x] **複数カードの DOM id / TOC アンカーを cid 名前空間化** — 根拠 `client/src/lib.rs:505-517,1649` / disc VU / 中。
  2026-11-20 対応: cid_scope_token + prefixed描画、audit id も cid付与、StoredValue化。
- [x] **一覧カードの監査取得をトグル時のみへ削減** — 根拠 `client/src/lib.rs:1543-1582` / disc VU / 中。
  2026-11-20 対応: IntersectionObserver は真因ではないため使わず、監査 GET を show_audit=true 初回
  遷移時のみへ移動（audit_fetched_cid フラグを await 前に設定）。本文 GET は従来どおり。
  前回の real-api 失敗は他 spec との並走が真因で既に 2 段階実行で解消済み。
  2026-11-20 吟味の結果見送り: A/B で全件並走時に real-api 4件が /auth/verify タイムアウトで
  失敗したが、単独実行では差分の有無にかかわらず成功。真の原因は他 spec との並走による
  実サーバー競合で IntersectionObserver 差分とは非因果（ci-e2e.sh で real-api 単独実行へ
  分離して解消）。遅延ロード自体は再検討候補として残す。
- [x] **アップロード失敗を HTTP ステータス別固定文言へ** — 根拠 `client/src/lib.rs:1825-1826` / disc VU / 中。
  2026-11-20 対応: `upload_error_message` の4分岐（401=再ログイン / 413=サイズ超過 /
  その他=`Failed to upload content (HTTP {status}).` / None=`Network error uploading content.`）を
  TEST_SPECIFICATION / DETAILED_DESIGN / E2E (`upload.spec.ts`) の確定文言へ整合。
- [x] **価格 parse 失敗の 0 円化を防止し dedicated エラー** — 根拠 `client/src/lib.rs:1873-1880` / disc VU / 中。
  2026-11-20: parse_price_input + valueAsNumber で対応済み（Round 7）。
  前回の親判断（R9 で再確認）: `price_range_error` はテスト内ヘルパー
  （`client/src/lib.rs:2676-2705`）のみに留め、本番の `sign_and_upload` には接続しない。
  発掘エージェントは「E2E を変更したなら本番へ接続すべき」と指摘するが、価格境界 E2E は
  0 / 1000001 を丸めずに送ってサーバー（モックが同じ境界を模す）の拒否を確認する契約であり、
  接続するとクライアント側で弾かれてサーバー拒否を確認する契約が壊れる。
  E2E 契約維持のための意図的な未接続であり、E2E 側の契約変更がない限り接続しない。
- [x] **日本語見出し slug を Unicode 対応へ** — 根拠 `client/src/lib.rs:261-273` / disc VU / 中。
  2026-11-20 対応: is_alphanumeric + to_lowercase再フィルタ（U+0130対策）。
- [x] **MET ID 衝突（仕様 NEUT-URL-02/03 vs E2E MET-02/03）を解消** — 根拠 `e2e/tests/metrics.spec.ts:206` / disc TQ / 中。
  2026-11-20 対応: E2E の test 名を `NEUT-URL-02` / `NEUT-URL-03` へ改名し、TEST_SPECIFICATION の表・シナリオ記述も改名済み名へ整合。
- [x] **オーファン ゲート ID（EXPORT-12, PAY-06〜08）を整理** — 根拠 `docs/TEST_SPECIFICATION.md:194,209` / disc TQ / 中。
  2026-11-20 対応: TEST_SPECIFICATION の実 ID（EXPORT-09/10、PAY-01/04）へ統一し、
  TASK_INVENTORY の旧 ID 記述も置換済み。
- [x] **価格境界 E2E の送信検証（モック応答）** — disc TQ / 中（R5-TS01 と同一、統合済み）。
  2026-11-20: upload.spec.ts の0/1000001/1000000送信で対応済み。`/content/upload` は
  `page.route` + `route.fulfill` によるモック応答であり、実サーバーへの送信ではない
  （R9 で「実送信」表現を是正）。境界判定は実サーバーと同じ <0 / >1000000 をモックで模す。

### 2026-11-19 全体レビューで追加（低）

- [x] **UI 文言を日本語へ統一（英語・内部トークン混在）** — 根拠 `client/src/lib.rs:69-70,1094-1097` / R5-UX01 / 低。
  2026-11-20 対応: E2E アサート文言は維持、内部トークン/進行状態10箇所を日本語化。
  aria-label を可視文言へ整合（Label in Name）、Processing 否定アサートをE2E側も更新。
- [x] **ナビゲーションへ aria-current を付与** — 根拠 `client/src/lib.rs:836-855` / R5-UX01 / 低。
- [x] **SPA ビュー切替で document.title を更新** — 根拠 `client/src/lib.rs:824` / R5-UX01 / 低。
- [x] **データ表へ caption と th scope** — 根拠 `client/src/lib.rs:1993-2001` / R5-UX01 / 低。
- [x] **canvas へ role=img/aria-label** — 根拠 `client/src/lib.rs:1599-1600` / R5-UX01 / 低。
- [x] **PRODUCT 名と (Rust) 表記を統一** — 根拠 `client/index.html:6` / R5-UX01 / 低。
- [x] **verify_backup/verify_audit_export のヘルプへ DATABASE_TOKEN 契約** — 根拠
  `server/src/bin/verify_backup.rs:12` / disc FG / 低。
- [x] **doctor --strict --help 併用を他 CLI と整合** — 根拠 `server/src/bin/doctor.rs:43-50` / disc FG / 低。
- [x] **README に運用 CLI 案内を追加** — 根拠 `README.md:34-87` / disc FG / 低。
- [x] **ENV_LOCK の読み手保護を設定注入へ** — 根拠 `server/src/tests.rs:87-108` / R5-TS01 / 低。
- [x] **定期 finalize テストの固定スリープを同期チャネルへ** — 根拠 `server/src/tests.rs:15490-15564` / R5-TS01 / 低。
- [x] **NEUT-URL-03 再送抑制 E2E の quiescence 待ち** — 根拠 `e2e/tests/metrics.spec.ts:227-252` / R5-TS01 / 低。

## 完了

- [x] todo をプロジェクト内（`todo.md`）へ配置し、グローバル AGENTS に運用を明記（2026-11-17）
- [x] 6パス・クロスレビューの統合結果を P0/P1/P2 として本ファイルへ転記（2026-11-17）
- [x] R2-09: `get_content` を `status = 'Approved'` で絞り、Reported/Rejected を 404 化（2026-11-17）
- [x] 未コミット変更のドキュメント反映（2026-11-18）: メトリクス最外側化・決済 bind 署名 v2・監査CLI硬化を
  DETAILED_DESIGN / OPERATIONAL_POLICY / TEST_SPECIFICATION / TASK_INVENTORY / AUDIT_EXPORT_RUNBOOK へ記載。
  E2E 定義は40件のまま（今回の追加はサーバー側テスト5件）。git commit/push は親エージェントが実施。
- [x] 3CLIの自動テスト追加のドキュメント反映（2026-11-18）: doctor / verify_audit_export /
  verify_backup の純粋関数化・`--expect-root`・`--database-token` 拒否・sidecar fail-closed と
  各24/17/17テストを TEST_SPECIFICATION（CLI-01〜03 ゲート）・DETAILED_DESIGN・
  AUDIT_EXPORT_RUNBOOK・BACKUP_RESTORE_RUNBOOK・TASK_INVENTORY へ反映。
  E2E 定義は40件のまま（全てサーバー側 bin テスト）。frontmatter 日時は `date` 実測値へ更新。
  git commit/push は親エージェントが実施。
- [x] ネットワーク hardening のドキュメント反映（2026-11-18）: SSRF リダイレクト無効化
  （`Policy::none()`、3xx フェイルオーバー、2件）、XFF 追記型/上書き型の解釈と
  IPv4-compatible（`::a.b.c.d`）拒否（11件）、`doctor --strict` の
  `ALLOW_IPV4_LOCALHOST` / `TRUSTED_PROXY_CIDRS` 警告（13カテゴリ・24テスト）を
  DETAILED_DESIGN / OPERATIONAL_POLICY / TEST_SPECIFICATION / INFRA_NETWORK /
  TASK_INVENTORY へ記載。E2E は40件のまま。frontmatter 日時は `date` 実測値へ更新。
  git commit/push は親エージェントが実施。
- [x] 年齢ゲート共通化・TZ ローカル日付・`/me/export` 読み取りトランザクションのドキュメント反映
   （2026-11-18）: 実コードを grep して確定した値のみを DETAILED_DESIGN / AGE_VALIDATION_POLICY /
   OPERATIONAL_POLICY / TEST_SPECIFICATION / TASK_INVENTORY へ記載。新規テスト5件は
   AGE-03 / AGE-04 / EXPORT-09 / EXPORT-10 の各ゲートへ反映し、E2E 定義は40件のまま。
   frontmatter 日時は `date` 実測値へ更新。git commit/push は親エージェントが実施。
- [x] 監査マスク・投票署名 v2・価格 NULL・エクスポート解析のドキュメント反映（2026-11-18）:
   実コード（`server/src/lib.rs` / `server/src/tests.rs` / `client/src/lib.rs`）を grep して確定した
   値のみを DETAILED_DESIGN / OPERATIONAL_POLICY / TEST_SPECIFICATION / TASK_INVENTORY /
   ADR-0004 へ記載。新規テスト7件（監査マスク1件・投票 v2 4件・価格 NULL 1件・クライアント解析1件）は
   AUDIT-03 / MOD-12 / CONTENT-10 / EXPORT-11 の各ゲートへ反映し、E2E 定義は40件のまま。
   frontmatter 日時は `date` 実測値へ更新。git commit/push は親エージェントが実施。
- [x] 敵対的レビュー指摘（期限 TOCTOU・旧設計記述）の対応（2026-11-18）:
   `verify_order` が検証 I/O 完了後に tx 内の最新 `expires_at` を再判定し、期限切れなら
   EXPIRED 更新をコミットして400を返す（FINALIZED へ進ませない）。回帰テスト
   `test_payment_verify_rechecks_expiry_after_verification` を追加し、再判定削除の mutation で
   失敗することを確認（一時変更は復元・sha256 一致）。DETAILED_DESIGN / TEST_SPECIFICATION の
   旧設計の無ロック記述を現行実装（`begin_write_tx`）へ是正し、直近の5テスト
   （export lock 1・決済期限2・固定アドレス2）と新規テストを TEST_SPECIFICATION へ反映。
   TASK_INVENTORY も対応済みへ更新。E2E 件数は37件で統一（旧表記を是正）。
   frontmatter 日時は `date` 実測値へ更新。git commit/push は親エージェントが実施。

## メモ

過去のレビューラウンドログ・メモ（旧 863 行目以降）は [docs/todo-memo-archive.md](docs/todo-memo-archive.md) に移動しました。
