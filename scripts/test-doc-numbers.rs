#!/usr/bin/env rust-script
#![forbid(unsafe_code)]
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
struct Runner {
fails: i32,
}
impl Runner {
fn new() -> Self {
Self { fails: 0 }
}
fn fail(&mut self, msg: &str) {
eprintln!("{msg}");
self.fails += 1;
}
fn eqm(&mut self, label: &str, expected: &str, documented: &str) {
if expected == documented {
println!("PASS {label}: {expected}");
} else {
eprintln!("FAIL {label}: expected={expected} documented={documented}");
self.fails += 1;
}
}
}
fn read_text(path: &Path) -> String {
fs::read_to_string(path).unwrap_or_default()
}
fn is_ws(c: char) -> bool {
c.is_whitespace()
}
fn trim_start_ws(s: &str) -> &str {
s.trim_start_matches(is_ws)
}
fn digits_at(s: &str, pos: usize) -> Option<(&str, usize)> {
let bytes = s.as_bytes();
if pos >= bytes.len() || !bytes[pos].is_ascii_digit() {
return None;
}
let mut end = pos;
while end < bytes.len() && bytes[end].is_ascii_digit() {
end += 1;
}
Some((&s[pos..end], end))
}
fn first_digits(s: &str) -> Option<String> {
let bytes = s.as_bytes();
for i in 0..bytes.len() {
if bytes[i].is_ascii_digit() {
let (d, _) = digits_at(s, i)?;
return Some(d.to_string());
}
}
None
}
fn char_before(s: &str, idx: usize, n: usize) -> usize {
let mut p = idx;
for _ in 0..n {
if p == 0 {
break;
}
p -= 1;
while p > 0 && !s.is_char_boundary(p) {
p -= 1;
}
}
p
}
fn list_spec_files(root: &Path) -> Vec<PathBuf> {
let mut out = Vec::new();
let dir = root.join("e2e").join("tests");
if let Ok(rd) = fs::read_dir(&dir) {
for e in rd.flatten() {
let name = e.file_name().to_string_lossy().to_string();
if name.ends_with(".spec.ts") && e.path().is_file() {
out.push(PathBuf::from("e2e/tests").join(name));
}
}
}
out.sort();
out
}
fn walk_files(dir: &Path, ext: Option<&str>, out: &mut Vec<PathBuf>) {
let rd = match fs::read_dir(dir) {
Ok(rd) => rd,
Err(_) => return,
};
for e in rd.flatten() {
let p = e.path();
let ft = match e.file_type() {
Ok(ft) => ft,
Err(_) => continue,
};
if ft.is_dir() {
walk_files(&p, ext, out);
} else if ft.is_file() {
if ext.map(|x| p.extension().map(|e| e == x).unwrap_or(false)).unwrap_or(true) {
out.push(p);
}
}
}
}
fn has_test_call(line: &str) -> bool {
let bytes = line.as_bytes();
let mut start = 0;
while let Some(pos) = line[start..].find("test(") {
let idx = start + pos;
let prev_ok = if idx == 0 {
true
} else {
let b = bytes[idx - 1];
!(b == b'.' || b == b'_' || b.is_ascii_alphanumeric())
};
if prev_ok {
return true;
}
start = idx + 1;
}
false
}
fn count_e2e_tests(path: &Path) -> usize {
let text = read_text(path);
let mut in_block = false;
let mut count = 0;
for line in text.lines() {
let l = trim_start_ws(line);
if l.starts_with("//") {
continue;
}
if l.starts_with("*/") {
in_block = false;
continue;
}
if l.starts_with('*') && in_block {
continue;
}
if l.starts_with("/*") {
in_block = true;
continue;
}
if has_test_call(line) {
count += 1;
}
}
count
}
fn focused_candidate(line: &str) -> bool {
let variants = [
"test.only(",
"test.skip(",
"test.fixme(",
"test.describe.only(",
"test.describe.skip(",
"test.describe.fixme(",
];
let bytes = line.as_bytes();
for v in variants {
let mut start = 0;
while let Some(pos) = line[start..].find(v) {
let idx = start + pos;
let prev_ok = idx == 0 || {
let b = bytes[idx - 1];
!(b == b'.' || b == b'_' || b.is_ascii_alphanumeric())
};
if prev_ok {
return true;
}
start = idx + 1;
}
}
false
}
fn meas_total(line: &str) -> Option<String> {
let key = "実測は全";
let mut pos = 0;
while let Some(rel) = line[pos..].find(key) {
let i = pos + rel + key.len();
if let Some((d, _)) = digits_at(line, i) {
let end = digits_end(line, i);
if line[end..].starts_with("件") {
return Some(d.to_string());
}
}
pos = i;
if pos > line.len() {
break;
}
}
None
}
fn digits_end(s: &str, pos: usize) -> usize {
let mut end = pos;
let b = s.as_bytes();
while end < b.len() && b[end].is_ascii_digit() {
end += 1;
}
end
}
fn total_count_matches(line: &str) -> Vec<(String, String)> {
let mut out = Vec::new();
let mut pos = 0;
let prefixes = ["定義数は", "実測は全"];
while pos < line.len() {
let mut next: Option<(usize, &str)> = None;
for pref in prefixes {
if let Some(rel) = line[pos..].find(pref) {
let i = pos + rel;
if next.map(|(p, _)| i < p).unwrap_or(true) {
next = Some((i, pref));
}
}
}
let Some((start, pref)) = next else {
break;
};
let after = start + pref.len();
let mut i = after;
while i < line.len() && !line.as_bytes()[i].is_ascii_digit() {
i += 1;
}
if i >= line.len() {
pos = start + 1;
while pos < line.len() && !line.is_char_boundary(pos) {
pos += 1;
}
continue;
}
let d_start = i;
let d_end = digits_end(line, d_start);
let num = line[d_start..d_end].to_string();
let mut j = d_end;
while j < line.len() && line.as_bytes()[j].is_ascii_digit() {
j += 1;
}
while j < line.len() {
let ch = line[j..].chars().next().unwrap();
if is_ws(ch) {
j += ch.len_utf8();
} else {
break;
}
}
if line[j..].starts_with('件') {
let end = j + '件'.len_utf8();
out.push((line[start..end].to_string(), num));
pos = end;
} else {
pos = start + 1;
while pos < line.len() && !line.is_char_boundary(pos) {
pos += 1;
}
}
}
out
}
fn label_count_matches(line: &str) -> Vec<(String, String)> {
let bytes = line.as_bytes();
let mut out = Vec::new();
let mut i = 0;
while i < bytes.len() {
let c = line[i..].chars().next().unwrap();
if c.is_ascii_alphanumeric() {
let mut lab_end = i + 1;
while lab_end < bytes.len() {
let b = bytes[lab_end];
if b.is_ascii_alphanumeric() || b == b'_' || b == b'-' {
lab_end += 1;
} else {
break;
}
}
if lab_end < bytes.len() && bytes[lab_end] == b' ' {
if let Some((num, num_end)) = digits_at(line, lab_end + 1) {
out.push((line[i..lab_end].to_string(), num.to_string()));
i = num_end;
continue;
}
}
i = lab_end;
} else {
i += c.len_utf8();
}
}
out
}
fn count_lines_matching<F: Fn(&str) -> bool>(files: &[PathBuf], pred: F) -> usize {
let mut count = 0;
for f in files {
for line in read_text(f).lines() {
if pred(line) {
count += 1;
}
}
}
count
}
fn is_test_attr_line(line: &str) -> bool {
let s = trim_start_ws(line);
s.starts_with("#[test]") || s.starts_with("#[tokio::test]")
}
fn is_results_push_line(line: &str) -> bool {
trim_start_ws(line).starts_with("results.push(")
}
fn collect_doc_lines(root: &Path) -> Vec<(PathBuf, usize, String)> {
let mut files = Vec::new();
let docs = root.join("docs");
walk_files(&docs, Some("md"), &mut files);
files.sort();
let mut out = Vec::new();
for f in files {
let rel = f.strip_prefix(root).unwrap_or(&f).to_path_buf();
for (i, line) in read_text(&f).lines().enumerate() {
if line_has_checks(line) {
out.push((rel.clone(), i + 1, line.to_string()));
}
}
}
out
}
fn line_has_checks(line: &str) -> bool {
extract_checks(line).is_some()
}
fn extract_checks(line: &str) -> Option<String> {
let pat = " check(s)";
let mut pos = 0;
while let Some(rel) = line[pos..].find(pat) {
let i = pos + rel;
if i > 0 && line.as_bytes()[i - 1].is_ascii_digit() {
let mut start = i;
while start > 0 && line.as_bytes()[start - 1].is_ascii_digit() {
start -= 1;
}
return Some(line[start..i].to_string());
}
pos = i + pat.len();
}
None
}
fn migration_matches(line: &str) -> Vec<String> {
let bytes = line.as_bytes();
let mut out = Vec::new();
let mut i = 0;
while i < bytes.len() {
if i + 5 <= bytes.len()
&& bytes[i..i + 3].iter().all(|b| b.is_ascii_digit())
&& bytes[i + 3] == b'_'
{
let mut j = i + 4;
let mut n = 0;
while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
j += 1;
n += 1;
}
if n > 0 && line[j..].starts_with(".sql") {
out.push(line[i..i + 3].to_string());
i = j + 4;
continue;
}
}
let c = line[i..].chars().next().unwrap();
i += c.len_utf8();
}
out
}
fn scan_tokens(text: &str, marker: &str, offset: usize) -> Vec<String> {
let mut out = Vec::new();
let mut pos = 0;
while let Some(rel) = text[pos..].find(marker) {
let start = pos + rel;
let after = start + marker.len();
let mut end = after;
while end < text.len() {
let b = text.as_bytes()[end];
if b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' { end += 1; } else { break; }
}
if end > after { out.push(text[start + offset..end].to_string()); pos = end; } else { pos = after; }
}
out
}
fn find_bin_matches(line: &str, bin: &str) -> Vec<(String, String)> {
let mut out = Vec::new();
let bytes = line.as_bytes();
let mut pos = 0;
while let Some(rel) = line[pos..].find(bin) {
let start = pos + rel;
let mut i = start + bin.len();
while i < bytes.len() && !bytes[i].is_ascii_digit() {
i += 1;
}
if i >= bytes.len() {
pos = start + bin.len();
continue;
}
let (num, d_end) = digits_at(line, i).unwrap();
let rest = &line[d_end..];
let unit = if rest.starts_with("テスト") {
Some("テスト")
} else if rest.starts_with('件') {
Some("件")
} else {
None
};
if let Some(u) = unit {
let mut end = d_end + u.len();
if line[end..].starts_with("含む") {
end += "含む".len();
} else if line[end..].starts_with('＋') {
end += '＋'.len_utf8();
}
out.push((line[start..end].to_string(), num.to_string()));
pos = end;
} else {
pos = start + bin.len();
}
}
out
}
fn unit_end_match(m: &str) -> Option<(&str, usize, bool)> {
let mut end = m.len();
let mut suffix = false;
if m[..end].ends_with("含む") {
end -= "含む".len();
suffix = true;
} else if m[..end].ends_with('＋') {
end -= '＋'.len_utf8();
suffix = true;
}
let unit_len = if m[..end].ends_with("テスト") {
"テスト".len()
} else if m[..end].ends_with('件') {
'件'.len_utf8()
} else {
return None;
};
let unit_pos = end - unit_len;
let mut d_start = unit_pos;
while d_start > 0 && m.as_bytes()[d_start - 1].is_ascii_digit() {
d_start -= 1;
}
if d_start == unit_pos {
return None;
}
Some((&m[..unit_pos], d_start, suffix))
}
fn ends_history(m: &str, words: &[&str]) -> bool {
let Some((before_unit, d_start, _)) = unit_end_match(m) else {
return false;
};
let before_digits = &m[..d_start];
let _ = before_unit;
for w in words {
let mut pos = 0;
while let Some(rel) = before_digits[pos..].find(w) {
let end = pos + rel + w.len();
let seg = &before_digits[end..];
if !seg.as_bytes().iter().any(|b| b.is_ascii_digit()) && seg.chars().count() <= 4 {
return true;
}
pos = end;
}
}
false
}
fn ends_no_breakdown(m: &str) -> bool {
let Some((_, d_start, suffix)) = unit_end_match(m) else {
return false;
};
if suffix {
return true;
}
let prefix = &m[..d_start];
let mut pos = 0;
while let Some(rel) = prefix[pos..].find('の') {
let end = pos + rel + 'の'.len_utf8();
let seg = &prefix[end..];
if !seg.as_bytes().iter().any(|b| b.is_ascii_digit()) && seg.chars().count() <= 4 {
return true;
}
pos = end;
}
false
}
fn first_total_marker(line: &str) -> Option<String> {
let key = "計";
let mut pos = 0;
while let Some(rel) = line[pos..].find(key) {
let i = pos + rel + key.len();
if let Some((d, end)) = digits_at(line, i) {
let rest = &line[end..];
if rest.starts_with('件') || rest.starts_with("テスト") {
return Some(d.to_string());
}
}
pos = i;
}
None
}
fn doc_bin_counts(bin: &str, root: &Path) -> Vec<String> {
let docs = [
"docs/TEST_SPECIFICATION.md",
"docs/BACKUP_RESTORE_RUNBOOK.md",
"docs/AUDIT_EXPORT_RUNBOOK.md",
"docs/TASK_INVENTORY.md",
];
let mut values = BTreeSet::new();
for doc in docs {
let p = root.join(doc);
if !p.is_file() {
continue;
}
for line in read_text(&p).lines() {
let matches = find_bin_matches(line, bin);
if matches.is_empty() {
continue;
}
if let Some(total) = first_total_marker(line) {
values.insert(total);
continue;
}
for (m, num) in matches {
if ends_history(&m, &["当初", "旧", "追加", "時点"]) {
continue;
}
if ends_no_breakdown(&m) {
continue;
}
values.insert(num);
}
}
}
values.into_iter().collect()
}
fn doc_cli_table_count(bin: &str, root: &Path) -> Option<String> {
let text = read_text(&root.join("docs/DETAILED_DESIGN.md"));
for line in text.lines() {
let parts: Vec<&str> = line.split('|').collect();
if parts.len() < 5 {
continue;
}
let name = parts[1].trim_matches(|c: char| c.is_whitespace() || c == '`' || c == ',');
if name != bin {
continue;
}
let cell = parts[3].trim();
if let Some((d, _)) = digits_at(cell, 0) {
return Some(d.to_string());
}
}
None
}
fn bin_names(root: &Path) -> Vec<String> {
let mut names = BTreeSet::new();
let dir = root.join("server/src/bin");
if let Ok(rd) = fs::read_dir(&dir) {
for e in rd.flatten() {
let p = e.path();
let name = e.file_name().to_string_lossy().to_string();
if p.is_file() && name.ends_with(".rs") {
names.insert(name.trim_end_matches(".rs").to_string());
}
if p.is_dir() && p.join("main.rs").is_file() {
names.insert(name);
}
}
}
names.into_iter().collect()
}
fn has_spec_example_line(line: &str) -> bool {
let pat = "npm test -- ";
let mut pos = 0;
while let Some(rel) = line[pos..].find(pat) {
let i = pos + rel + pat.len();
let mut j = i;
while j < line.len() {
let c = line[j..].chars().next().unwrap();
if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
j += c.len_utf8();
} else {
break;
}
}
if j > i && line[j..].starts_with(".spec.ts") {
let after = j + ".spec.ts".len();
if line[after..].contains('#') {
return true;
}
}
pos = i;
}
false
}
fn spec_example_name(line: &str) -> Option<String> {
let pat = "npm test -- ";
let mut pos = 0;
while let Some(rel) = line[pos..].find(pat) {
let i = pos + rel + pat.len();
let mut j = i;
while j < line.len() {
let c = line[j..].chars().next().unwrap();
if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
j += c.len_utf8();
} else {
break;
}
}
if j > i && line[j..].starts_with(".spec.ts") {
return Some(line[i..j].to_string());
}
pos = i;
}
None
}
fn count_annotation_number(comment: &str) -> Option<String> {
let patterns = ["の計", "（"];
for pat in patterns {
let mut pos = 0;
while let Some(rel) = comment[pos..].find(pat) {
let i = pos + rel + pat.len();
if let Some((d, end)) = digits_at(comment, i) {
if comment[end..].starts_with('件') {
return Some(d.to_string());
}
}
pos = i;
}
}
None
}
fn parse_table(
text: &str,
is_heading: &dyn Fn(&str) -> bool,
is_end: &dyn Fn(&str) -> bool,
) -> (Option<i64>, Vec<String>) {
let mut in_cli = false;
let mut in_table = false;
let mut sum: i64 = 0;
let mut n = 0usize;
let mut printed = 0usize;
let mut cells = Vec::new();
for line in text.lines() {
if !in_cli {
if is_heading(line) {
in_cli = true;
}
continue;
}
if is_end(line) {
break;
}
if line.starts_with("| ") && line.contains("群") && line.contains('|') {
let parts: Vec<&str> = line.split('|').collect();
if parts.len() > 2 && parts[1].trim() == "群" {
in_table = true;
continue;
}
}
if in_table && line.starts_with('|') {
let parts: Vec<&str> = line.split('|').collect();
if parts.len() > 3 {
let cell = parts[2].trim();
if !cell.is_empty() && cell.bytes().all(|b| b.is_ascii_digit()) {
sum += cell.parse::<i64>().unwrap_or(0);
n += 1;
cells.push(parts[3].to_string());
printed += 1;
}
}
continue;
}
if in_table && n > 0 {
break;
}
}
if n > 0 {
let _ = printed;
(Some(sum), cells)
} else {
(None, cells)
}
}
fn btick_names(cells: &[String]) -> Vec<String> {
let mut out = Vec::new();
for cell in cells {
let mut pos = 0;
while let Some(rel) = cell[pos..].find('`') {
let start = pos + rel + 1;
let mut end = start;
while end < cell.len() {
let b = cell.as_bytes()[end];
if b.is_ascii_alphanumeric() || b == b'_' {
end += 1;
} else {
break;
}
}
if end > start && cell[end..].starts_with('`') {
out.push(cell[start..end].to_string());
pos = end + 1;
} else {
pos = start;
}
}
}
out
}
fn parse_fn_name(line: &str) -> Option<String> {
let mut s = trim_start_ws(line);
if s.starts_with("pub") {
let rest = &s[3..];
if rest.chars().next().map(is_ws).unwrap_or(false) {
s = trim_start_ws(&rest[1..]);
}
}
if s.starts_with("async") {
let rest = &s[5..];
if rest.chars().next().map(is_ws).unwrap_or(false) {
s = trim_start_ws(&rest[1..]);
}
}
if !s.starts_with("fn") {
return None;
}
let rest = &s[2..];
if !rest.chars().next().map(is_ws).unwrap_or(false) {
return None;
}
let s = trim_start_ws(&rest[1..]);
let mut end = 0;
for (i, c) in s.char_indices() {
if c.is_ascii_alphanumeric() || c == '_' {
end = i + c.len_utf8();
} else {
break;
}
}
if end == 0 {
None
} else {
Some(s[..end].to_string())
}
}
fn fn_names(files: &[PathBuf], doctor_mode: bool) -> BTreeSet<String> {
let mut out = BTreeSet::new();
let mut cfg = false;
let mut inside = false;
let mut pending = false;
for f in files {
if doctor_mode { pending = false; }
for line in read_text(f).lines() {
if !doctor_mode && line.starts_with("#[cfg(test)]") { cfg = true; continue; }
if !doctor_mode && cfg && line.starts_with("mod tests") {
if line[9..].trim_start().starts_with('{') { inside = true; continue; }
}
let is_attr = if doctor_mode { is_test_attr_line(line) } else { inside && line.starts_with("#[test]") };
if is_attr { pending = true; continue; }
if pending && line.trim().is_empty() { continue; }
if pending && trim_start_ws(line).starts_with("#[") { continue; }
if pending && trim_start_ws(line).starts_with("//") { continue; }
if pending {
if let Some(name) = parse_fn_name(line) {
if !name.is_empty() { out.insert(name); pending = false; continue; }
}
}
pending = false;
}
}
out
}
fn check_cli_group_table(
r: &mut Runner,
spec: &str,
label: &str,
heading: &str,
bin_file: &Path,
) {
let is_heading = |l: &str| l.starts_with(heading);
let is_end = |l: &str| l.starts_with("#### CLI-");
let (sum, name_cells) = parse_table(spec, &is_heading, &is_end);
let Some(group_sum) = sum else {
r.fail(&format!(
"FAIL {label} group breakdown: no valid '| 群 | 件数 |' table in docs/TEST_SPECIFICATION.md"
));
return;
};
let actual_tests = count_lines_matching(
std::slice::from_ref(&bin_file.to_path_buf()),
is_test_attr_line,
)
.to_string();
r.eqm(
&format!("{label} group breakdown sum"),
&actual_tests,
&group_sum.to_string(),
);
let all_names = btick_names(&name_cells);
if all_names.is_empty() {
r.fail(&format!(
"FAIL {label} group test names: no backtick test name in '| 群 | 件数 | テスト名 |' table in docs/TEST_SPECIFICATION.md"
));
}
let mut doc_names = BTreeSet::new();
for name in &all_names {
if doc_names.contains(name) {
r.fail(&format!("FAIL {label} group test names: duplicate '{name}'"));
}
doc_names.insert(name.clone());
}
if all_names.len() != doc_names.len() {
r.fail(&format!(
"FAIL {label} group test names: duplicates (extracted {}, unique {})",
all_names.len(),
doc_names.len()
));
}
if doc_names.len() as i64 != group_sum {
r.fail(&format!(
"FAIL {label} group test names: {} unique vs sum {group_sum} in docs/TEST_SPECIFICATION.md",
doc_names.len()
));
}
let code_names = fn_names(std::slice::from_ref(&bin_file.to_path_buf()), true);
if code_names.is_empty() {
r.fail(&format!(
"FAIL {label} #[test] names: no #[test]/#[tokio::test] fn found in {}",
bin_file.display()
));
}
for name in &doc_names {
if !code_names.contains(name) {
r.fail(&format!(
"FAIL {label} group test name: '{name}' in table but no #[test] fn in {}",
bin_file.display()
));
}
}
for name in &code_names {
if !doc_names.contains(name) {
r.fail(&format!(
"FAIL {label} #[test] name: '{name}' in {} but not in group table in docs/TEST_SPECIFICATION.md",
bin_file.display()
));
}
}
}
fn has_words(s: &str, words: &[&str]) -> bool {
words.iter().any(|w| s.contains(w))
}
fn is_date_like(s: &str) -> bool {
let b = s.as_bytes();
if b.len() < 10 {
return false;
}
for i in 0..b.len() - 9 {
if b[i..i + 4].iter().all(|x| x.is_ascii_digit())
&& b[i + 4] == b'-'
&& b[i + 5..i + 7].iter().all(|x| x.is_ascii_digit())
&& b[i + 7] == b'-'
&& b[i + 8..i + 10].iter().all(|x| x.is_ascii_digit())
{
return true;
}
}
false
}
fn bin_nai_info(line: &str) -> Option<(String, String, bool)> {
let mut first: Option<(String, String, bool)> = None;
let mut pos = 0;
while let Some(rel) = line[pos..].find("bin") {
let i = pos + rel;
let after_bin = i + 3;
let rest = trim_start_ws(&line[after_bin..]);
if let Some(after) = rest.strip_prefix("内に") {
if let Some((d, d_end)) = digits_at(after, 0) {
let digits_start = line.len() - after.len();
let token_start = char_before(line, i, 30);
let token = line[token_start..digits_start + d_end].to_string();
let tail = trim_start_ws(&after[d_end..]);
let full = tail.starts_with("テスト");
if first.is_none() { first = Some((token, d.to_string(), full)); }
if full { return first; }
}
}
pos = after_bin;
}
first
}
fn starts_heading_client(line: &str) -> bool {
line.starts_with("## 6. クライアント単体テスト（一覧表）")
}
fn jpki_note_n(line: &str) -> Option<String> {
let key = "JPKI 証明書エラーパス（";
let mut pos = 0;
while let Some(rel) = line[pos..].find(key) {
let i = pos + rel + key.len();
if let Some((d, end)) = digits_at(line, i) {
if line[end..].starts_with("件）") {
return Some(d.to_string());
}
}
pos = i;
}
None
}
fn jpki_prose_matches(line: &str) -> Vec<String> {
let mut out = Vec::new();
let mut pos = 0;
while let Some(rel) = line[pos..].find("エラーパス") {
let start = pos + rel;
let i = start + "エラーパス".len();
if let Some((_, end)) = digits_at(line, i) {
if line[end..].starts_with('件') {
let m_end = end + '件'.len_utf8();
out.push(line[start..m_end].to_string());
pos = m_end;
continue;
}
}
pos = i;
}
out
}
fn is_advisory_ignore_line(line: &str) -> bool {
let b = line.as_bytes();
let mut i = 0;
while i < b.len() && (b[i] == b' ' || b[i] == b'\t') {
i += 1;
}
if i >= b.len() || b[i] != b'{' {
return false;
}
i += 1;
while i < b.len() && (b[i] == b' ' || b[i] == b'\t') {
i += 1;
}
if !line[i..].starts_with("id") {
return false;
}
i += 2;
while i < b.len() && (b[i] == b' ' || b[i] == b'\t') {
i += 1;
}
if i >= b.len() || b[i] != b'=' {
return false;
}
i += 1;
while i < b.len() && (b[i] == b' ' || b[i] == b'\t') {
i += 1;
}
if !line[i..].starts_with("\"RUSTSEC-") {
return false;
}
i += 9;
if i + 10 > b.len() {
return false;
}
b[i..i + 4].iter().all(|x| x.is_ascii_digit())
&& b[i + 4] == b'-'
&& b[i + 5..i + 9].iter().all(|x| x.is_ascii_digit())
&& b[i + 9] == b'"'
}
fn has_stale_11(s: &str) -> bool {
let b = s.as_bytes();
for i in 0..b.len().saturating_sub(1) {
if b[i] == b'1' && b[i + 1] == b'1' {
let before_ok = i == 0 || !b[i - 1].is_ascii_digit();
if before_ok {
let mut j = i + 2;
while j < b.len() {
let ch = s[j..].chars().next().unwrap();
if is_ws(ch) {
j += ch.len_utf8();
} else {
break;
}
}
if s[j..].starts_with('件') {
return true;
}
}
}
}
false
}
fn advisory_total_matches(line: &str) -> Vec<String> {
let mut out = Vec::new();
let keywords = ["既知", "受容", "計", "ignore して"];
let mut pos = 0;
while pos < line.len() {
let mut best_end: Option<usize> = None;
for kw in keywords {
if line[pos..].starts_with(kw) {
let mut i = pos + kw.len();
let mut skipped = 0usize;
while i < line.len() {
let ch = line[i..].chars().next().unwrap();
if ch.is_ascii_digit() {
break;
}
if skipped >= 8 {
break;
}
skipped += 1;
i += ch.len_utf8();
}
if let Some((_, d_end)) = digits_at(line, i) {
let mut j = d_end;
while j < line.len() {
let ch = line[j..].chars().next().unwrap();
if is_ws(ch) {
j += ch.len_utf8();
} else {
break;
}
}
if line[j..].starts_with('件') {
let end = j + '件'.len_utf8();
if best_end.map(|e| end > e).unwrap_or(true) {
best_end = Some(end);
}
}
}
}
}
if let Some((_, d_end)) = digits_at(line, pos) {
let mut j = d_end;
while j < line.len() {
let ch = line[j..].chars().next().unwrap();
if is_ws(ch) {
j += ch.len_utf8();
} else {
break;
}
}
if line[j..].starts_with("件の") {
let after = j + "件の".len();
for w in ["勧告", "脆弱性", "RUSTSEC"] {
if line[after..].starts_with(w) {
let end = after + w.len();
if best_end.map(|e| end > e).unwrap_or(true) {
best_end = Some(end);
}
}
}
}
}
if let Some(end) = best_end {
out.push(line[pos..end].to_string());
pos = end;
} else {
let ch = line[pos..].chars().next().unwrap();
pos += ch.len_utf8();
}
}
out
}
fn current_tests_token(line: &str) -> Option<String> {
let pat = "tests";
let mut pos = 0;
while let Some(rel) = line[pos..].find(pat) {
let i = pos + rel;
let after = i + pat.len();
if let Some((d, _)) = digits_at(line, after) {
let mut search = 0;
while let Some(r2) = line[search..i].find("現行") {
let abs = search + r2;
let end = abs + "現行".len();
let seg = &line[end..i];
if !seg.as_bytes().iter().any(|b| b.is_ascii_digit()) && seg.chars().count() <= 20 {
return Some(d.to_string());
}
search = abs + 1;
while search < line.len() && !line.is_char_boundary(search) {
search += 1;
}
}
}
pos = after;
}
None
}
fn tests_num_matches_old(line: &str) -> Vec<(String, String)> {
let mut out = Vec::new();
let pat = "tests";
let mut pos = 0;
let mut prev_end = 0usize;
while let Some(rel) = line[pos..].find(pat) {
let t = pos + rel;
let after = t + pat.len();
if let Some((d, d_end)) = digits_at(line, after) {
if t >= prev_end {
let start = std::cmp::max(prev_end, char_before(line, t, 30));
let context = line[start..t].to_string();
out.push((context, d.to_string()));
prev_end = d_end;
pos = d_end;
continue;
}
}
pos = after;
}
out
}
fn main() {
let root = find_repo_root();
let root = match root {
Some(r) => r,
None => {
eprintln!("failed to locate repository root");
std::process::exit(1);
}
};
let _ = env::set_current_dir(&root);
let root = env::current_dir().unwrap_or(root);
let spec_path = root.join("docs/TEST_SPECIFICATION.md");
let spec = read_text(&spec_path);
let mut r = Runner::new();
let specs = list_spec_files(&root);
let mut focused = Vec::new();
for sp in &specs {
let text = read_text(sp);
for (i, line) in text.lines().enumerate() {
if focused_candidate(line) {
focused.push(format!("{}:{}:{}", sp.display(), i + 1, line));
}
}
}
if !focused.is_empty() {
eprintln!("FAIL focused/skipped E2E tests found:");
for l in &focused {
eprintln!("{l}");
}
r.fails += 1;
}
let etot: usize = specs.iter().map(|f| count_e2e_tests(f)).sum();
let e2e_total_s = etot.to_string();
let mut meas_n = String::new();
for line in spec.lines() {
if let Some(n) = meas_total(line) {
meas_n = n;
break;
}
}
r.eqm("e2e total", &e2e_total_s, &meas_n);
for (i, line) in spec.lines().enumerate() {
for (m, n) in total_count_matches(line) {
if n == e2e_total_s || n == meas_n {
continue;
}
if has_words(&m, &["当時", "旧", "履歴", "当初"]) {
continue;
}
r.fail(&format!(
"FAIL e2e stale total @ docs/TEST_SPECIFICATION.md:{}: {n} vs {e2e_total_s} without annotation",
i + 1
));
}
}
let mut bblk = Vec::new();
let mut in_block = false;
for line in spec.lines() {
let start = line.contains("実測は全") && meas_total(line).is_some();
if start {
in_block = true;
}
if in_block {
bblk.push(line.to_string());
}
if in_block && line.contains("この内訳は") {
in_block = false;
}
}
let mut bdmap: BTreeMap<String, String> = BTreeMap::new();
for line in &bblk {
for (label, count) in label_count_matches(line) {
bdmap.insert(label, count);
}
}
let mut e2e_labels = Vec::new();
for sp in &specs {
let name = sp.file_name().unwrap().to_string_lossy().to_string();
e2e_labels.push(name.trim_end_matches(".spec.ts").to_string());
}
e2e_labels.sort();
for label in bdmap.keys() {
if !root.join(format!("e2e/tests/{label}.spec.ts")).is_file() {
r.fail(&format!(
"FAIL e2e breakdown: documented label '{label}' has no matching spec file"
));
}
}
let mut breakdown_sum: i64 = 0;
for label in &e2e_labels {
let documented = bdmap.get(label).cloned().unwrap_or_default();
let actual = count_e2e_tests(&root.join(format!("e2e/tests/{label}.spec.ts"))).to_string();
r.eqm(&format!("e2e {label}"), &actual, &documented);
breakdown_sum += documented.parse::<i64>().unwrap_or(0);
}
r.eqm("e2e breakdown sum", &e2e_total_s, &breakdown_sum.to_string());
let doctor_dir = root.join("server/src/bin/doctor");
let drf: Vec<PathBuf> = if doctor_dir.is_dir() {
let mut v = Vec::new();
walk_files(&doctor_dir, Some("rs"), &mut v);
v.sort();
v
} else if root.join("server/src/bin/doctor.rs").is_file() {
vec![PathBuf::from("server/src/bin/doctor.rs")]
} else {
Vec::new()
};
let dchecks = if drf.is_empty() {
String::new()
} else {
count_lines_matching(&drf, is_results_push_line).to_string()
};
let ddl = collect_doc_lines(&root);
if ddl.is_empty() {
r.fail("FAIL doctor check(s): no documented 'N check(s)' line found in docs");
}
for (path, lineno, line) in &ddl {
let loc = format!("{}:{}", path.display(), lineno);
let documented = extract_checks(line).unwrap_or_default();
r.eqm(&format!("doctor check(s) @ {loc}"), &dchecks, &documented);
}
let mut migc = 0usize;
if let Ok(rd) = fs::read_dir(root.join("server/migrations")) {
for e in rd.flatten() {
if e.file_name().to_string_lossy().ends_with(".sql") {
migc += 1;
}
}
}
let migration_count_s = migc.to_string();
let design_text = read_text(&root.join("docs/DETAILED_DESIGN.md"));
let range_line = design_text
.lines()
.find(|l| l.contains("番号付きSQL"))
.unwrap_or("");
let mut range_nums: Vec<(u32, String)> = Vec::new();
for n in migration_matches(range_line) {
range_nums.push((n.parse::<u32>().unwrap_or(0), n));
}
range_nums.sort_by_key(|x| x.0);
if range_nums.is_empty() {
r.fail("FAIL migration range: no 'NNN_name.sql 〜 NNN_name.sql' description in docs/DETAILED_DESIGN.md");
} else {
let start = range_nums.first().unwrap();
let end = range_nums.last().unwrap();
let documented = (end.0 as i64 - start.0 as i64 + 1).to_string();
r.eqm(
&format!("migration range {}-{}", start.1, end.1),
&migration_count_s,
&documented,
);
}
let exclusions = [
"test_config",
"test_state",
"test_jwt_verification_keys_json_",
"test_",
"test_generation_response_is_applied",
];
let mut doc_names = BTreeSet::new();
for t in scan_tokens(&spec, "test_", 0) {
if !exclusions.contains(&t.as_str()) && !t.is_empty() {
doc_names.insert(t);
}
}
let dtnames: Vec<String> = doc_names.into_iter().collect();
let mut code_names = BTreeSet::new();
for src_dir in ["server/src", "common/src", "client/src"] {
let mut files = Vec::new();
walk_files(&root.join(src_dir), None, &mut files);
for f in files {
for t in scan_tokens(&String::from_utf8_lossy(&fs::read(&f).unwrap_or_default()), "fn test_", 3) {
code_names.insert(t);
}
}
}
for name in &dtnames {
if !code_names.contains(name) {
r.fail(&format!(
"FAIL test name: '{name}' is documented in docs/TEST_SPECIFICATION.md but not found in source"
));
}
}
for bin in bin_names(&root) {
let bin_files: Vec<PathBuf> = match bin.as_str() {
"backup_db" => vec![PathBuf::from("server/src/bin/backup_db.rs")],
"doctor" => drf.clone(),
"restore_db" => vec![PathBuf::from("server/src/bin/restore_db.rs")],
"sign_audit_export" => vec![PathBuf::from("server/src/bin/sign_audit_export.rs")],
"verify_audit_export" => vec![PathBuf::from("server/src/bin/verify_audit_export.rs")],
"verify_audit_log" => vec![PathBuf::from("server/src/bin/verify_audit_log.rs")],
"verify_backup" => vec![PathBuf::from("server/src/bin/verify_backup.rs")],
_ => {
r.fail(&format!("FAIL unknown bin {bin}"));
continue;
}
};
let actual = if bin_files.is_empty() {
String::new()
} else {
count_lines_matching(&bin_files, is_test_attr_line).to_string()
};
let documented_tests = doc_bin_counts(&bin, &root);
if documented_tests.is_empty() {
r.fail(&format!(
"FAIL {bin} test count: no documented '<{bin}> <N>件' line found in docs/TEST_SPECIFICATION.md"
));
} else {
for d in &documented_tests {
r.eqm(&format!("{bin} test count"), &actual, d);
}
}
let manual_n = doc_cli_table_count(&bin, &root);
match manual_n {
None => r.fail(&format!(
"FAIL {bin} test count: no CLI table count found in docs/DETAILED_DESIGN.md"
)),
Some(n) => r.eqm(
&format!("{bin} test count @ docs/DETAILED_DESIGN.md"),
&actual,
&n,
),
}
}
let example_lines: Vec<&str> = spec.lines().filter(|l| has_spec_example_line(l)).collect();
if example_lines.is_empty() {
r.fail("FAIL e2e spec example count: no 'npm test -- <spec>.spec.ts # ...' line found in docs/TEST_SPECIFICATION.md");
}
for line in example_lines {
let Some(spec_name) = spec_example_name(line) else {
continue;
};
let comment = line.split_once('#').map(|x| x.1).unwrap_or("");
if !has_digit_unit(&comment) {
continue;
}
let Some(documented_n) = count_annotation_number(comment) else {
r.fail(&format!(
"FAIL e2e spec example count @ {spec_name}: count annotation found but no number extracted from '{comment}'"
));
continue;
};
let spec_file = root.join(format!("e2e/tests/{spec_name}.spec.ts"));
if !spec_file.is_file() {
r.fail(&format!(
"FAIL e2e spec example count @ {spec_name}: no such file e2e/tests/{spec_name}.spec.ts"
));
continue;
}
let actual = count_e2e_tests(&spec_file).to_string();
r.eqm(&format!("e2e spec example {spec_name}"), &actual, &documented_n);
}
let is_cli01 = |l: &str| l.starts_with("#### CLI-01:");
let is_cli01_end = |l: &str| l.starts_with("#### CLI-02:") || l.starts_with("#### CLI-03:");
let (cli01_sum, cli01_cells) = parse_table(&spec, &is_cli01, &is_cli01_end);
match cli01_sum {
None => r.fail("FAIL doctor group breakdown: no valid CLI-01 '| 群 | 件数 |' table in docs/TEST_SPECIFICATION.md"),
Some(sum) => {
let actual = if drf.is_empty() {
String::new()
} else {
count_lines_matching(&drf, is_test_attr_line).to_string()
};
r.eqm("doctor group breakdown sum", &actual, &sum.to_string());
}
}
let cli01_all = btick_names(&cli01_cells);
let mut cli01_doc = BTreeSet::new();
for name in &cli01_all {
cli01_doc.insert(name.clone());
}
if cli01_all.len() != cli01_doc.len() {
r.fail(&format!(
"FAIL doctor group test names: duplicates (extracted {}, unique {})",
cli01_all.len(),
cli01_doc.len()
));
}
if let Some(sum) = cli01_sum {
if cli01_doc.len() as i64 != sum {
r.fail(&format!(
"FAIL doctor group test names: {} unique vs sum {sum} in docs/TEST_SPECIFICATION.md",
cli01_doc.len()
));
}
}
let doctor_code = fn_names(&drf, true);
if cli01_doc.is_empty() {
r.fail("FAIL doctor group test names: no backtick test name found in CLI-01 '| 群 | 件数 | テスト名 |' table in docs/TEST_SPECIFICATION.md");
}
if doctor_code.is_empty() {
r.fail("FAIL doctor #[test] names: no #[test]/#[tokio::test] fn found in server/src/bin/doctor");
}
for name in &cli01_doc {
if !doctor_code.contains(name) {
r.fail(&format!(
"FAIL doctor group test name: '{name}' in CLI-01 table but no #[test] fn in server/src/bin/doctor"
));
}
}
for name in &doctor_code {
if !cli01_doc.contains(name) {
r.fail(&format!(
"FAIL doctor #[test] name: '{name}' in server/src/bin/doctor but not in CLI-01 table in docs/TEST_SPECIFICATION.md"
));
}
}
check_cli_group_table(
&mut r,
&spec,
"CLI-02 verify_audit_export",
"#### CLI-02:",
Path::new("server/src/bin/verify_audit_export.rs"),
);
check_cli_group_table(
&mut r,
&spec,
"CLI-03 verify_backup",
"#### CLI-03:",
Path::new("server/src/bin/verify_backup.rs"),
);
let bscript = read_text(&root.join("scripts/test-backup-rotate.sh"));
let mut bfail = 0usize;
let mut bsucc = 0usize;
for line in bscript.lines() {
let s = trim_start_ws(line);
if let Some(rest) = s.strip_prefix("expect_failure") {
if rest.chars().next().map(is_ws).unwrap_or(false) {
bfail += 1;
}
}
if let Some(rest) = s.strip_prefix("expect_success") {
if rest.chars().next().map(is_ws).unwrap_or(false) {
bsucc += 1;
}
}
}
let btot = bfail + bsucc;
for cross_doc in ["docs/HANDOFF.md", "docs/TASK_INVENTORY.md"] {
let p = root.join(cross_doc);
if !p.is_file() {
r.fail(&format!("FAIL backup expect_* counts: missing {cross_doc}"));
continue;
}
let joined = read_text(&p).replace('\n', " ");
let triples = backup_triples(&joined);
if triples.is_empty() {
r.fail(&format!(
"FAIL backup expect_* counts: no 'expect_failure N件＋expect_success M件、計K件' in {cross_doc}"
));
continue;
}
for (f, s, t) in triples {
r.eqm(
&format!("backup expect_failure @ {cross_doc}"),
&bfail.to_string(),
&f,
);
r.eqm(
&format!("backup expect_success @ {cross_doc}"),
&bsucc.to_string(),
&s,
);
r.eqm(
&format!("backup expect_total @ {cross_doc}"),
&btot.to_string(),
&t,
);
}
}
let inventory = "docs/TASK_INVENTORY.md";
let inv_text = read_text(&root.join(inventory));
let sign_audit_actual = count_lines_matching(
&[PathBuf::from("server/src/bin/sign_audit_export.rs")],
is_test_attr_line,
)
.to_string();
let mut sdl = Vec::new();
for (idx, line) in inv_text.lines().enumerate() {
if let Some((token, _, full)) = bin_nai_info(line) {
if !full { continue; }
if has_words(&token, &["当時", "旧", "当初", "履歴"])
|| is_date_like(&token)
|| contains_year(&token)
{
continue;
}
sdl.push((idx + 1, line.to_string()));
}
}
if sdl.is_empty() {
r.fail("FAIL sign_audit_export bin tests: no current 'bin 内にNテスト' line in docs/TASK_INVENTORY.md");
}
for (lineno, line) in &sdl {
let documented = bin_nai_info(line).map(|x| x.1);
match documented {
None => r.fail(&format!(
"FAIL sign_audit_export bin tests @ {inventory}:{lineno}: no number extracted"
)),
Some(n) => r.eqm(
&format!("sign_audit_export bin tests @ {inventory}:{lineno}"),
&sign_audit_actual,
&n,
),
}
}
let heading_count = spec.lines().filter(|l| starts_heading_client(l)).count();
if heading_count < 1 {
r.fail("FAIL client unit test table: no '## 6. クライアント単体テスト（一覧表）' heading in docs/TEST_SPECIFICATION.md");
}
let mut csln = Vec::new();
let mut inside_client = false;
for line in spec.lines() {
if starts_heading_client(line) {
inside_client = true;
continue;
}
if inside_client && line.starts_with("## ") {
break;
}
if inside_client {
csln.push(line);
}
}
let csec = csln.join("\n");
let mut cdn = Vec::new();
let mut bpos = 0;
while let Some(rel) = csec[bpos..].find('`') {
let start = bpos + rel + 1;
let mut end = start;
while end < csec.len() {
let b = csec.as_bytes()[end];
if b.is_ascii_alphanumeric() || b == b'_' {
end += 1;
} else {
break;
}
}
if end > start && csec[end..].starts_with('`') {
let name = csec[start..end].to_string();
if !exclusions.contains(&name.as_str()) {
cdn.push(name);
}
bpos = end + 1;
} else {
bpos = start;
}
}
if cdn.is_empty() {
r.fail("FAIL client unit test table: no backtick fn name extracted from docs/TEST_SPECIFICATION.md");
}
let mut seen = BTreeSet::new();
for name in &cdn {
if seen.contains(name) {
r.fail(&format!(
"FAIL client unit test table: duplicate '{name}'"
));
}
seen.insert(name.clone());
}
let mut crf = Vec::new();
walk_files(&root.join("client/src"), Some("rs"), &mut crf);
crf.sort();
let ccode = fn_names(&crf, false);
if ccode.is_empty() {
r.fail("FAIL client #[test] names: no #[test] fn in client/src/**/*.rs");
}
for name in &cdn {
if !ccode.contains(name) {
r.fail(&format!(
"FAIL client unit test name: '{name}' in docs/TEST_SPECIFICATION.md table but no #[test] fn in client/src/**/*.rs"
));
}
}
let mut jpki_rows = 0usize;
let mut in_jpki = false;
for line in spec.lines() {
if line.starts_with("### JPKI 証明書エラーパスの検証（ID-01）") {
in_jpki = true;
continue;
}
if in_jpki && line.starts_with("### ") {
break;
}
if in_jpki && line.starts_with('|') {
let parts: Vec<&str> = line.split('|').collect();
if parts.len() > 2 {
let cell = parts[1].trim();
if cell.len() >= 3 && cell.starts_with('`') && cell.ends_with('`') {
let inner = &cell[1..cell.len() - 1];
if !inner.is_empty()
&& inner.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
{
jpki_rows += 1;
}
}
}
}
}
if jpki_rows == 0 {
r.fail("FAIL jpki error path table: no data row under 'JPKI 証明書エラーパスの検証（ID-01）' in docs/TEST_SPECIFICATION.md");
}
let mut note_lines = Vec::new();
for (idx, line) in spec.lines().enumerate() {
if jpki_note_n(line).is_some() {
note_lines.push((idx + 1, line.to_string()));
}
}
if note_lines.is_empty() {
r.fail("FAIL jpki error path count: no 'JPKI 証明書エラーパス（N件）' note in docs/TEST_SPECIFICATION.md");
}
for (loc, body) in &note_lines {
let Some(n) = jpki_note_n(body) else { continue };
if n == jpki_rows.to_string() {
continue;
}
if has_words(body, &["当時", "旧", "履歴", "当初"]) {
continue;
}
r.fail(&format!(
"FAIL jpki error path count @ docs/TEST_SPECIFICATION.md:{loc}: note={n} table_rows={jpki_rows} without annotation"
));
}
for (idx, line) in spec.lines().enumerate() {
if !line.contains("JPKI") {
continue;
}
for m in jpki_prose_matches(line) {
let Some(n) = first_digits(&m) else { continue };
if n == jpki_rows.to_string() {
continue;
}
if has_words(line, &["当時", "旧", "履歴", "当初"]) {
continue;
}
r.fail(&format!(
"FAIL jpki error path prose @ docs/TEST_SPECIFICATION.md:{}: {m} vs table_rows={jpki_rows} without annotation",
idx + 1
));
}
}
let ignore_ids = read_text(&root.join("deny.toml"))
.lines()
.filter(|l| is_advisory_ignore_line(l))
.count();
if ignore_ids == 0 {
r.fail("FAIL advisory ignore ids: no 'id = \"RUSTSEC-...\"' entry in deny.toml");
}
let ignore_ids_s = ignore_ids.to_string();
let adocs = [
"docs/SECURITY_ADVISORIES.md",
"docs/HANDOFF.md",
"docs/TASK_INVENTORY.md",
"docs/UNKNOWN_TASKS_INVESTIGATION.md",
];
let ctx_words = [
"RUSTSEC",
"勧告",
"ignore",
"受容",
"脆弱性",
"libsql",
"paste",
"chrono",
];
let ann_words = [
"当時",
"旧",
"履歴",
"当初",
"2026-11-17 時点は11件",
];
for doc in adocs {
let p = root.join(doc);
if !p.is_file() {
r.fail(&format!("FAIL advisory count: missing {doc}"));
continue;
}
let mut ctf = false;
for (idx, line) in read_text(&p).lines().enumerate() {
let matches = advisory_total_matches(line);
if matches.is_empty() && !has_stale_11(line) {
continue;
}
if !has_words(line, &ctx_words) {
continue;
}
let loc = idx + 1;
if has_stale_11(line) {
if has_words(line, &ann_words) {
continue;
}
if has_words(line, &ctx_words) {
r.fail(&format!(
"FAIL advisory stale count @ {doc}:{loc}: 11件 without '2026-11-17 時点は11件' annotation"
));
continue;
}
}
if has_words(line, &ann_words) {
continue;
}
for m in matches {
let Some(n) = first_digits(&m) else { continue };
ctf = true;
r.eqm(
&format!("advisory ignore count @ {doc}:{loc}"),
&ignore_ids_s,
&n,
);
}
}
if !ctf {
r.fail(&format!(
"FAIL advisory count: no current total 'N件' statement in {doc}"
));
}
}
let doc_names_len = dtnames.len().to_string();
for (idx, line) in spec.lines().enumerate() {
let has_tests_digits = line_has_tests_digits(line);
if !has_tests_digits {
continue;
}
if let Some(n) = current_tests_token(line) {
if !n.is_empty() {
r.eqm(
&format!("doc test names current @ docs/TEST_SPECIFICATION.md:{}", idx + 1),
&doc_names_len,
&n,
);
}
continue;
}
for (context, n) in tests_num_matches_old(line) {
if has_words(&context, &["当時", "旧", "履歴", "へ追随", "以前", "当初"]) {
continue;
}
if !n.is_empty() {
r.eqm(
&format!("doc test names current @ docs/TEST_SPECIFICATION.md:{}", idx + 1),
&doc_names_len,
&n,
);
}
}
}
if r.fails > 0 {
eprintln!("doc numbers FAILED ({})", r.fails);
std::process::exit(1);
}
println!(
"doc numbers OK: e2e={} doctor={} migrations={} tests={}",
etot, dchecks, migc, dtnames.len()
);
}
fn find_repo_root() -> Option<PathBuf> {
if let Ok(v) = env::var("REPO_ROOT") {
let p = PathBuf::from(v);
if p.join("scripts").join("test-doc-numbers.sh").is_file() {
return Some(p);
}
}
if let Ok(mut cur) = env::current_dir() {
loop {
if cur.join("scripts").join("test-doc-numbers.sh").is_file() {
return Some(cur);
}
if !cur.pop() {
break;
}
}
}
None
}
fn has_digit_unit(s: &str) -> bool {
let bytes = s.as_bytes();
for i in 0..bytes.len() {
if bytes[i].is_ascii_digit() {
let end = digits_end(s, i);
if s[end..].starts_with('件') {
return true;
}
}
}
false
}
fn backup_triples(joined: &str) -> Vec<(String, String, String)> {
let mut out = Vec::new();
let mut pos = 0;
let fail_pat = "expect_failure";
while let Some(rel) = joined[pos..].find(fail_pat) {
let start = pos + rel;
let mut i = start + fail_pat.len();
let b = joined.as_bytes();
while i < b.len() && !b[i].is_ascii_digit() {
i += 1;
}
if i >= b.len() {
break;
}
let (f, f_end) = digits_at(joined, i).unwrap();
let mut j = f_end;
if !joined[j..].starts_with('件') {
pos = start + 1;
continue;
}
j += '件'.len_utf8();
let mut k = j;
while k < b.len() && !b[k].is_ascii_digit() {
if b[k..].starts_with(b"expect_success") {
break;
}
k += 1;
}
if k >= b.len() || !b[k..].starts_with(b"expect_success") {
pos = start + 1;
continue;
}
k += "expect_success".len();
while k < b.len() && !b[k].is_ascii_digit() {
k += 1;
}
if k >= b.len() {
pos = start + 1;
continue;
}
let (s, s_end) = digits_at(joined, k).unwrap();
if !joined[s_end..].starts_with('件') {
pos = start + 1;
continue;
}
let mut m = s_end + '件'.len_utf8();
let b2 = joined.as_bytes();
while m < b2.len() && !b2[m].is_ascii_digit() && !b2[m..].starts_with("計".as_bytes()) {
m += 1;
}
if m >= b2.len() || !b2[m..].starts_with("計".as_bytes()) {
pos = start + 1;
continue;
}
let after = m + '計'.len_utf8();
let Some((t, t_end)) = digits_at(joined, after) else {
pos = start + 1;
continue;
};
if !joined[t_end..].starts_with('件') {
pos = start + 1;
continue;
}
out.push((f.to_string(), s.to_string(), t.to_string()));
pos = t_end + '件'.len_utf8();
}
out
}
fn contains_year(s: &str) -> bool {
let b = s.as_bytes();
for i in 0..b.len().saturating_sub(4) {
if b[i] == b'2'
&& b[i + 1] == b'0'
&& b[i + 2].is_ascii_digit()
&& b[i + 3].is_ascii_digit()
&& s[i + 4..].starts_with('年')
{
return true;
}
}
false
}
fn line_has_tests_digits(line: &str) -> bool {
let mut pos = 0;
while let Some(rel) = line[pos..].find("tests") {
let i = pos + rel + 5;
if digits_at(line, i).is_some() {
return true;
}
pos = i;
}
false
}
