#!/usr/bin/env bash
# ドキュメント記載の数値（E2E件数 / doctorチェック数 / migration範囲 / CLI bin テスト数）と
# Rust テスト名が実コードと乖離していないことを検査する回帰スクリプト。
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

failures=0

# 期待値（実コードから算出）と記載値（ドキュメントから抽出）を比較する。
# 差分があれば「期待値 vs 記載値」を stderr へ出し、failures を増やす。
assert_numbers_match() {
	local label="$1" expected="$2" documented="$3"
	if [[ "$expected" == "$documented" ]]; then
		echo "PASS ${label}: ${expected}"
	else
		echo "FAIL ${label}: expected=${expected} documented=${documented}" >&2
		failures=$((failures + 1))
	fi
}

# 対象行から "<数> check(s)" の数値だけを抽出する（他形式は無視）。
extract_checks() {
	grep -oE '[0-9]+ check\(s\)' <<<"$1" | grep -oE '[0-9]+' | head -n1 || true
}

# E2E spec の test( 件数を数える（コメント行は除外）。
count_e2e_tests() {
	awk '
		/^[[:space:]]*\/\// { next }
		/^[[:space:]]*\*\// { in_block = 0; next }
		/^[[:space:]]*\*/ { if (in_block) next }
		/^[[:space:]]*\/\*/ { in_block = 1; next }
		{ print }
	' "$1" | grep -Ec '(^|[^.[:alnum:]_])test\(' || true
}

# test.only / test.skip / test.fixme と describe 単位のフォーカスを検出（CI の全テスト実行前提を守る）。
# count_e2e_tests は test( のみを数えるため、これらは件数に含まれない。
focused_tests="$(grep -rEn '(^|[^.[:alnum:]_])(test|test\.describe)\.(only|skip|fixme)\(' e2e/tests/*.spec.ts || true)"
if [[ -n "$focused_tests" ]]; then
	echo "FAIL focused/skipped E2E tests found:" >&2
	echo "$focused_tests" >&2
	failures=$((failures + 1))
fi

# --- 1. E2E 件数 ----------------------------------------------------------
spec="docs/TEST_SPECIFICATION.md"
e2e_total="$(for f in e2e/tests/*.spec.ts; do count_e2e_tests "$f"; done | awk -F: '{s+=$1} END {print s+0}')"

measured_line="$(grep -m1 '実測は全[0-9][0-9]*件' "$spec" || true)"
measured_n="$(grep -oE '実測は全[0-9]+件' <<<"$measured_line" | grep -oE '[0-9]+' | head -n1 || true)"
assert_numbers_match "e2e total" "$e2e_total" "$measured_n"

# --- 1b. E2E 総数表記の古い件数検出（未注記は fail-closed） ----------------
# 走査対象は TEST_SPECIFICATION.md（$spec）のみ。他ドキュメントは対象外だが、
# 「全て注記済みで実害なし」という前提は実態と一致しない:
# HANDOFF.md の旧総数（当時 9 件 / 65 件 / 66 件）と
# UNKNOWN_TASKS_INVESTIGATION.md の旧割合（当時 9/35 件・分母 10 件）は
# 注記（当時 / 履歴）が付くのみで現行値へ更新されていなかった。
# 両文書には「現在値は TEST_SPECIFICATION を参照」の注記を付けて対処し、
# 本ゲートの走査対象・ロジックは変更しない。現行値は TEST_SPECIFICATION を正とする。
# フルスイートの E2E 総数を示す文脈（"定義数はN件" / "実測は全N件"）の数値を走査し、
# 実測値（e2e_total / measured_n）と異なる数値には同じ行の注記
# （当時 / 旧 / 履歴 / 当初）を要求する。注記が無ければ FAIL。
# 注記語は古い件数の直前に置かれるものだけを許容し、"現在" は救済語に含めない。
# 個別 spec の内訳件数・テスト名/パス内の数値・セクション6で照合済みの
# 個別 spec 実行例コメント件数は総数文脈ではないため、総数キーワード直後の
# 数値（注記語の長さに上限なし） only を抽出し、注記判定も同じマッチに対して行う。
# 外側の行走査と内側のマッチ抽出は同一パターン変数を共有し、パターンが一致する行の
# 取りこぼしはない。修飾語の長さに上限を設けないため、長い注記付きの行も走査対象になる。
total_count_pattern='(定義数は|実測は全)[^0-9]*[0-9]+[[:space:]]*件'
while IFS= read -r total_entry; do
	[[ -z "$total_entry" ]] && continue
	line_no="${total_entry%%:*}"
	line_body="${total_entry#*:}"
	while IFS= read -r total_match; do
		[[ -z "$total_match" ]] && continue
		# マッチ部分だけから数値を取り、注記も同じマッチ部分で判定する
		# （行全体だと他セルの注記に誤って救われるため）。
		total_n="$(grep -oE '[0-9]+' <<<"$total_match" | head -n1 || true)"
		[[ -z "$total_n" ]] && continue
		[[ "$total_n" == "$e2e_total" || "$total_n" == "$measured_n" ]] && continue
		if grep -qE '当時|旧|履歴|当初' <<<"$total_match"; then
			continue
		fi
		echo "FAIL e2e stale total @ ${spec}:${line_no}: ${total_n} vs ${e2e_total} without annotation" >&2
		failures=$((failures + 1))
	done < <(
		printf '%s\n' "$line_body" |
			grep -oE "$total_count_pattern" ||
			true
	)
done < <(grep -nE "$total_count_pattern" "$spec" || true)

# 内訳は「実測は全...件」から「この内訳は...」までの行に限定して抽出する。
breakdown_block="$(awk '/実測は全[0-9]+件/{inside=1} inside{print} /この内訳は/{inside=0}' "$spec")"

# ドキュメント内訳は "<label> <count>"（例: auth 2 / build-gate 1）で書かれる。
# 行の順序に依存せず label -> count の連想配列へパースする。
declare -A documented_breakdown=()
while IFS= read -r pair; do
	[[ -z "$pair" ]] && continue
	documented_breakdown["${pair%% *}"]="${pair##* }"
done < <(grep -oE '[A-Za-z0-9][A-Za-z0-9_-]* [0-9]+' <<<"$breakdown_block" || true)

# ラベルは e2e/tests/*.spec.ts の basename（.spec.ts を除く）から動的生成する。
# 固定配列だと新規 spec 追加時にドキュメント側の新ラベルが照合されず誤 FAIL になる。
mapfile -t e2e_labels < <(
	for spec_file in e2e/tests/*.spec.ts; do
		[[ -f "$spec_file" ]] || continue
		name="${spec_file##*/}"
		printf '%s\n' "${name%.spec.ts}"
	done | sort
)

# ドキュメント側に実 spec が存在しないラベルが残っていないことも照合する。
for label in "${!documented_breakdown[@]}"; do
	if [[ ! -f "e2e/tests/${label}.spec.ts" ]]; then
		echo "FAIL e2e breakdown: documented label '${label}' has no matching spec file" >&2
		failures=$((failures + 1))
	fi
done

breakdown_sum=0
for label in "${e2e_labels[@]}"; do
	documented="${documented_breakdown[$label]:-}"
	actual="$(count_e2e_tests "e2e/tests/${label}.spec.ts")"
	assert_numbers_match "e2e ${label}" "$actual" "$documented"
	# 先頭ゼロ付き数値を8進数として解釈しないよう 10# を付ける。
	breakdown_sum=$((breakdown_sum + 10#${documented:-0}))
done
assert_numbers_match "e2e breakdown sum" "$e2e_total" "$breakdown_sum"

# 複数ファイルにまたがるパターン一致行数の総和を返す（SC2126 回避・pipefail 安全）。
count_matches_in_files() {
	local pattern="$1"
	shift
	{ grep -chE "$pattern" "$@" || true; } | awk '{ sum += $1 } END { print sum + 0 }'
}

# --- 2. doctor チェック数 -------------------------------------------------
# server/src/bin/doctor/ ディレクトリ分割（存在しない場合は単一ファイルへフォールバック）を
# 決定論的なソート順で走査する。
declare -a doctor_rs_files=()
if [[ -d "server/src/bin/doctor" ]]; then
	mapfile -t doctor_rs_files < <(find server/src/bin/doctor -type f -name '*.rs' | LC_ALL=C sort)
elif [[ -f "server/src/bin/doctor.rs" ]]; then
	doctor_rs_files=("server/src/bin/doctor.rs")
fi

# コメント行の "results.push" を数えないよう、行頭（空白 + results.push(）に限定する。
if ((${#doctor_rs_files[@]} > 0)); then
	doctor_checks="$(count_matches_in_files '^[[:space:]]*results\.push\(' "${doctor_rs_files[@]}")"
else
	doctor_checks=""
fi
doctor_lines="$(grep -rnE --include='*.md' '[0-9]+ check\(s\)' docs || true)"
if [[ -z "$doctor_lines" ]]; then
	echo "FAIL doctor check(s): no documented 'N check(s)' line found in docs" >&2
	failures=$((failures + 1))
fi
while IFS= read -r doc_line; do
	[[ -z "$doc_line" ]] && continue
	loc="$(cut -d: -f1,2 <<<"$doc_line")"
	assert_numbers_match "doctor check(s) @ ${loc}" "$doctor_checks" "$(extract_checks "$doc_line")"
done <<<"$doctor_lines"

# --- 3. migration 範囲 ----------------------------------------------------
# shellcheck disable=SC2012
migration_count="$(ls server/migrations/*.sql | wc -l | tr -d '[:space:]')"
design="docs/DETAILED_DESIGN.md"
range_line="$(grep -m1 '番号付きSQL' "$design" || true)"
range_nums="$(grep -oE '[0-9]{3}_[[:alnum:]_]+\.sql' <<<"$range_line" | grep -oE '^[0-9]{3}' || true)"
range_start="$(sort -n <<<"$range_nums" | head -n1)"
range_end="$(sort -n <<<"$range_nums" | tail -n1)"
if [[ -z "$range_start" || -z "$range_end" ]]; then
	echo "FAIL migration range: no 'NNN_name.sql 〜 NNN_name.sql' description in ${design}" >&2
	failures=$((failures + 1))
else
	# 先頭ゼロ付きの番号を8進数として解釈しないよう 10# を付ける
	documented_count=$((10#$range_end - 10#$range_start + 1))
	assert_numbers_match "migration range ${range_start}-${range_end}" "$migration_count" "$documented_count"
fi

# --- 4. Rust テスト名の照合 -----------------------------------------------
# ドキュメント側の `test_<name>` トークンが実コードの `fn test_<name>` に
# 存在するかを照合する。rename された古い名前がドキュメントに残ると FAIL。
# 実コード側は `fn test_` で走査するため `test_http_client` / `test_key_pair`
# 等のヘルパー関数も実在として扱う（誤検知を避けるため意図的に残す）。

# 抽出上の誤検知だけを最小限定で除外する。
# - test_config: `proptest_config(...)` から `test_config` が部分一致する（L529）
# - test_state: `rate_limit_test_state(...)` から `test_state` が部分一致する（L990）
# - test_jwt_verification_keys_json_: `test_jwt_verification_keys_json_*` の
#   ワイルドカード抽出尾（L147）。実コード側の `..._keys_from_env_verification_keys_json_*` とは別物。
# - test_: セクション6のクライアント一覧表の説明文 "`test_` 接頭辞" トークン。fn 名ではない。
# - test_generation_response_is_applied: セクション6の `only_latest_generation_response_is_applied`
#   からセクション4の部分一致抽出が生むトークン。実 fn 名は only_latest_... 側。
declare -A doc_test_exclusions=(
	[test_config]=1
	[test_state]=1
	[test_jwt_verification_keys_json_]=1
	[test_]=1
	[test_generation_response_is_applied]=1
)

mapfile -t doc_test_names < <(
	while IFS= read -r name; do
		[[ -z "$name" ]] && continue
		[[ -n "${doc_test_exclusions[$name]:-}" ]] && continue
		printf '%s\n' "$name"
	done < <(grep -oE 'test_[a-z0-9_]+' "$spec" | sort -u || true)
)

# 実在テスト名集合を作る（関数シグネチャの `fn ` を除去）。
# server/src/ 配下には bin/ も含まれるが、各 bin の #[test] fn を明示的にも走査し取りこぼしを防ぐ。
declare -A code_test_names=()
while IFS= read -r name; do
	[[ -z "$name" ]] && continue
	code_test_names["$name"]=1
done < <(
	{
		grep -rhoE 'fn test_[a-z0-9_]+' server/src/ common/src/ client/src/ || true
		for bin_dir in server/src/bin common/src/bin client/src/bin; do
			[[ -d "$bin_dir" ]] || continue
			grep -rhoE 'fn test_[a-z0-9_]+' "$bin_dir" || true
		done
	} | sed -E 's/^fn //' | sort -u
)

for name in "${doc_test_names[@]}"; do
	if [[ -z "${code_test_names[$name]:-}" ]]; then
		echo "FAIL test name: '${name}' is documented in ${spec} but not found in source" >&2
		failures=$((failures + 1))
	fi
done

# --- 5. bin テスト数の照合 -------------------------------------------------
# 7 bin（backup_db / doctor / restore_db / sign_audit_export / verify_audit_export /
# verify_audit_log / verify_backup）の #[test] / #[tokio::test] の実数を grep -c で数え、
# TEST_SPECIFICATION と両 Runbook の記載件数（<bin> <N>件 / <bin> <N>テスト）と照合する。
# 一方向のみ: ドキュメント側の記載が実コードとずれていれば FAIL とし、実コード側の
# 全テストがドキュメントへ載っていることは要求しない（履歴表記と衝突しないため）。
# 内訳・増分表記（"当初17件" / "追加4件" / "追加警告 2件" / "時点17件" 等）は総数ではないため、
# 抽出マッチだけを見て履歴判定し、そのマッチだけを除外する（行全体は落とさない）。
# 同じ行に旧件数と現行件数が同居しても現行側は照合対象に残る。総数行の括弧内にある
# "既存29件" 等は <bin> 直後ではないため抽出されず、誤抽出されない。
# 「計N件/テスト」は総数表記なので最優先で採用する。内訳キーワード
# （の / 含む / ＋）に隣接する数値は内訳として除外する。
# これにより AUDIT_EXPORT_RUNBOOK の
# "12テスト（...2件含む）と ...5テスト（計17テスト）" では 17 が採れる。
doc_bin_counts() {
	local bin="$1"
	local doc token match num total
	{
		for doc in "$spec" docs/BACKUP_RESTORE_RUNBOOK.md docs/AUDIT_EXPORT_RUNBOOK.md docs/TASK_INVENTORY.md; do
			[[ -f "$doc" ]] || continue
			while IFS= read -r token; do
				[[ -z "$token" ]] && continue
				# 「計N件/テスト」は内訳ではなく総数なので最優先で採る。
				total="$(grep -oE '計[0-9]+(件|テスト)' <<<"$token" | grep -oE '[0-9]+' | head -n1 || true)"
				if [[ -n "$total" ]]; then
					printf '%s\n' "$total"
					continue
				fi
				while IFS= read -r match; do
					[[ -z "$match" ]] && continue
					# 履歴語彙は数値に隣接する場合だけ除外し、現行総数は誤除外しない。
					if grep -qE '(当初|旧|追加|時点)[^0-9]{0,4}[0-9]+(件|テスト)(含む|＋)?$' <<<"$match"; then
						continue
					fi
					# 内訳キーワード（の / 含む / ＋）に隣接する数値は総数ではない。
					if grep -qE 'の[^0-9]{0,4}[0-9]+(件|テスト)(含む|＋)?$|[0-9]+(件|テスト)(含む|＋)$' <<<"$match"; then
						continue
					fi
					# <bin> 直後の数値だけを採る（前方の数値を誤採用しない）。
					num="$(grep -oE '[0-9]+' <<<"$match" | head -n1 || true)"
					if [[ -n "$num" ]]; then
						printf '%s\n' "$num"
					fi
				done < <(grep -oE "${bin}[^0-9]*[0-9]+(件|テスト)(含む|＋)?" <<<"$token" || true)
			done < <(grep -E "${bin}[^0-9]*[0-9]+(件|テスト)" "$doc" || true)
		done
	} | sort -u || true
}

# DETAILED_DESIGN.md の CLI 表から「テスト数」列（3列目）の総数を取り出す。
# 行形式: | `doctor` | ... | 53（既存29＋...） | ... |
# 括弧内の内訳数（既存29 等）は総数ではないため、セルの先頭数値だけを採る。
doc_cli_table_count() {
	local bin="$1"
	awk -F'|' -v target="$bin" '
		{
			name = $2
			gsub(/^[[:space:]`,]+|[[:space:]`,]+$/, "", name)
			if (name != target) next
			cell = $4
			gsub(/^[[:space:]]+|[[:space:]]+$/, "", cell)
			if (match(cell, /^[0-9]+/)) {
				print substr(cell, 1, RLENGTH)
				exit
			}
		}
	' "$design" || true
}

# server/src/bin/*.rs と server/src/bin/*/main.rs の実体を列挙し、bin 名へ変換する。
# 既知 7 bin は従来どおり照合し、新規 bin（既知一覧に無いもの）は未知 bin として
# 既存の unknown bin 分岐を再利用して fail-closed に FAIL させる。
mapfile -t bin_names < <(
	{
		for bin_file in server/src/bin/*.rs; do
			[[ -f "$bin_file" ]] || continue
			name="${bin_file##*/}"
			printf '%s\n' "${name%.rs}"
		done
		for bin_main in server/src/bin/*/main.rs; do
			[[ -f "$bin_main" ]] || continue
			dir="${bin_main%/main.rs}"
			printf '%s\n' "${dir##*/}"
		done
	} | sort -u
)

for bin_name in "${bin_names[@]}"; do
	bin_files=()
	case "$bin_name" in
	backup_db) bin_files=("server/src/bin/backup_db.rs") ;;
	doctor) bin_files=("${doctor_rs_files[@]}") ;;
	restore_db) bin_files=("server/src/bin/restore_db.rs") ;;
	sign_audit_export) bin_files=("server/src/bin/sign_audit_export.rs") ;;
	verify_audit_export) bin_files=("server/src/bin/verify_audit_export.rs") ;;
	verify_audit_log) bin_files=("server/src/bin/verify_audit_log.rs") ;;
	verify_backup) bin_files=("server/src/bin/verify_backup.rs") ;;
	*)
		echo "FAIL unknown bin ${bin_name}" >&2
		failures=$((failures + 1))
		continue
		;;
	esac
	if ((${#bin_files[@]} > 0)); then
		actual_tests="$(count_matches_in_files '^[[:space:]]*#\[(tokio::)?test\]' "${bin_files[@]}")"
	else
		actual_tests=""
	fi

	# 既存どおり TEST_SPECIFICATION の記載件数（<bin> <N>件 / <bin> <N>テスト）を照合。
	documented_tests="$(doc_bin_counts "$bin_name")"
	if [[ -z "$documented_tests" ]]; then
		echo "FAIL ${bin_name} test count: no documented '<${bin_name}> <N>件' line found in ${spec}" >&2
		failures=$((failures + 1))
	else
		while IFS= read -r documented_n; do
			[[ -z "$documented_n" ]] && continue
			assert_numbers_match "${bin_name} test count" "$actual_tests" "$documented_n"
		done <<<"$documented_tests"
	fi

	# 追加: DETAILED_DESIGN.md の CLI テスト数表も実コードの #[test] 実数と照合する。
	design_n="$(doc_cli_table_count "$bin_name")"
	if [[ -z "$design_n" ]]; then
		echo "FAIL ${bin_name} test count: no CLI table count found in ${design}" >&2
		failures=$((failures + 1))
	else
		assert_numbers_match "${bin_name} test count @ ${design}" "$actual_tests" "$design_n"
	fi
done

# --- 6. E2E 個別 spec 実行例の件数照合 -------------------------------------
# TEST_SPECIFICATION の `npm test -- <spec>.spec.ts # ...（N件...）` 実行例から
# 記載件数 N を取り出し、e2e/tests/<spec>.spec.ts の `test(` 定義数と照合する。
# 実行例はあるが件数表記がない spec（search / favorites / export 等）は対象外。
# 件数表記があるのに抽出できない場合は fail-closed で FAIL とする。
spec_example_lines="$(grep -E 'npm test -- [A-Za-z0-9_-]+\.spec\.ts[^#]*#' "$spec" || true)"
if [[ -z "$spec_example_lines" ]]; then
	echo "FAIL e2e spec example count: no 'npm test -- <spec>.spec.ts # ...' line found in ${spec}" >&2
	failures=$((failures + 1))
fi
while IFS= read -r example_line; do
	[[ -z "$example_line" ]] && continue
	spec_name="$(grep -oE 'npm test -- [A-Za-z0-9_-]+\.spec\.ts' <<<"$example_line" | head -n1 | awk '{print $NF}' || true)"
	spec_name="${spec_name%.spec.ts}"
	[[ -n "$spec_name" ]] || continue
	comment="${example_line#*#}"
	# 件数表記がなければ対象外（実行例はあるが件数を書いていない spec）。
	if ! grep -qE '[0-9]+件' <<<"$comment"; then
		continue
	fi
	# 総数を抽出する。複数内訳が並ぶ形（「...3件 + ...3件の計6件」）では
	# 「の計N件」を総数として優先し、それ以外は「（N件」を採る。
	documented_n="$(grep -oE 'の計[0-9]+件' <<<"$comment" | grep -oE '[0-9]+' | head -n1 || true)"
	if [[ -z "$documented_n" ]]; then
		documented_n="$(grep -oE '（[0-9]+件' <<<"$comment" | grep -oE '[0-9]+' | head -n1 || true)"
	fi
	if [[ -z "$documented_n" ]]; then
		echo "FAIL e2e spec example count @ ${spec_name}: count annotation found but no number extracted from '${comment}'" >&2
		failures=$((failures + 1))
		continue
	fi
	spec_file="e2e/tests/${spec_name}.spec.ts"
	if [[ ! -f "$spec_file" ]]; then
		echo "FAIL e2e spec example count @ ${spec_name}: no such file ${spec_file}" >&2
		failures=$((failures + 1))
		continue
	fi
	actual_n="$(count_e2e_tests "$spec_file")"
	assert_numbers_match "e2e spec example ${spec_name}" "$actual_n" "$documented_n"
done <<<"$spec_example_lines"

# --- 7. CLI-01 群内訳テーブルの件数合計照合 ---------------------------------
# TEST_SPECIFICATION の CLI-01 群テーブル（| 群 | 件数 | テスト名 |）から件数列を抽出し
# 合計して、doctor.rs の実 #[test] 数と照合する。CLI-02/03 の同名テーブルは対象外
# （CLI-01 見出しから次の CLI 見出しまでに限定）。抽出失敗は fail-closed で FAIL。
doctor_group_sum="$(
	awk -F'|' '
		/^#### CLI-01:/ { in_cli = 1 }
		in_cli && /^#### CLI-0[23]:/ { exit }
		in_cli && /^\| *群 *\|/ { in_table = 1; next }
		in_table && /^\|/ {
			cell = $3
			gsub(/^[[:space:]]+|[[:space:]]+$/, "", cell)
			if (cell ~ /^[0-9]+$/) { sum += cell; n++ }
			next
		}
		in_table && n > 0 { exit }
		END { if (n > 0) print sum }
	' "$spec" || true
)"
if [[ ! "$doctor_group_sum" =~ ^[0-9]+$ ]]; then
	echo "FAIL doctor group breakdown: no valid CLI-01 '| 群 | 件数 |' table in ${spec}" >&2
	failures=$((failures + 1))
else
	if ((${#doctor_rs_files[@]} > 0)); then
		doctor_test_total="$(count_matches_in_files '^[[:space:]]*#\[(tokio::)?test\]' "${doctor_rs_files[@]}")"
	else
		doctor_test_total=""
	fi
	assert_numbers_match "doctor group breakdown sum" "$doctor_test_total" "$doctor_group_sum"
fi

# 群テーブルのテスト名列（バッククォート `name` トークン）と doctor.rs の
# #[test] / #[tokio::test] 付き fn 名を双方向に照合する（CLI bin 用の独立ゲート）。
# セクション4の `fn test_` 走査・除外ロジックは変更せず、ここでは doctor.rs のみを対象にする。
# 重複・欠落・typo・属性の無い同名 fn は fail-closed で FAIL。
cli01_group_name_cells="$(
	awk -F'|' '
		/^#### CLI-01:/ { in_cli = 1 }
		in_cli && /^#### CLI-0[23]:/ { exit }
		in_cli && /^\| *群 *\|/ { in_table = 1; next }
		in_table && /^\|/ {
			cell = $3
			gsub(/^[[:space:]]+|[[:space:]]+$/, "", cell)
			if (cell ~ /^[0-9]+$/) { print $4; printed++ }
			next
		}
		in_table && printed > 0 { exit }
	' "$spec" || true
)"

# 抽出した全名（重複を含む）を配列へ保持し、一意名との比較で重複を検出する。
mapfile -t cli01_all_names < <(
	printf '%s\n' "$cli01_group_name_cells" |
		# バッククォートは 16 進エスケープ (\x60) で表現し shellcheck のトークン解釈を避ける。
		grep -oE $'\x60[A-Za-z0-9_]+\x60' |
		tr -d '`' || true
)

declare -A cli01_doc_test_names=()
for name in "${cli01_all_names[@]}"; do
	[[ -z "$name" ]] && continue
	cli01_doc_test_names["$name"]=1
done

# 同名が 2 回以上載ると一意名が減るため、抽出件数と一意件数を比較して FAIL とする。
if ((${#cli01_all_names[@]} != ${#cli01_doc_test_names[@]})); then
	echo "FAIL doctor group test names: duplicates (extracted ${#cli01_all_names[@]}, unique ${#cli01_doc_test_names[@]})" >&2
	failures=$((failures + 1))
fi

# 一意名の数は群「件数」列の合計（doctor_group_sum）と一致しなければならない（欠落検出）。
if [[ "$doctor_group_sum" =~ ^[0-9]+$ ]] && ((${#cli01_doc_test_names[@]} != doctor_group_sum)); then
	echo "FAIL doctor group test names: ${#cli01_doc_test_names[@]} unique vs sum ${doctor_group_sum} in ${spec}" >&2
	failures=$((failures + 1))
fi

# 実コード側は #[test] / #[tokio::test] が付いた fn 名のみを集合にする。
# 属性行・空行・コメントを飛ばし、直後の fn を awk で拾う（ヘルパー fn は除外）。
declare -A doctor_test_fn_names=()
if ((${#doctor_rs_files[@]} > 0)); then
	while IFS= read -r name; do
		[[ -z "$name" ]] && continue
		doctor_test_fn_names["$name"]=1
	done < <(
		awk '
			FNR == 1 { pending = 0 }
			/^[[:space:]]*#\[(tokio::)?test\]/ { pending = 1; next }
			pending && /^[[:space:]]*$/ { next }
			pending && /^[[:space:]]*#\[/ { next }
			pending && /^[[:space:]]*\/\// { next }
			pending && /^[[:space:]]*(pub[[:space:]]+)?(async[[:space:]]+)?fn[[:space:]]/ {
				line = $0
				sub(/^[[:space:]]*(pub[[:space:]]+)?(async[[:space:]]+)?fn[[:space:]]+/, "", line)
				sub(/[^A-Za-z0-9_].*$/, "", line)
				if (line != "") { print line; pending = 0 }
				next
			}
			{ pending = 0 }
		' "${doctor_rs_files[@]}" | sort -u || true
	)
fi

if ((${#cli01_doc_test_names[@]} == 0)); then
	echo "FAIL doctor group test names: no backtick test name found in CLI-01 '| 群 | 件数 | テスト名 |' table in ${spec}" >&2
	failures=$((failures + 1))
fi
if ((${#doctor_test_fn_names[@]} == 0)); then
	echo "FAIL doctor #[test] names: no #[test]/#[tokio::test] fn found in server/src/bin/doctor" >&2
	failures=$((failures + 1))
fi

# 双方向の集合差を検証する（ドキュメント側のみ・実コード側のみの名前は共に FAIL）。
if ((${#cli01_doc_test_names[@]} > 0 && ${#doctor_test_fn_names[@]} > 0)); then
	for name in "${!cli01_doc_test_names[@]}"; do
		if [[ -z "${doctor_test_fn_names[$name]:-}" ]]; then
			echo "FAIL doctor group test name: '${name}' in CLI-01 table but no #[test] fn in server/src/bin/doctor" >&2
			failures=$((failures + 1))
		fi
	done
	for name in "${!doctor_test_fn_names[@]}"; do
		if [[ -z "${cli01_doc_test_names[$name]:-}" ]]; then
			echo "FAIL doctor #[test] name: '${name}' in server/src/bin/doctor but not in CLI-01 table in ${spec}" >&2
			failures=$((failures + 1))
		fi
	done
fi

# --- 7b. CLI-02/03 群内訳テーブルの件数合計＋テスト名双方向照合 ---------------
# CLI-01 と同じ照合を CLI-02（verify_audit_export）/ CLI-03（verify_backup）へ拡張する。
# 上の CLI-01 ブロックとセクション5の bin 総数照合は変更せず、総数照合と併用する。
# テーブルが無い・件数不一致・名前の重複/欠落/typo・属性の無い同名 fn は fail-closed で FAIL。
check_cli_group_table() {
	local label="$1" heading_re="$2" bin_file="$3"
	local group_sum name_cells actual_tests name
	local -a all_names=()
	local -A doc_names=() code_names=()

	group_sum="$(
		awk -F'|' -v heading_re="$heading_re" '
			$0 ~ heading_re { in_cli = 1; next }
			in_cli && /^#### CLI-/ { exit }
			in_cli && /^\| *群 *\|/ { in_table = 1; next }
			in_table && /^\|/ {
				cell = $3
				gsub(/^[[:space:]]+|[[:space:]]+$/, "", cell)
				if (cell ~ /^[0-9]+$/) { sum += cell; n++ }
				next
			}
			in_table && n > 0 { exit }
			END { if (n > 0) print sum }
		' "$spec" || true
	)"
	if [[ ! "$group_sum" =~ ^[0-9]+$ ]]; then
		echo "FAIL ${label} group breakdown: no valid '| 群 | 件数 |' table in ${spec}" >&2
		failures=$((failures + 1))
		return
	fi
	actual_tests="$(grep -cE '^[[:space:]]*#\[(tokio::)?test\]' "$bin_file" || true)"
	assert_numbers_match "${label} group breakdown sum" "$actual_tests" "$group_sum"

	name_cells="$(
		awk -F'|' -v heading_re="$heading_re" '
			$0 ~ heading_re { in_cli = 1; next }
			in_cli && /^#### CLI-/ { exit }
			in_cli && /^\| *群 *\|/ { in_table = 1; next }
			in_table && /^\|/ {
				cell = $3
				gsub(/^[[:space:]]+|[[:space:]]+$/, "", cell)
				if (cell ~ /^[0-9]+$/) { print $4; printed++ }
				next
			}
			in_table && printed > 0 { exit }
		' "$spec" || true
	)"
	mapfile -t all_names < <(
		printf '%s\n' "$name_cells" |
			grep -oE $'\x60[A-Za-z0-9_]+\x60' |
			tr -d '`' || true
	)
	if ((${#all_names[@]} == 0)); then
		echo "FAIL ${label} group test names: no backtick test name in '| 群 | 件数 | テスト名 |' table in ${spec}" >&2
		failures=$((failures + 1))
	fi

	for name in "${all_names[@]}"; do
		[[ -z "$name" ]] && continue
		if [[ -n "${doc_names[$name]:-}" ]]; then
			echo "FAIL ${label} group test names: duplicate '${name}'" >&2
			failures=$((failures + 1))
		fi
		doc_names["$name"]=1
	done
	if ((${#all_names[@]} != ${#doc_names[@]})); then
		echo "FAIL ${label} group test names: duplicates (extracted ${#all_names[@]}, unique ${#doc_names[@]})" >&2
		failures=$((failures + 1))
	fi
	# 一意名の数は群「件数」列の合計と一致しなければならない（欠落検出）。
	if ((${#doc_names[@]} != group_sum)); then
		echo "FAIL ${label} group test names: ${#doc_names[@]} unique vs sum ${group_sum} in ${spec}" >&2
		failures=$((failures + 1))
	fi

	# 実コード側は #[test] / #[tokio::test] が付いた fn 名のみを集合にする（ヘルパー fn は除外）。
	while IFS= read -r name; do
		[[ -z "$name" ]] && continue
		code_names["$name"]=1
	done < <(
		awk '
			/^[[:space:]]*#\[(tokio::)?test\]/ { pending = 1; next }
			pending && /^[[:space:]]*$/ { next }
			pending && /^[[:space:]]*#\[/ { next }
			pending && /^[[:space:]]*\/\// { next }
			pending && /^[[:space:]]*(pub[[:space:]]+)?(async[[:space:]]+)?fn[[:space:]]/ {
				line = $0
				sub(/^[[:space:]]*(pub[[:space:]]+)?(async[[:space:]]+)?fn[[:space:]]+/, "", line)
				sub(/[^A-Za-z0-9_].*$/, "", line)
				if (line != "") { print line; pending = 0 }
				next
			}
			{ pending = 0 }
		' "$bin_file" | sort -u || true
	)
	if ((${#code_names[@]} == 0)); then
		echo "FAIL ${label} #[test] names: no #[test]/#[tokio::test] fn found in ${bin_file}" >&2
		failures=$((failures + 1))
	fi

	# 双方向の集合差を検証する（ドキュメント側のみ・実コード側のみの名前は共に FAIL）。
	for name in "${!doc_names[@]}"; do
		if [[ -z "${code_names[$name]:-}" ]]; then
			echo "FAIL ${label} group test name: '${name}' in table but no #[test] fn in ${bin_file}" >&2
			failures=$((failures + 1))
		fi
	done
	for name in "${!code_names[@]}"; do
		if [[ -z "${doc_names[$name]:-}" ]]; then
			echo "FAIL ${label} #[test] name: '${name}' in ${bin_file} but not in group table in ${spec}" >&2
			failures=$((failures + 1))
		fi
	done
}

check_cli_group_table "CLI-02 verify_audit_export" '^#### CLI-02:' server/src/bin/verify_audit_export.rs
check_cli_group_table "CLI-03 verify_backup" '^#### CLI-03:' server/src/bin/verify_backup.rs

# --- 8. backup-rotate expect_* 件数と他ドキュメントの照合 -------------------
# scripts/test-backup-rotate.sh の expect_failure / expect_success 呼び出し数を実測し、
# HANDOFF.md / TASK_INVENTORY.md の
# 「expect_failure N件＋expect_success M件、計K件」記載と照合する。
# 行が折り返されているため改行を空白へ結合してから3数値を抽出する。
# 抽出失敗・不一致は fail-closed で FAIL（実コード増減時にドキュメントは追随しない）。
backup_failure_actual="$(grep -c '^[[:space:]]*expect_failure[[:space:]]' scripts/test-backup-rotate.sh || true)"
backup_success_actual="$(grep -c '^[[:space:]]*expect_success[[:space:]]' scripts/test-backup-rotate.sh || true)"
backup_failure_actual="${backup_failure_actual:-0}"
backup_success_actual="${backup_success_actual:-0}"
backup_total_actual=$((backup_failure_actual + backup_success_actual))

# 折り返しを吸収するため改行を空白へ結合し、全マッチの3数値（failure/success/total）を抽出する。
# バッククォートは文字クラス（[^0-9]）に吸収させ、shellcheck のトークン解釈を避ける。
backup_expect_triple() {
	local doc="$1" joined match failure success total found=0 ok=1
	local re_failure='expect_failure[^0-9]*[0-9]+件'
	local re_success='expect_success[^0-9]*[0-9]+件'
	local re_total='計[0-9]+件'
	local pattern="${re_failure}[^0-9]*${re_success}[^0-9]*${re_total}"
	joined="$(tr '\n' ' ' <"$doc")"
	# head -n1 で先頭だけを採らず全マッチを走査し、3数値を1行ずつ返す。
	# 呼び出し側が全件を実測値と照合するため、1つでも古い値があれば FAIL になる。
	while IFS= read -r match; do
		[[ -n "$match" ]] || continue
		failure="$(grep -oE "$re_failure" <<<"$match" | grep -oE '[0-9]+' | head -n1 || true)"
		success="$(grep -oE "$re_success" <<<"$match" | grep -oE '[0-9]+' | head -n1 || true)"
		total="$(grep -oE "$re_total" <<<"$match" | grep -oE '[0-9]+' | head -n1 || true)"
		if [[ -z "$failure" || -z "$success" || -z "$total" ]]; then
			ok=0
			continue
		fi
		printf '%s %s %s\n' "$failure" "$success" "$total"
		found=1
	done < <(grep -oE "$pattern" <<<"$joined" || true)
	# マッチ0件・抽出失敗はいずれも fail-closed で FAIL とするため戻り値 1 を返す。
	((found > 0 && ok > 0)) || return 1
}

for cross_doc in docs/HANDOFF.md docs/TASK_INVENTORY.md; do
	if [[ ! -f "$cross_doc" ]]; then
		echo "FAIL backup expect_* counts: missing ${cross_doc}" >&2
		failures=$((failures + 1))
		continue
	fi
	if ! triples="$(backup_expect_triple "$cross_doc")" || [[ -z "$triples" ]]; then
		echo "FAIL backup expect_* counts: no 'expect_failure N件＋expect_success M件、計K件' in ${cross_doc}" >&2
		failures=$((failures + 1))
		continue
	fi
	# 全マッチを検証する（1件でも古い値があれば FAIL）。
	while IFS= read -r triple; do
		[[ -z "$triple" ]] && continue
		read -r doc_failure doc_success doc_total <<<"$triple"
		assert_numbers_match "backup expect_failure @ ${cross_doc}" "$backup_failure_actual" "$doc_failure"
		assert_numbers_match "backup expect_success @ ${cross_doc}" "$backup_success_actual" "$doc_success"
		assert_numbers_match "backup expect_total @ ${cross_doc}" "$backup_total_actual" "$doc_total"
	done <<<"$triples"
done

# --- 9. sign_audit_export の bin テスト数と TASK_INVENTORY の照合 ------------
# server/src/bin/sign_audit_export.rs の #[test] / #[tokio::test] 実数を実測し、
# TASK_INVENTORY.md の現行状態を謳う「bin 内にNテスト」行と照合する。
# 履歴表記（当時 / 旧 / 当初 / 履歴 / 日付付き）は除外してよい。
# 現行行が無い・抽出失敗・不一致は fail-closed で FAIL。
inventory="docs/TASK_INVENTORY.md"
sign_audit_bin="server/src/bin/sign_audit_export.rs"
sign_audit_actual="$(grep -cE '^[[:space:]]*#\[(tokio::)?test\]' "$sign_audit_bin" || true)"
# 行全体ではなく 'bin 内にNテスト' の直前30文字だけを見て履歴表記を除外する。
# grep -oE の .{0,30} が前方30文字へ限定するため行頭の切り詰めは不要で、行全体を渡す。
# これにより現行行の後半に便宜上 '旧' 等が入っても行ごと落ちることを防ぐ。
sign_audit_doc_lines="$(
	grep -nE 'bin[[:space:]]*内に[0-9]+[[:space:]]*テスト' "$inventory" |
		while IFS= read -r sa_line; do
			sa_token="$(grep -oE '.{0,30}bin[[:space:]]*内に[0-9]+' <<<"$sa_line" | head -n1 || true)"
			if grep -qE '当時|旧|当初|履歴|[0-9]{4}-[0-9]{2}-[0-9]{2}|20[0-9]{2}年' <<<"$sa_token"; then
				continue
			fi
			printf '%s\n' "$sa_line"
		done || true
)"
if [[ -z "$sign_audit_doc_lines" ]]; then
	echo "FAIL sign_audit_export bin tests: no current 'bin 内にNテスト' line in ${inventory}" >&2
	failures=$((failures + 1))
fi
while IFS= read -r sign_line; do
	[[ -z "$sign_line" ]] && continue
	loc="${sign_line%%:*}"
	documented="$(grep -oE 'bin[[:space:]]*内に[0-9]+' <<<"$sign_line" | grep -oE '[0-9]+' | head -n1 || true)"
	if [[ -z "$documented" ]]; then
		echo "FAIL sign_audit_export bin tests @ ${inventory}:${loc}: no number extracted" >&2
		failures=$((failures + 1))
		continue
	fi
	assert_numbers_match "sign_audit_export bin tests @ ${inventory}:${loc}" "$sign_audit_actual" "$documented"
done <<<"$sign_audit_doc_lines"

# --- 10. クライアント単体テスト一覧表の fn 名照合 -------------------------
# TEST_SPECIFICATION の「クライアント単体テスト（一覧表）」節のバッククォート名を
# 抽出し、client/src 配下の .rs の #[cfg(test)] mod の #[test] fn 名と
# doc→code の一方向で照合する（逆方向は要求しない）。
# 表が無い・抽出0件・実コード側の #[test] fn が0件は fail-closed で FAIL。
# 誤検知除外は既存の doc_test_exclusions（1行1根拠）を流用する。
client_section_heading='^## 6\. クライアント単体テスト（一覧表）'
client_section_present="$(grep -cE "$client_section_heading" "$spec" || true)"
if [[ "$client_section_present" -lt 1 ]]; then
	echo "FAIL client unit test table: no '## 6. クライアント単体テスト（一覧表）' heading in ${spec}" >&2
	failures=$((failures + 1))
fi

client_section="$(
	awk '
		/^## 6\. クライアント単体テスト（一覧表）/ { inside = 1; next }
		inside && /^## / { exit }
		inside { print }
	' "$spec" || true
)"

mapfile -t client_doc_test_names < <(
	printf '%s\n' "$client_section" |
		grep -oE $'\x60[A-Za-z0-9_]+\x60' |
		tr -d '`' |
		while IFS= read -r name; do
			[[ -z "$name" ]] && continue
			[[ -n "${doc_test_exclusions[$name]:-}" ]] && continue
			printf '%s\n' "$name"
		done || true
)
if ((${#client_doc_test_names[@]} == 0)); then
	echo "FAIL client unit test table: no backtick fn name extracted from ${spec}" >&2
	failures=$((failures + 1))
fi

# 同名が2回以上載ると一意名が減るため、抽出件数と一意件数を比較して FAIL とする。
declare -A client_doc_seen=()
for name in "${client_doc_test_names[@]}"; do
	[[ -z "$name" ]] && continue
	if [[ -n "${client_doc_seen[$name]:-}" ]]; then
		echo "FAIL client unit test table: duplicate '${name}'" >&2
		failures=$((failures + 1))
	fi
	client_doc_seen["$name"]=1
done

# 実コード側は #[cfg(test)] mod tests 直下の #[test] fn 名のみを集合にする。
# 属性行・空行・コメント・他属性を飛ばし、直後の fn を awk で拾う（ヘルパー fn は除外）。
mapfile -t client_rs_files < <(find client/src -name '*.rs' -type f | sort)
client_code_test_names="$(
	awk '
		/^#\[cfg\(test\)\]/ { cfg = 1; next }
		cfg && /^mod tests[[:space:]]*\{/ { inside = 1; next }
		inside && /^[[:space:]]*#\[test\]/ { pending = 1; next }
		pending && /^[[:space:]]*$/ { next }
		pending && /^[[:space:]]*#\[/ { next }
		pending && /^[[:space:]]*\/\// { next }
		pending && /^[[:space:]]*(pub[[:space:]]+)?(async[[:space:]]+)?fn[[:space:]]/ {
			line = $0
			sub(/^[[:space:]]*(pub[[:space:]]+)?(async[[:space:]]+)?fn[[:space:]]+/, "", line)
			sub(/[^A-Za-z0-9_].*$/, "", line)
			if (line != "") { print line; pending = 0 }
			next
		}
		{ pending = 0 }
	' "${client_rs_files[@]}" | sort -u || true
)"
declare -A client_code_set=()
while IFS= read -r name; do
	[[ -z "$name" ]] && continue
	client_code_set["$name"]=1
done <<<"$client_code_test_names"
if ((${#client_code_set[@]} == 0)); then
	echo "FAIL client #[test] names: no #[test] fn in client/src/**/*.rs" >&2
	failures=$((failures + 1))
fi

if ((${#client_doc_test_names[@]} > 0 && ${#client_code_set[@]} > 0)); then
	for name in "${client_doc_test_names[@]}"; do
		[[ -z "$name" ]] && continue
		if [[ -z "${client_code_set[$name]:-}" ]]; then
			echo "FAIL client unit test name: '${name}' in ${spec} table but no #[test] fn in client/src/**/*.rs" >&2
			failures=$((failures + 1))
		fi
	done
fi

# --- 11. JPKI 証明書エラーパス件数の照合 ----------------------------------
# 「JPKI 証明書エラーパスの検証（ID-01）」の詳細表データ行数と、
# 「JPKI 証明書エラーパス（N件）」注記の N を照合する。
# 古い件数は当時 / 旧 / 履歴 / 当初の注記を必須化する（fail-closed）。
jpki_rows="$(
	awk -F'|' '
		/^### JPKI 証明書エラーパスの検証（ID-01）/ { inside = 1; next }
		inside && /^### / { exit }
		inside && /^\|/ {
			cell = $2
			gsub(/^[[:space:]]+|[[:space:]]+$/, "", cell)
			if (cell ~ /^`[A-Za-z0-9_]+`$/) { n++ }
		}
		END { print n + 0 }
	' "$spec" || true
)"
if [[ ! "$jpki_rows" =~ ^[0-9]+$ ]] || ((jpki_rows == 0)); then
	echo "FAIL jpki error path table: no data row under 'JPKI 証明書エラーパスの検証（ID-01）' in ${spec}" >&2
	failures=$((failures + 1))
fi

jpki_note_pattern='JPKI 証明書エラーパス（[0-9]+件）'
jpki_note_lines="$(grep -nE "$jpki_note_pattern" "$spec" || true)"
if [[ -z "$jpki_note_lines" ]]; then
	echo "FAIL jpki error path count: no 'JPKI 証明書エラーパス（N件）' note in ${spec}" >&2
	failures=$((failures + 1))
fi
while IFS= read -r jpki_line; do
	[[ -z "$jpki_line" ]] && continue
	loc="${jpki_line%%:*}"
	body="${jpki_line#*:}"
	n="$(grep -oE "$jpki_note_pattern" <<<"$body" | grep -oE '[0-9]+' | head -n1 || true)"
	[[ -z "$n" ]] && continue
	[[ "$n" == "$jpki_rows" ]] && continue
	if grep -qE '当時|旧|履歴|当初' <<<"$body"; then
		continue
	fi
	echo "FAIL jpki error path count @ ${spec}:${loc}: note=${n} table_rows=${jpki_rows} without annotation" >&2
	failures=$((failures + 1))
done <<<"$jpki_note_lines"

# 本文の「エラーパスN件」表記も JPKI 行に限り、古い件数なら注記を必須化する。
# （AUDIT-01 の「暗号エラーパス12件」は JPKI ではないため対象外）。
jpki_prose_pattern='エラーパス[0-9]+件'
while IFS= read -r jpki_line; do
	[[ -z "$jpki_line" ]] && continue
	loc="${jpki_line%%:*}"
	body="${jpki_line#*:}"
	while IFS= read -r jpki_match; do
		[[ -z "$jpki_match" ]] && continue
		n="$(grep -oE '[0-9]+' <<<"$jpki_match" | head -n1 || true)"
		[[ -z "$n" ]] && continue
		[[ "$n" == "$jpki_rows" ]] && continue
		if grep -qE '当時|旧|履歴|当初' <<<"$body"; then
			continue
		fi
		echo "FAIL jpki error path prose @ ${spec}:${loc}: ${jpki_match} vs table_rows=${jpki_rows} without annotation" >&2
		failures=$((failures + 1))
	done < <(grep -oE "$jpki_prose_pattern" <<<"$body" || true)
done < <(grep -nE "$jpki_prose_pattern" "$spec" | grep 'JPKI' || true)

# --- 12. 脆弱性勧告 ignore ID 数とドキュメント記載数の照合 ----------------
# deny.toml の [advisories].ignore に列挙した RUSTSEC ID 数を実測し、
# 4 ドキュメントの現行「受容件数」と照合する。
# 履歴上の 11 件は「2026-11-17 時点は11件」の注記を必須化する。
ignore_ids="$(grep -cE '^[[:space:]]*\{[[:space:]]*id[[:space:]]*=[[:space:]]*"RUSTSEC-[0-9]{4}-[0-9]{4}"' deny.toml || true)"
if [[ ! "$ignore_ids" =~ ^[0-9]+$ ]] || ((ignore_ids == 0)); then
	echo "FAIL advisory ignore ids: no 'id = \"RUSTSEC-...\"' entry in deny.toml" >&2
	failures=$((failures + 1))
fi

advisory_docs=(
	docs/SECURITY_ADVISORIES.md
	docs/HANDOFF.md
	docs/TASK_INVENTORY.md
	docs/UNKNOWN_TASKS_INVESTIGATION.md
)
advisory_context_re='RUSTSEC|勧告|ignore|受容|脆弱性|libsql|paste|chrono'
# 総数を示す語（既知/受容/計/ignore）直後の N件、または「N件の勧告」のみを採る。
# 内訳（libsql 10 件 / paste 1 件 / chrono 1 件）やテスト件数は総数ではないため除外。
advisory_total_pattern='(既知|受容|計|ignore して)[^0-9]{0,8}[0-9]+[[:space:]]*件|[0-9]+[[:space:]]*件の(勧告|脆弱性|RUSTSEC)'

for advisory_doc in "${advisory_docs[@]}"; do
	if [[ ! -f "$advisory_doc" ]]; then
		echo "FAIL advisory count: missing ${advisory_doc}" >&2
		failures=$((failures + 1))
		continue
	fi
	current_total_found=0
	while IFS= read -r ad_line; do
		[[ -z "$ad_line" ]] && continue
		loc="${ad_line%%:*}"
		body="${ad_line#*:}"
		# 履歴上の 11 件は注記語（「2026-11-17 時点は11件」を含む）を必須化する。
		if grep -qE '(^|[^0-9])11[[:space:]]*件' <<<"$body"; then
			if grep -qE '当時|旧|履歴|当初|2026-11-17 時点は11件' <<<"$body"; then
				continue
			fi
			if grep -qE "$advisory_context_re" <<<"$body"; then
				echo "FAIL advisory stale count @ ${advisory_doc}:${loc}: 11件 without '2026-11-17 時点は11件' annotation" >&2
				failures=$((failures + 1))
				continue
			fi
		fi
		# 履歴行は現行件数として照合しない。
		if grep -qE '当時|旧|履歴|当初|2026-11-17 時点は11件' <<<"$body"; then
			continue
		fi
		while IFS= read -r ad_match; do
			[[ -z "$ad_match" ]] && continue
			n="$(grep -oE '[0-9]+' <<<"$ad_match" | head -n1 || true)"
			[[ -z "$n" ]] && continue
			current_total_found=1
			assert_numbers_match "advisory ignore count @ ${advisory_doc}:${loc}" "$ignore_ids" "$n"
		done < <(grep -oE "$advisory_total_pattern" <<<"$body" || true)
	done < <(grep -nE "$advisory_total_pattern|11[[:space:]]*件" "$advisory_doc" | grep -E "$advisory_context_re" || true)
	if ((current_total_found == 0)); then
		echo "FAIL advisory count: no current total 'N件' statement in ${advisory_doc}" >&2
		failures=$((failures + 1))
	fi
done

# --- 13. doc→code テスト名照合の現行値（tests<N>）照合 --------------------
# spec 内の "tests<N>" のうち現行値だけを抽出し、doc_test_names の実測数と照合する。
# 履歴表記（当時 / 旧 / 履歴 / 旧値へ追随 等）は既存の注記ルールで除外する。
while IFS=: read -r test_line_no test_line_body; do
	[[ -z "$test_line_body" ]] && continue
	# 履歴語と現行値が同一行に混在し得る。行内に「現行...testsN」があればそれだけを照合する。
	current_token="$(grep -oE '現行[^0-9]{0,20}tests[0-9]+' <<<"$test_line_body" | grep -oE 'tests[0-9]+' | head -n1 || true)"
	if [[ -n "$current_token" ]]; then
		n="$(grep -oE '[0-9]+' <<<"$current_token" | head -n1 || true)"
		[[ -n "$n" ]] && assert_numbers_match "doc test names current @ ${spec}:${test_line_no}" "${#doc_test_names[@]}" "$n"
		continue
	fi
	# 日本語行ではバイトオフセットと文字位置がずれるため、前文ごと抽出して判定する。
	while IFS= read -r matched; do
		[[ -z "$matched" ]] && continue
		context="${matched%tests[0-9]*}"
		if grep -qE '当時|旧|履歴|へ追随|以前|当初' <<<"$context"; then
			continue
		fi
		n="$(grep -oE 'tests[0-9]+' <<<"$matched" | grep -oE '[0-9]+' | head -n1 || true)"
		[[ -z "$n" ]] && continue
		assert_numbers_match "doc test names current @ ${spec}:${test_line_no}" "${#doc_test_names[@]}" "$n"
	done < <(grep -oE '.{0,30}tests[0-9]+' <<<"$test_line_body" || true)
done < <(grep -nE 'tests[0-9]+' "$spec" || true)

# --- 結果 ----------------------------------------------------------------
if ((failures > 0)); then
	echo "doc numbers FAILED (${failures})" >&2
	exit 1
fi
echo "doc numbers OK: e2e=${e2e_total} doctor=${doctor_checks} migrations=${migration_count} tests=${#doc_test_names[@]}"
exit 0
