# Documentation

## Requirements and design

* [Requirements definition](REQUIREMENTS_DEFINITION.md) - 目的・成功条件・対象範囲。
* [Requirements specification](REQUIREMENTS_SPECIFICATION.md) - 機能・非機能要件。
* [Basic design](BASIC_DESIGN.md) - 基本方針と論理設計。
* [Detailed design](DETAILED_DESIGN.md) - API・データ設計・未実装事項。
* [Architecture diagram](ARCHITECTURE_DIAGRAM.md) - 目標構成と現行構成。
* [ADR index](adr/index.md) - 設計判断。
* [FSL formal specifications](../specs/fsl/README.md) - ADR-0003（JPYC 決済）・ADR-0004（モデレーション手続）の FSL 5 形式仕様と検証手順。

## Operations and assurance

* [Operational policy](OPERATIONAL_POLICY.md) - 運用方針と本番化条件。
* [Backup and restore runbook](BACKUP_RESTORE_RUNBOOK.md) - DB スナップショットの取得・検証・復旧手順。
* [Audit export runbook](AUDIT_EXPORT_RUNBOOK.md) - 署名付き監査エクスポートと第三者検証の手順。
* [Key rotation runbook](KEY_ROTATION_RUNBOOK.md) - 署名鍵と OIDC 検証鍵の無停止ローテーション・漏えい時対応。
* [Infrastructure and network](INFRA_NETWORK.md) - ネットワーク設計。
* [Age validation policy](AGE_VALIDATION_POLICY.md) - DEC-02採用方針・公開設定・実装制約。
* [Test specification](TEST_SPECIFICATION.md) - 回帰テストと受け入れ条件。
* [Dependency licenses](DEPENDENCY_LICENSES.md) - 実行時依存のライセンス棚卸しと再現手順。
* [Security advisories](SECURITY_ADVISORIES.md) - RUSTSEC 勧告の到達可能性と対応方針。
* [Review report](REVIEW_REPORT.md) - クロスレビュー結果。
* [Documentation status](DOCUMENT_STATUS.md) - 確定済み方針と本番化前の未決事項。
* [Handoff](HANDOFF.md) - 別端末で再開するための現状と残タスク。
* [Task inventory](TASK_INVENTORY.md) - 現状を基に洗い出した残タスク・未決事項・検証ギャップ。
* [Unknown tasks investigation](UNKNOWN_TASKS_INVESTIGATION.md) - エージェントチームによる6パス調査と統合結果。
