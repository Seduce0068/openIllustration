#!/usr/bin/env rust-script
#![forbid(unsafe_code)]
use std::env;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
struct Cleanup(PathBuf);
impl Drop for Cleanup {
  fn drop(&mut self) {
    let _ = fs::remove_dir_all(&self.0);
  }
}
#[derive(Clone)]
enum EnvOp {
  Set(String, String),
  Unset(String),
}
fn set(k: &str, v: impl Into<String>) -> EnvOp {
  EnvOp::Set(k.to_string(), v.into())
}
fn unset(k: &str) -> EnvOp {
  EnvOp::Unset(k.to_string())
}
fn r() -> EnvOp {
  set("BACKUP_GPG_RECIPIENT", "test")
}
fn pstr(p: &Path) -> String {
  p.to_string_lossy().to_string()
}
fn bd(p: &Path) -> EnvOp {
  set("BACKUP_DIR", pstr(p))
}
fn ad(p: &Path) -> EnvOp {
  set("ALERT_CMD", pstr(p))
}
fn oc(p: &Path) -> EnvOp {
  set("OFFSITE_COPY_CMD", pstr(p))
}
fn od(p: &Path) -> EnvOp {
  set("OFFSITE_DEST", pstr(p))
}
struct Ctx {
  work: PathBuf,
  script: PathBuf,
  original_path: String,
  stub_root: String,
  failures: i32,
}
fn find_repo_root() -> Result<PathBuf, String> {
  if let Ok(v) = env::var("REPO_ROOT") {
    let p = PathBuf::from(v);
    if p.join("scripts").join("backup-rotate.rs").is_file() {
      return Ok(p);
    }
  }
  if let Ok(mut cur) = env::current_dir() {
    loop {
      if cur.join("scripts").join("backup-rotate.rs").is_file() {
        return Ok(cur);
      }
      if !cur.pop() {
        break;
      }
    }
  }
  Err("could not locate repo root containing scripts/backup-rotate.rs".to_string())
}
fn make_work_dir() -> Result<PathBuf, String> {
  let base = env::temp_dir();
  let nanos = SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .map(|d| d.as_nanos())
    .unwrap_or(0);
  for i in 0..1000u64 {
    let p = base.join(format!("oi-br-{}-{}-{}", std::process::id(), nanos, i));
    match fs::create_dir(&p) {
      Ok(()) => return Ok(p),
      Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
      Err(e) => return Err(e.to_string()),
    }
  }
  Err("failed to create temporary work directory".to_string())
}
fn set_mode(path: &Path, mode: u32) {
  if let Ok(meta) = fs::metadata(path) {
    let mut perms = meta.permissions();
    perms.set_mode(mode);
    let _ = fs::set_permissions(path, perms);
  }
}
fn write_exec(path: &Path, content: &str) -> Result<(), String> {
  fs::write(path, content).map_err(|e| e.to_string())?;
  set_mode(path, 0o755);
  Ok(())
}
fn command_in_path(name: &str) -> Option<PathBuf> {
  let path = env::var("PATH").unwrap_or_default();
  for dir in path.split(':') {
    if dir.is_empty() {
      continue;
    }
    let p = Path::new(dir).join(name);
    if let Ok(m) = fs::metadata(&p) {
      if m.is_file() && (m.permissions().mode() & 0o111) != 0 {
        return Some(p);
      }
    }
  }
  None
}
fn date_output(args: &[&str]) -> String {
  Command::new("date")
    .args(args)
    .output()
    .ok()
    .filter(|o| o.status.success())
    .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    .unwrap_or_default()
}
fn top_entries(dir: &Path) -> Vec<(String, PathBuf)> {
  let mut out = Vec::new();
  if let Ok(rd) = fs::read_dir(dir) {
    for e in rd.flatten() {
      out.push((e.file_name().to_string_lossy().to_string(), e.path()));
    }
  }
  out.sort_by(|a, b| a.0.cmp(&b.0));
  out
}
fn is_file(p: &Path) -> bool {
  fs::metadata(p).map(|m| m.is_file()).unwrap_or(false)
}
fn files_matching<F: Fn(&str) -> bool>(dir: &Path, pred: F) -> Vec<PathBuf> {
  top_entries(dir)
    .into_iter()
    .filter(|(name, p)| is_file(p) && pred(name))
    .map(|(_, p)| p)
    .collect()
}
fn has_entry_matching<F: Fn(&str) -> bool>(dir: &Path, pred: F) -> bool {
  top_entries(dir).iter().any(|(name, _)| pred(name))
}
fn files_plain(dir: &Path) -> Vec<PathBuf> {
  files_matching(dir, |n| n.starts_with("openillustration-") && n.ends_with(".db"))
}
fn files_cipher(dir: &Path) -> Vec<PathBuf> {
  files_matching(dir, |n| {
    n.starts_with("openillustration-") && n.ends_with(".db.gpg")
  })
}
fn files_root(dir: &Path) -> Vec<PathBuf> {
  files_matching(dir, |n| {
    n.starts_with("openillustration-") && n.ends_with(".audit-root")
  })
}
fn has_db_file_max2(dir: &Path) -> bool {
  fn walk(d: &Path, depth: usize) -> bool {
    if depth > 2 {
      return false;
    }
    if let Ok(rd) = fs::read_dir(d) {
      for e in rd.flatten() {
        let p = e.path();
        let ft = match e.file_type() {
          Ok(ft) => ft,
          Err(_) => continue,
        };
        if ft.is_file() && e.file_name() == "openillustration.db" {
          return true;
        }
        if ft.is_dir() && depth + 1 <= 2 && walk(&p, depth + 1) {
          return true;
        }
      }
    }
    false
  }
  walk(dir, 0)
}
fn mode_octal(path: &Path) -> String {
  fs::metadata(path)
    .map(|m| format!("{:o}", m.permissions().mode() & 0o777))
    .unwrap_or_default()
}
fn read_trim(path: &Path) -> String {
  fs::read_to_string(path)
    .unwrap_or_default()
    .trim_end_matches('\n')
    .to_string()
}
impl Ctx {
  fn apply_baseline(&self, cmd: &mut Command) {
    cmd.env("BIN_DIR", self.work.join("bin"));
    cmd.env("GPG_BIN", self.work.join("bin").join("gpg"));
    cmd.env("BACKUP_DIR", self.work.join("backups"));
    cmd.env("DATABASE_URL", format!("file:{}/unused.db", self.work.display()));
    cmd.env("JWT_SECRET", "test_secret_for_backup_rotate_script_123");
    cmd.env("ALLOW_MOCK_AUTH", "1");
    cmd.env("AUDIT_VERIFY_LOG", self.work.join("audit-verify.log"));
    cmd.env("STUB_AUDIT_ROOT", &self.stub_root);
    cmd.env("ALERT_LOG", self.work.join("alerts.log"));
  }
  fn apply_ops(&self, cmd: &mut Command, ops: &[EnvOp]) {
    self.apply_baseline(cmd);
    for op in ops {
      match op {
        EnvOp::Set(k, v) => {
          cmd.env(k, v);
        }
        EnvOp::Unset(k) => {
          cmd.env_remove(k);
        }
      }
    }
  }
  fn run_script(&mut self, ops: &[EnvOp]) -> (bool, String) {
    let mut cmd = Command::new(&self.script);
    self.apply_ops(&mut cmd, ops);
    match cmd.output() {
      Ok(o) => {
        let mut combined = String::from_utf8_lossy(&o.stdout).to_string();
        combined.push_str(&String::from_utf8_lossy(&o.stderr));
        let _ = fs::write(self.work.join("out.log"), &combined);
        (o.status.success(), combined)
      }
      Err(e) => {
        let msg = format!("spawn error: {e}\n");
        let _ = fs::write(self.work.join("out.log"), &msg);
        (false, msg)
      }
    }
  }
  fn ok(&mut self, name: &str, ops: &[EnvOp]) {
    let (ok, combined) = self.run_script(ops);
    if ok {
      println!("PASS {name}");
    } else {
      println!("FAIL {name}: expected success but failed");
      eprintln!("{combined}");
      self.failures += 1;
    }
  }
  fn bad(&mut self, name: &str, ops: &[EnvOp]) {
    let (ok, _) = self.run_script(ops);
    if ok {
      println!("FAIL {name}: expected failure but succeeded");
      self.failures += 1;
    } else {
      println!("PASS {name}");
    }
  }
  fn okr(&mut self, name: &str, extra: &[EnvOp]) {
    let mut ops = vec![r()];
    ops.extend_from_slice(extra);
    self.ok(name, &ops);
  }
  fn badr(&mut self, name: &str, extra: &[EnvOp]) {
    let mut ops = vec![r()];
    ops.extend_from_slice(extra);
    self.bad(name, &ops);
  }
  fn okin(&mut self, name: &str, dir: &Path, extra: &[EnvOp]) {
    let mut ops = vec![r(), bd(dir)];
    ops.extend_from_slice(extra);
    self.ok(name, &ops);
  }
  fn badin(&mut self, name: &str, dir: &Path, extra: &[EnvOp]) {
    let mut ops = vec![r(), bd(dir)];
    ops.extend_from_slice(extra);
    self.bad(name, &ops);
  }
  fn chk(&mut self, name: &str, ok: bool) {
    if ok {
      println!("PASS {name}");
    } else {
      println!("FAIL {name}");
      self.failures += 1;
    }
  }
  fn new_backup_dir(&self, name: &str) -> PathBuf {
    let p = self.work.join(name);
    let _ = fs::create_dir_all(&p);
    set_mode(&p, 0o700);
    p
  }
  fn cleanup_no_leftovers(&mut self, name: &str, dir: &Path) {
    let leftover_temp = has_entry_matching(dir, |n| n.starts_with(".openillustration-"));
    let leftover_db = has_db_file_max2(dir);
    if leftover_temp {
      println!("FAIL {name}: leftover temp dir/file");
      self.failures += 1;
    } else if leftover_db {
      println!("FAIL {name}: leftover plaintext temp DB");
      self.failures += 1;
    } else {
      println!("PASS {name}: no temp dir / plaintext temp DB left");
    }
  }
  fn plaintext_retained(&mut self, name: &str, dir: &Path) {
    let plains = files_plain(dir);
    let ok = plains.len() == 1
      && fs::read(&plains[0]).map(|b| b == b"dummy backup").unwrap_or(false);
    self.chk(&format!("{name}: plaintext retained and restorable"), ok);
  }
  fn ciphertext_published(&mut self, name: &str, dir: &Path) {
    let ciphers = files_cipher(dir);
    let ok = ciphers.len() == 1
      && fs::read(&ciphers[0])
        .map(|b| b == b"dummy encrypted")
        .unwrap_or(false);
    self.chk(&format!("{name}: ciphertext published"), ok);
  }
}
fn write_common_stubs(ctx: &Ctx) -> Result<(), String> {
  let bin = ctx.work.join("bin");
  write_exec(
    &bin.join("backup_db"),
    r#"#!/bin/sh
while [ "$#" -gt 0 ]; do
 if [ "$1" = --output ]; then printf 'dummy backup' >"$2"; exit 0; fi
 shift
done
exit 1
"#,
  )?;
  write_exec(&bin.join("verify_backup"), "#!/bin/sh\necho 'dummy verify'\n")?;
  write_exec(
    &bin.join("verify_audit_log"),
    r#"#!/bin/sh
[ -n "${AUDIT_VERIFY_LOG:-}" ] && printf '%s\n' "$*" >> "$AUDIT_VERIFY_LOG"
echo "audit_chain_digest: count=1 first=Some(1) last=Some(1) root=${STUB_AUDIT_ROOT}"
echo "audit_log_verification: OK"
"#,
  )?;
  write_exec(
    &bin.join("gpg"),
    r#"#!/bin/sh
while [ "$#" -gt 0 ]; do
 if [ "$1" = --output ]; then printf 'dummy encrypted' >"$2"; exit 0; fi
 shift
done
exit 1
"#,
  )?;
  Ok(())
}
fn main() {
  match run() {
    Ok(0) => {
      println!("backup-rotate tests OK");
      std::process::exit(0);
    }
    Ok(n) => {
      eprintln!("backup-rotate tests FAILED ({n})");
      std::process::exit(1);
    }
    Err(e) => {
      eprintln!("error: {e}");
      std::process::exit(1);
    }
  }
}
fn sleep1() {
  std::thread::sleep(Duration::from_secs(1));
}
fn run() -> Result<i32, String> {
  let repo_root = find_repo_root()?;
  let script_src = repo_root.join("scripts").join("backup-rotate.rs");
  let work = make_work_dir()?;
  let _cleanup = Cleanup(work.clone());
  let script = work.join("backup-rotate-bin");
  let compile = Command::new("rustc")
    .args(["--edition", "2021", "-O"])
    .arg(&script_src)
    .arg("-o")
    .arg(&script)
    .output()
    .map_err(|e| format!("failed to run rustc: {e}"))?;
  if !compile.status.success() {
    return Err(format!(
      "rustc failed to compile backup-rotate.rs: {}",
      String::from_utf8_lossy(&compile.stderr)
    ));
  }
  for sub in ["bin", "backups", "offsite"] {
    fs::create_dir_all(work.join(sub)).map_err(|e| e.to_string())?;
  }
  set_mode(&work.join("backups"), 0o700);
  let stub_root = "aaaabbbbccccddddeeeeffff00001111aaaabbbbccccddddeeeeffff00001111";
  let mut ctx = Ctx {
    work: work.clone(),
    script: script.clone(),
    original_path: env::var("PATH").unwrap_or_default(),
    stub_root: stub_root.to_string(),
    failures: 0,
  };
  write_common_stubs(&ctx)?;
  let bin_dir = work.join("bin");
  let backups = work.join("backups");
  let offsite = work.join("offsite");
  let alert_log = work.join("alerts.log");
  let alert_cmd = work.join("alert.sh");
  ctx.bad("no recipient", &[unset("BACKUP_GPG_RECIPIENT"), unset("ALLOW_UNENCRYPTED_BACKUP")]);
  ctx.bad(
    "offsite plaintext refused",
    &[unset("BACKUP_GPG_RECIPIENT"), set("OFFSITE_COPY_CMD", "/bin/true"), set("OFFSITE_DEST", "/tmp")],
  );
  ctx.badr("invalid retention", &[set("RETENTION_DAYS", "abc")]);
  ctx.badr("octal retention (08)", &[set("RETENTION_DAYS", "08")]);
  ctx.badr("retention above max (20001)", &[set("RETENTION_DAYS", "20001")]);
  ctx.badr("retention far above max (100000)", &[set("RETENTION_DAYS", "100000")]);
  ctx.badr("octal min_keep (08)", &[set("MIN_KEEP", "08")]);
  ctx.badr("zero min_keep", &[set("MIN_KEEP", "0")]);
  ctx.badr("min_keep above max (1001)", &[set("MIN_KEEP", "1001")]);
  ctx.badr("min_keep far above max (100000)", &[set("MIN_KEEP", "100000")]);
  ctx.badr("min_keep overflow wrap (2^64+1)", &[set("MIN_KEEP", "18446744073709551617")]);
  ctx.badr("alert without dest", &[set("OFFSITE_COPY_CMD", "/bin/true")]);
  ctx.badr("missing gpg", &[set("GPG_BIN", "/no/such/gpg")]);
  ctx.badr("missing alert cmd", &[set("ALERT_CMD", "/no/such/cmd")]);
  let loose_dir = work.join("backups-loose");
  fs::create_dir_all(&loose_dir).map_err(|e| e.to_string())?;
  set_mode(&loose_dir, 0o755);
  ctx.badin("loose (0755) backup dir rejected", &loose_dir, &[]);
  let escape_dir = work.join("backups-prefix-escape");
  fs::create_dir_all(&escape_dir).map_err(|e| e.to_string())?;
  ctx.badin("path-escaping BACKUP_PREFIX rejected", &escape_dir, &[set("BACKUP_PREFIX", "../escape")]);
  ctx.badin("empty BACKUP_PREFIX rejected", &escape_dir, &[set("BACKUP_PREFIX", "")]);
  ctx.badin("glob BACKUP_PREFIX rejected", &escape_dir, &[set("BACKUP_PREFIX", "a*")]);
  ctx.badin("slash BACKUP_PREFIX rejected", &escape_dir, &[set("BACKUP_PREFIX", "a/b")]);
  let prefix_alert_log = work.join("prefix-alert.log");
  let prefix_alert_bin = work.join("prefix-alert.sh");
  write_exec(
    &prefix_alert_bin,
    "#!/bin/sh\nprintf '%s\\n' \"$1\" >> \"${PREFIX_ALERT_LOG:?}\"\n",
  )?;
  ctx.badin(
    "invalid prefix fires alert",
    &escape_dir,
    &[
      set("BACKUP_PREFIX", "../escape"),
      ad(&prefix_alert_bin),
      set("PREFIX_ALERT_LOG", pstr(&prefix_alert_log)),
    ],
  );
  ctx.chk(
    "invalid BACKUP_PREFIX notified via ALERT_CMD",
    fs::read_to_string(&prefix_alert_log)
      .map(|s| s.contains("openIllustration backup failed"))
      .unwrap_or(false),
  );
  ctx.chk(
    "escaping BACKUP_PREFIX rejected without artifacts",
    !has_entry_matching(&escape_dir, |_| true),
  );
  ctx.chk(
    "no artifact written to loosely-permissioned directory",
    !has_entry_matching(&loose_dir, |n| n.starts_with("openillustration-")),
  );
  ctx.okr(
    "plain backup (opt-out)",
    &[unset("BACKUP_GPG_RECIPIENT"), set("ALLOW_UNENCRYPTED_BACKUP", "1")],
  );
  sleep1();
  ctx.okr("encrypted backup", &[]);
  sleep1();
  ctx.okr(
    "explicit retention/min_keep (30/3)",
    &[set("RETENTION_DAYS", "30"), set("MIN_KEEP", "3")],
  );
  sleep1();
  ctx.okr("max retention (20000)", &[set("RETENTION_DAYS", "20000")]);
  sleep1();
  let prune_dir = ctx.new_backup_dir("prune-max-retention");
  let old_artifact = prune_dir.join("openillustration-19900101T000000Z.db.gpg");
  fs::write(&old_artifact, "old backup").map_err(|e| e.to_string())?;
  let _ = Command::new("touch").args(["-d", "@1"]).arg(&old_artifact).status();
  ctx.okin(
    "prune old generation at max retention (20000)",
    &prune_dir,
    &[set("RETENTION_DAYS", "20000"), set("MIN_KEEP", "1")],
  );
  ctx.chk(
    "old generation pruned at max retention",
    !old_artifact.exists(),
  );
  ctx.okr("max min_keep (1000)", &[set("MIN_KEEP", "1000")]);
  let min_keep_dir = ctx.new_backup_dir("min-keep-protection");
  let mut mk_kept = Vec::new();
  let mut mk_pruned = Vec::new();
  for day in 1..=6 {
    let f = min_keep_dir.join(format!("openillustration-2099010{}T000000Z.db.gpg", day));
    fs::write(&f, "old backup").map_err(|e| e.to_string())?;
    let _ = Command::new("touch").args(["-d", "@1"]).arg(&f).status();
    if day > 3 {
      mk_kept.push(f);
    } else {
      mk_pruned.push(f);
    }
  }
  ctx.okin(
    "MIN_KEEP protects newest generations",
    &min_keep_dir,
    &[set("RETENTION_DAYS", "30"), set("MIN_KEEP", "3")],
  );
  let mut mk_bad = 0;
  for f in &mk_kept {
    if !f.exists() {
      println!("FAIL expected kept generation missing: {}", f.display());
      mk_bad = 1;
    }
  }
  for f in &mk_pruned {
    if f.exists() {
      println!("FAIL expected pruned generation still present: {}", f.display());
      mk_bad = 1;
    }
  }
  ctx.chk("MIN_KEEP kept newest 3 and pruned older 3 generations", mk_bad == 0);
  let kept_dir = ctx.new_backup_dir("kept-log");
  for day in 1..=3 {
    let f = kept_dir.join(format!("openillustration-2099010{}T000000Z.db.gpg", day));
    fs::write(&f, "old backup").map_err(|e| e.to_string())?;
    let _ = Command::new("touch").args(["-d", "@1"]).arg(&f).status();
  }
  ctx.okin(
    "kept log reflects actual kept count",
    &kept_dir,
    &[set("RETENTION_DAYS", "30"), set("MIN_KEEP", "2")],
  );
  let out_log = fs::read_to_string(work.join("out.log")).unwrap_or_default();
  ctx.chk(
    "kept log reports kept=3 (= scanned 4 - pruned 1)",
    out_log.contains("==> complete: kept=3 pruned=1 retention_days=30"),
  );
  let copy_sh = work.join("copy.sh");
  write_exec(&copy_sh, "#!/bin/sh\ncp \"$1\" \"$2/\"\n")?;
  sleep1();
  ctx.okr("offsite copy", &[oc(&copy_sh), od(&offsite)]);
  ctx.chk("offsite artifact", has_entry_matching(&offsite, |_| true));
  ctx.chk(
    "offsite audit root",
    has_entry_matching(&offsite, |n| n.ends_with(".audit-root")),
  );
  let fail_sh = work.join("fail.sh");
  write_exec(&fail_sh, "#!/bin/sh\nexit 7\n")?;
  sleep1();
  ctx.badr("offsite failure propagates", &[oc(&fail_sh), od(&offsite)]);
  write_exec(
    &alert_cmd,
    "#!/bin/sh\nprintf '%s\\n' \"$1\" >> \"$ALERT_LOG\"\n",
  )?;
  sleep1();
  ctx.badr(
    "failing run with alert",
    &[ad(&alert_cmd), oc(&fail_sh), od(&offsite)],
  );
  ctx.chk(
    "alert invoked",
    fs::metadata(&alert_log).map(|m| m.len() > 0).unwrap_or(false),
  );
  let order_copy = work.join("order-copy.sh");
  write_exec(
    &order_copy,
    "#!/bin/sh\nprintf '%s\\n' \"${1##*/}\" >> \"$COPY_LOG\"\ncp \"$1\" \"$2/\"\n",
  )?;
  let copy_log = work.join("copy-order.log");
  let _ = fs::write(&copy_log, "");
  let order_dir = ctx.new_backup_dir("offsite-order");
  let order_dest = work.join("offsite-order-dest");
  fs::create_dir_all(&order_dest).map_err(|e| e.to_string())?;
  sleep1();
  ctx.okin(
    "offsite copies audit root before artifact",
    &order_dir,
    &[oc(&order_copy), od(&order_dest), set("COPY_LOG", pstr(&copy_log))],
  );
  let copy_calls: Vec<String> = fs::read_to_string(&copy_log)
    .unwrap_or_default()
    .lines()
    .map(|l| l.to_string())
    .collect();
  let order_ok = copy_calls.len() == 3
    && copy_calls[0].ends_with(".audit-root")
    && copy_calls[1].ends_with(".db.gpg")
    && copy_calls[2].ends_with(".db.gpg.asc");
  if !order_ok {
    eprintln!("actual: {}", copy_calls.join(" "));
  }
  ctx.chk("offsite copy order", order_ok);
  ctx.chk(
    "offsite dest has root and artifact",
    has_entry_matching(&order_dest, |n| n.ends_with(".audit-root"))
      && has_entry_matching(&order_dest, |n| n.ends_with(".db.gpg")),
  );
  let second_fail = work.join("second-copy-fail.sh");
  write_exec(
    &second_fail,
    r#"#!/bin/sh
count=0
[ -f "$COPY_COUNT" ] && count="$(cat "$COPY_COUNT")"
count=$((count + 1))
printf '%s' "$count" >"$COPY_COUNT"
if [ "$count" -eq 1 ]; then cp "$1" "$2/"; exit 0; fi
exit 17
"#,
  )?;
  let copy_count = work.join("partial-copy-count");
  let _ = fs::write(&copy_count, "");
  let _ = fs::write(&alert_log, "");
  let partial_dir = ctx.new_backup_dir("offsite-partial");
  let partial_dest = work.join("offsite-partial-dest");
  fs::create_dir_all(&partial_dest).map_err(|e| e.to_string())?;
  sleep1();
  ctx.badin(
    "second offsite copy failure propagates",
    &partial_dir,
    &[
      oc(&second_fail),
      od(&partial_dest),
      ad(&alert_cmd),
      set("COPY_COUNT", pstr(&copy_count)),
    ],
  );
  let partial_log = fs::read_to_string(work.join("out.log")).unwrap_or_default();
  let warning_line = partial_log
    .lines()
    .find(|l| l.contains("offsite copy partially completed"))
    .unwrap_or("");
  let pd_s = pstr(&partial_dir);
  let pdest_s = pstr(&partial_dest);
  ctx.chk(
    "partial warning fixed text",
    !warning_line.is_empty()
      && !warning_line.contains(&pd_s)
      && !warning_line.contains(&pdest_s)
      && !warning_line.contains("db.gpg"),
  );
  ctx.chk(
    "partial state audit root only",
    has_entry_matching(&partial_dest, |n| n.ends_with(".audit-root"))
      && !has_entry_matching(&partial_dest, |n| n.ends_with(".db.gpg")),
  );
  ctx.chk(
    "alert on partial copy failure",
    fs::read_to_string(&alert_log)
      .map(|s| s.contains("openIllustration backup failed at offsite"))
      .unwrap_or(false),
  );
  let heartbeat_dir = ctx.new_backup_dir("heartbeat");
  sleep1();
  ctx.okin("heartbeat published on success", &heartbeat_dir, &[]);
  let heartbeat = heartbeat_dir.join(".last-success");
  let hb = read_trim(&heartbeat);
  let hb_shape = hb.len() == 20
    && hb.as_bytes()[4] == b'-'
    && hb.as_bytes()[7] == b'-'
    && hb.as_bytes()[10] == b'T'
    && hb.as_bytes()[13] == b':'
    && hb.as_bytes()[16] == b':'
    && hb.as_bytes()[19] == b'Z'
    && hb.bytes().enumerate().all(|(i, b)| {
      i == 4 || i == 7 || i == 10 || i == 13 || i == 16 || i == 19 || b.is_ascii_digit()
    });
  ctx.chk(
    "heartbeat RFC3339 0600",
    heartbeat.is_file() && mode_octal(&heartbeat) == "600" && hb_shape,
  );
  let heartbeat_before = read_trim(&heartbeat);
  let _ = fs::write(&alert_log, "");
  sleep1();
  ctx.badin(
    "heartbeat not updated on failure",
    &heartbeat_dir,
    &[oc(&fail_sh), od(&offsite)],
  );
  ctx.chk(
    "heartbeat unchanged on failure",
    read_trim(&heartbeat) == heartbeat_before,
  );
  let failing_find = work.join("failing-find");
  write_exec(&failing_find, "#!/bin/sh\necho 'simulated find failure' >&2\nexit 42\n")?;
  let _ = fs::write(&alert_log, "");
  sleep1();
  ctx.badr(
    "find failure propagates",
    &[set("FIND_BIN", pstr(&failing_find)), ad(&alert_cmd)],
  );
  ctx.chk(
    "alert invoked on find failure",
    fs::metadata(&alert_log).map(|m| m.len() > 0).unwrap_or(false),
  );
  let find_out = fs::read_to_string(work.join("out.log")).unwrap_or_default();
  ctx.chk("no complete on find failure", !find_out.contains("==> complete:"));
  ctx.chk(
    "rotation temp file cleaned up",
    !has_entry_matching(&backups, |n| n.starts_with(".openillustration-rotate.")),
  );
  let script_text = fs::read_to_string(&script_src).unwrap_or_default();
  ctx.chk(
    "INT/TERM converted to exit (EXIT trap cleanup)",
    script_text.contains("trap \"exit 130\" INT") && script_text.contains("trap \"exit 143\" TERM"),
  );
  let fail_verify_bin = work.join("fail-verify-bin");
  fs::create_dir_all(&fail_verify_bin).map_err(|e| e.to_string())?;
  fs::copy(bin_dir.join("backup_db"), fail_verify_bin.join("backup_db")).map_err(|e| e.to_string())?;
  set_mode(&fail_verify_bin.join("backup_db"), 0o755);
  write_exec(
    &fail_verify_bin.join("verify_backup"),
    "#!/bin/sh\necho 'simulated verify failure' >&2\nexit 9\n",
  )?;
  let cleanup_dir = ctx.new_backup_dir("cleanup-verify");
  ctx.badin(
    "cleanup on verify_backup failure",
    &cleanup_dir,
    &[set("BIN_DIR", pstr(&fail_verify_bin))],
  );
  ctx.cleanup_no_leftovers("verify_backup failure", &cleanup_dir);
  let audit_log = work.join("audit-verify.log");
  let _ = fs::write(&audit_log, "");
  let audit_ok_dir = ctx.new_backup_dir("audit-verify-ok");
  ctx.okin(
    "verify_audit_log invoked on success",
    &audit_ok_dir,
    &[unset("AUDIT_EXPECT_ROOT")],
  );
  let audit_text = fs::read_to_string(&audit_log).unwrap_or_default();
  ctx.chk(
    "verify_audit_log on tmp_db",
    audit_text.contains(&format!("--database-url file:{}", audit_ok_dir.display()))
      && audit_text.lines().any(|line| {
        line.ends_with("/openillustration.db")
          && line.contains("/.openillustration-")
          && line.contains("--database-url file:")
      }),
  );
  let expect_root = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
  let _ = fs::write(&audit_log, "");
  let expect_root_dir = ctx.new_backup_dir("audit-expect-root");
  ctx.okin(
    "AUDIT_EXPECT_ROOT forwarded to verify_audit_log",
    &expect_root_dir,
    &[set("AUDIT_EXPECT_ROOT", expect_root)],
  );
  ctx.chk(
    "AUDIT_EXPECT_ROOT forwarded as --expect-root",
    fs::read_to_string(&audit_log)
      .map(|s| s.contains(&format!("--expect-root {expect_root}")))
      .unwrap_or(false),
  );
  let root_files = files_root(&expect_root_dir);
  let db_files = files_matching(&expect_root_dir, |n| {
    n.starts_with("openillustration-") && (n.ends_with(".db") || n.ends_with(".db.gpg"))
  });
  if root_files.len() == 1 && db_files.len() == 1 {
    let root_name = root_files[0].file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let db_name = db_files[0].file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let root_stamp = root_name.trim_start_matches("openillustration-").trim_end_matches(".audit-root");
    let db_stamp = db_name.trim_start_matches("openillustration-").trim_end_matches(".gpg").trim_end_matches(".db");
    ctx.chk(".audit-root published with the same stamp as the artifact", root_stamp == db_stamp);
    ctx.chk(".audit-root mode is 600", mode_octal(&root_files[0]) == "600");
    ctx.chk(".audit-root contains the freshly computed root", read_trim(&root_files[0]) == ctx.stub_root);
    ctx.chk(
      "computed root not echoed to stdout/stderr",
      !fs::read_to_string(work.join("out.log")).unwrap_or_default().contains(&ctx.stub_root),
    );
  } else {
    ctx.chk(".audit-root / artifact count match", false);
  }
  let _ = fs::write(&audit_log, "");
  let no_expect_dir = ctx.new_backup_dir("audit-no-expect-root");
  ctx.okin(
    "no --expect-root when AUDIT_EXPECT_ROOT unset",
    &no_expect_dir,
    &[unset("AUDIT_EXPECT_ROOT")],
  );
  ctx.chk(
    "no --expect-root when AUDIT_EXPECT_ROOT unset",
    !fs::read_to_string(&audit_log).unwrap_or_default().contains("--expect-root"),
  );
  let mismatch_root = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
  let mismatch_bin = work.join("mismatch-audit-bin");
  fs::create_dir_all(&mismatch_bin).map_err(|e| e.to_string())?;
  fs::copy(bin_dir.join("backup_db"), mismatch_bin.join("backup_db")).map_err(|e| e.to_string())?;
  set_mode(&mismatch_bin.join("backup_db"), 0o755);
  fs::copy(bin_dir.join("verify_backup"), mismatch_bin.join("verify_backup")).map_err(|e| e.to_string())?;
  set_mode(&mismatch_bin.join("verify_backup"), 0o755);
  write_exec(
    &mismatch_bin.join("verify_audit_log"),
    r#"#!/bin/sh
[ -n "${AUDIT_VERIFY_LOG:-}" ] && printf 'MISMATCHED_ROOT %s\n' "$*" >> "$AUDIT_VERIFY_LOG"
echo "ERROR: audit root mismatch (expected and computed roots withheld)" >&2
exit 1
"#,
  )?;
  let mismatch_dir = ctx.new_backup_dir("audit-root-mismatch");
  let _ = fs::write(&alert_log, "");
  let mismatch_log = work.join("mismatch-audit.log");
  let _ = fs::write(&mismatch_log, "");
  ctx.badin(
    "mismatched AUDIT_EXPECT_ROOT is fail-closed",
    &mismatch_dir,
    &[
      set("BIN_DIR", pstr(&mismatch_bin)),
      ad(&alert_cmd),
      set("AUDIT_VERIFY_LOG", pstr(&mismatch_log)),
      set("AUDIT_EXPECT_ROOT", mismatch_root),
    ],
  );
  let mut nonleak_bad = 0;
  let alert_text = fs::read_to_string(&alert_log).unwrap_or_default();
  if alert_text.contains(mismatch_root) {
    println!("FAIL mismatched root leaked into ALERT log");
    nonleak_bad = 1;
  }
  if fs::read_to_string(work.join("out.log")).unwrap_or_default().contains(mismatch_root) {
    println!("FAIL mismatched root leaked into script stderr/stdout");
    nonleak_bad = 1;
  }
  if fs::read_to_string(&mismatch_log).unwrap_or_default().contains(&format!("--expect-root {mismatch_root}")) {
    println!("PASS mismatch root forwarded");
  } else {
    println!("FAIL mismatch root not forwarded");
    nonleak_bad = 1;
  }
  if alert_text.contains("openIllustration backup failed at verify_audit_log") {
    println!("PASS alert invoked at verify_audit_log on root mismatch");
  } else {
    println!("FAIL alert missing failing stage on root mismatch");
    nonleak_bad = 1;
  }
  ctx.chk("mismatch root non-leak", nonleak_bad == 0);
  let (_, bad_root_output) = ctx.run_script(&[
    r(),
    bd(&mismatch_dir),
    set("AUDIT_EXPECT_ROOT", "not-hex"),
  ]);
  ctx.chk(
    "invalid AUDIT_EXPECT_ROOT rejected",
    bad_root_output.contains("AUDIT_EXPECT_ROOT must be a 64-character hexadecimal Merkle root")
      && !bad_root_output.contains("not-hex"),
  );
  let fail_audit_bin = work.join("fail-audit-bin");
  fs::create_dir_all(&fail_audit_bin).map_err(|e| e.to_string())?;
  fs::copy(bin_dir.join("backup_db"), fail_audit_bin.join("backup_db")).map_err(|e| e.to_string())?;
  set_mode(&fail_audit_bin.join("backup_db"), 0o755);
  fs::copy(bin_dir.join("verify_backup"), fail_audit_bin.join("verify_backup")).map_err(|e| e.to_string())?;
  set_mode(&fail_audit_bin.join("verify_backup"), 0o755);
  write_exec(
    &fail_audit_bin.join("verify_audit_log"),
    r#"#!/bin/sh
[ -n "${AUDIT_VERIFY_LOG:-}" ] && printf 'FAILED_AUDIT %s\n' "$*" >> "$AUDIT_VERIFY_LOG"
echo "simulated audit verify failure" >&2
exit 10
"#,
  )?;
  let cleanup_audit_dir = ctx.new_backup_dir("cleanup-audit");
  let _ = fs::write(&alert_log, "");
  let audit_fail_log = work.join("audit-fail.log");
  ctx.badin(
    "verify_audit_log failure is fail-closed",
    &cleanup_audit_dir,
    &[
      set("BIN_DIR", pstr(&fail_audit_bin)),
      ad(&alert_cmd),
      set("AUDIT_VERIFY_LOG", pstr(&audit_fail_log)),
    ],
  );
  ctx.cleanup_no_leftovers("verify_audit_log failure", &cleanup_audit_dir);
  ctx.chk(
    "verify_audit failure marker",
    fs::read_to_string(&audit_fail_log)
      .map(|s| s.lines().any(|l| l.starts_with("FAILED_AUDIT ")))
      .unwrap_or(false),
  );
  ctx.chk(
    "verify_audit_failure no artifact",
    !has_entry_matching(&cleanup_audit_dir, |n| {
      n.starts_with("openillustration-") && (n.ends_with(".db") || n.ends_with(".db.gpg"))
    }),
  );
  ctx.chk(
    "alert invoked on verify_audit_log failure",
    fs::metadata(&alert_log).map(|m| m.len() > 0).unwrap_or(false),
  );
  ctx.chk(
    "alert includes failing stage",
    fs::read_to_string(&alert_log)
      .unwrap_or_default()
      .contains("openIllustration backup failed at verify_audit_log"),
  );
  let fail_gpg = work.join("fail-gpg");
  write_exec(&fail_gpg, "#!/bin/sh\necho 'simulated gpg failure' >&2\nexit 8\n")?;
  let cleanup_gpg_dir = ctx.new_backup_dir("cleanup-gpg");
  ctx.badin(
    "cleanup on gpg failure",
    &cleanup_gpg_dir,
    &[set("GPG_BIN", pstr(&fail_gpg))],
  );
  ctx.cleanup_no_leftovers("gpg failure", &cleanup_gpg_dir);
  ctx.plaintext_retained("gpg failure", &cleanup_gpg_dir);
  let sig_dir = ctx.new_backup_dir("signature");
  ctx.okin("detached signature published", &sig_dir, &[]);
  let sig_ciphers = files_cipher(&sig_dir);
  let sig_files = files_matching(&sig_dir, |n| {
    n.starts_with("openillustration-") && n.ends_with(".db.gpg.asc")
  });
  let mut sig_name = String::new();
  if sig_ciphers.len() == 1
    && sig_files.len() == 1
    && pstr(&sig_files[0]) == format!("{}.asc", pstr(&sig_ciphers[0]))
    && fs::metadata(&sig_files[0]).map(|m| m.len() > 0).unwrap_or(false)
  {
    sig_name = sig_files[0].file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    println!("PASS signature beside ciphertext");
  } else {
    println!("FAIL detached signature missing or misplaced");
    ctx.failures += 1;
  }
  ctx.chk(
    "signature filename reported",
    !sig_name.is_empty()
      && fs::read_to_string(work.join("out.log"))
        .unwrap_or_default()
        .contains(&format!("detached signature: {sig_name}")),
  );
  let sign_fail_gpg = work.join("sign-fail-gpg");
  write_exec(
    &sign_fail_gpg,
    r#"#!/bin/sh
while [ "$#" -gt 0 ]; do
 if [ "$1" = --detach-sign ]; then exit 14; fi
 if [ "$1" = --output ]; then printf 'dummy encrypted' >"$2"; exit 0; fi
 shift
done
exit 1
"#,
  )?;
  let sign_fail_dir = ctx.new_backup_dir("sign-fail");
  ctx.badin(
    "signature failure is fail-closed",
    &sign_fail_dir,
    &[set("GPG_BIN", pstr(&sign_fail_gpg))],
  );
  ctx.plaintext_retained("signature failure", &sign_fail_dir);
  ctx.chk(
    "signature failure: no ciphertext or signature published",
    !has_entry_matching(&sign_fail_dir, |n| {
      n.starts_with("openillustration-") && (n.ends_with(".db.gpg") || n.ends_with(".db.gpg.asc"))
    }),
  );
  ctx.cleanup_no_leftovers("signature failure", &sign_fail_dir);
  let publish_fail_gpg = work.join("publish-assert-fail-gpg");
  write_exec(
    &publish_fail_gpg,
    r#"#!/usr/bin/env bash
src="${!#}"
while [ "$#" -gt 0 ]; do
 if [ "$1" = --output ]; then printf 'dummy encrypted' > "$2"; break; fi
 shift
done
ln -s "${src}.missing" "${src}.gpg"
"#,
  )?;
  let publish_dir = ctx.new_backup_dir("publish-assert-fail");
  ctx.badin(
    "assert_publishable failure on ciphertext publish",
    &publish_dir,
    &[set("GPG_BIN", pstr(&publish_fail_gpg))],
  );
  ctx.plaintext_retained("assert_publishable failure", &publish_dir);
  let mv_fail_bin = work.join("mv-fail-bin");
  fs::create_dir_all(&mv_fail_bin).map_err(|e| e.to_string())?;
  write_exec(
    &mv_fail_bin.join("mv"),
    r#"#!/bin/sh
for arg in "$@"; do
 case "$arg" in *.gpg) exit 12 ;; esac
done
exec /bin/mv "$@"
"#,
  )?;
  let publish_mv_dir = ctx.new_backup_dir("publish-mv-fail");
  let mv_path = format!("{}:{}", pstr(&mv_fail_bin), ctx.original_path);
  ctx.badin(
    "mv failure on ciphertext publish",
    &publish_mv_dir,
    &[set("PATH", mv_path)],
  );
  ctx.plaintext_retained("mv failure", &publish_mv_dir);
  let rm_fail_bin = work.join("rm-fail-bin");
  fs::create_dir_all(&rm_fail_bin).map_err(|e| e.to_string())?;
  write_exec(
    &rm_fail_bin.join("rm"),
    r#"#!/bin/sh
for arg in "$@"; do
 case "$arg" in *.db) exit 13 ;; esac
done
exec /bin/rm "$@"
"#,
  )?;
  let _ = fs::write(&alert_log, "");
  let publish_rm_dir = ctx.new_backup_dir("publish-rm-fail");
  let rm_path = format!("{}:{}", pstr(&rm_fail_bin), ctx.original_path);
  ctx.badin(
    "rm failure on plaintext removal",
    &publish_rm_dir,
    &[set("PATH", rm_path), ad(&alert_cmd)],
  );
  ctx.ciphertext_published("rm failure", &publish_rm_dir);
  ctx.plaintext_retained("rm failure", &publish_rm_dir);
  ctx.chk(
    "alert invoked on rm failure",
    fs::metadata(&alert_log).map(|m| m.len() > 0).unwrap_or(false),
  );
  ctx.cleanup_no_leftovers("rm failure", &publish_rm_dir);
  let cleanup_offsite_dir = ctx.new_backup_dir("cleanup-offsite");
  ctx.badin(
    "cleanup on offsite failure",
    &cleanup_offsite_dir,
    &[oc(&fail_sh), od(&offsite)],
  );
  ctx.cleanup_no_leftovers("offsite failure", &cleanup_offsite_dir);
  let cleanup_find_dir = ctx.new_backup_dir("cleanup-find");
  ctx.badin(
    "cleanup on find failure",
    &cleanup_find_dir,
    &[set("FIND_BIN", pstr(&failing_find))],
  );
  ctx.cleanup_no_leftovers("find failure", &cleanup_find_dir);
  let artifacts = files_cipher(&backups);
  if artifacts.is_empty() {
    println!("FAIL no encrypted artifact to check");
    ctx.failures += 1;
  } else {
    ctx.chk(
      "artifacts are mode 600 (umask 077)",
      artifacts.iter().all(|a| mode_octal(a) == "600"),
    );
  }
  let temps = top_entries(&backups)
    .into_iter()
    .filter(|(n, p)| n.starts_with(".openillustration-") && p.is_dir())
    .collect::<Vec<_>>();
  ctx.chk("no leftover temp directories", temps.is_empty());
  let now = date_output(&["-u", "+%s"]).parse::<i64>().unwrap_or(0);
  for offset in -5..=5 {
    let stamp = date_output(&["-u", "-d", &format!("@{}", now + offset), "+%Y%m%dT%H%M%SZ"]);
    let link = backups.join(format!("linktest-{}.db", stamp));
    let _ = fs::remove_file(&link);
    symlink(work.join("nowhere"), &link).map_err(|e| e.to_string())?;
  }
  ctx.badr("symlink target refused", &[set("BACKUP_PREFIX", "linktest")]);
  ctx.chk(
    "no artifact published at symlink target",
    !has_entry_matching(&backups, |n| n.starts_with("linktest-") && n.ends_with(".db.gpg")),
  );
  for (name, p) in top_entries(&backups) {
    if name.starts_with("linktest-") && name.ends_with(".db") {
      let _ = fs::remove_file(p);
    }
  }
  let real_gpg = command_in_path("gpg");
  let is_ci = env::var("CI").map(|s| !s.is_empty()).unwrap_or(false);
  if real_gpg.is_none() {
    if is_ci {
      println!("FAIL case 8: required precondition missing in CI (gpg not found via command -v)");
      ctx.failures += 1;
    } else {
      println!("SKIP case 8: gpg not found via command -v");
    }
  } else {
    let real_gpg = real_gpg.unwrap();
    let gnupg_home = work.join(format!(
      "gnupg.{:x}",
      SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0)
    ));
    fs::create_dir(&gnupg_home).map_err(|e| e.to_string())?;
    set_mode(&gnupg_home, 0o700);
    fs::write(gnupg_home.join("gpg.conf"), "trust-model always\nno-tty\n").map_err(|e| e.to_string())?;
    let key_params = work.join("case8-key.params");
    fs::write(
      &key_params,
      r#"%echo generating disposable backup-rotate test key
Key-Type: RSA
Key-Length: 2048
Key-Usage: sign
Subkey-Type: RSA
Subkey-Length: 2048
Subkey-Usage: encrypt
Name-Real: Backup Rotate Test
Name-Email: backup-rotate-test@example.invalid
Expire-Date: 0
%no-protection
%commit
%echo done
"#,
    )
    .map_err(|e| e.to_string())?;
    let keygen_ok = Command::new(&real_gpg)
      .args(["--batch", "--generate-key"])
      .arg(&key_params)
      .env("GNUPGHOME", &gnupg_home)
      .status()
      .map(|s| s.success())
      .unwrap_or(false);
    if !keygen_ok {
      if is_ci {
        println!("FAIL case 8: required precondition missing in CI (disposable GPG key generation failed)");
        ctx.failures += 1;
      } else {
        println!("SKIP case 8: disposable GPG key generation failed");
      }
    } else {
      let recipient = Command::new(&real_gpg)
        .args(["--batch", "--list-keys", "--with-colons", "backup-rotate-test@example.invalid"])
        .env("GNUPGHOME", &gnupg_home)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| {
          String::from_utf8_lossy(&o.stdout)
            .lines()
            .find(|l| l.starts_with("fpr:"))
            .and_then(|l| l.split(':').nth(9).map(|s| s.to_string()))
        })
        .unwrap_or_default();
      if recipient.is_empty() {
        if is_ci {
          println!("FAIL case 8: required precondition missing in CI (generated key fingerprint unavailable)");
          ctx.failures += 1;
        } else {
          println!("SKIP case 8: generated key fingerprint unavailable");
        }
      } else {
        let gpg_backup_dir = ctx.new_backup_dir("gpg-roundtrip-backups");
        ctx.ok(
          "case 8: real gpg encrypted backup",
          &[
            r(),
            bd(&gpg_backup_dir),
            set("GNUPGHOME", pstr(&gnupg_home)),
            set("GPG_BIN", pstr(&real_gpg)),
            set("BACKUP_GPG_RECIPIENT", recipient),
          ],
        );
        let ciphers = files_cipher(&gpg_backup_dir);
        if ciphers.len() != 1 {
          println!("FAIL case 8: expected exactly one published .db.gpg artifact");
          ctx.failures += 1;
        } else {
          let dec = Command::new(&real_gpg)
            .args(["--batch", "--decrypt"])
            .arg(&ciphers[0])
            .env("GNUPGHOME", &gnupg_home)
            .output();
          if let Ok(o) = dec {
            if o.status.success() {
              let expected_plain = work.join("case8-expected.bin");
              fs::write(&expected_plain, "dummy backup").map_err(|e| e.to_string())?;
              ctx.chk(
                "case 8: decrypt matches original plaintext byte-for-byte",
                fs::read(&expected_plain).unwrap_or_default() == o.stdout,
              );
            } else {
              println!("FAIL case 8: gpg --decrypt failed");
              ctx.failures += 1;
            }
          } else {
            println!("FAIL case 8: gpg --decrypt failed");
            ctx.failures += 1;
          }
          let sigs = files_matching(&gpg_backup_dir, |n| {
            n.starts_with("openillustration-") && n.ends_with(".db.gpg.asc")
          });
          if sigs.len() != 1 || pstr(&sigs[0]) != format!("{}.asc", pstr(&ciphers[0])) {
            println!("FAIL case 8: expected exactly one detached signature beside ciphertext");
            ctx.failures += 1;
          } else {
            let verify_ok = Command::new(&real_gpg)
              .args(["--batch", "--verify"])
              .arg(&sigs[0])
              .arg(&ciphers[0])
              .env("GNUPGHOME", &gnupg_home)
              .status()
              .map(|s| s.success())
              .unwrap_or(false);
            ctx.chk("case 8: detached signature verifies against ciphertext", verify_ok);
          }
        }
      }
    }
  }
  let window_unit = repo_root.join("deploy").join("openillustration-backup-window.service");
  if !window_unit.is_file() {
    println!("FAIL case 9: backup window unit missing");
    ctx.failures += 1;
  } else {
    let unit_text = fs::read_to_string(&window_unit).unwrap_or_default();
    let read_kv = |prefix: &str| -> String {
      unit_text
        .lines()
        .find(|l| l.starts_with(prefix))
        .map(|l| l[prefix.len()..].to_string())
        .unwrap_or_default()
    };
    let app_unit_value = read_kv("Environment=APP_UNIT=");
    let pre_cmd = read_kv("ExecStartPre=");
    let start_cmd = read_kv("ExecStart=");
    let post_cmd = read_kv("ExecStopPost=");
    if app_unit_value.is_empty() || pre_cmd.is_empty() || start_cmd.is_empty() || post_cmd.is_empty() {
      println!("FAIL case 9: APP_UNIT / Exec* not configured in window unit");
      ctx.failures += 1;
    } else {
      let stub_bin = work.join("case9-bin");
      fs::create_dir_all(&stub_bin).map_err(|e| e.to_string())?;
      let backup_abs = "/opt/openIllustration/target/release/backup-rotate";
      let standalone_unit = repo_root.join("deploy").join("openillustration-backup.service");
      let standalone_exec = fs::read_to_string(&standalone_unit)
        .unwrap_or_default()
        .lines()
        .find(|l| l.starts_with("ExecStart="))
        .map(|l| l["ExecStart=".len()..].to_string())
        .unwrap_or_default();
      if start_cmd != backup_abs {
        println!(
          "FAIL case 9: window unit ExecStart must be precompiled binary `{backup_abs}`, got `{start_cmd}`"
        );
        ctx.failures += 1;
      } else {
        println!("PASS case 9: window unit uses precompiled backup-rotate binary");
      }
      if standalone_exec != backup_abs {
        println!(
          "FAIL case 9: backup unit ExecStart must be precompiled binary `{backup_abs}`, got `{standalone_exec}`"
        );
        ctx.failures += 1;
      } else {
        println!("PASS case 9: backup unit uses precompiled backup-rotate binary");
      }
      let systemctl_log = work.join("case9-systemctl.log");
      let case9_backup_dir = ctx.new_backup_dir("case9-backups");
      write_exec(
        &stub_bin.join("systemctl"),
        "#!/bin/sh\nprintf '%s\\n' \"systemctl $*\" >> \"$SYSTEMCTL_LOG\"\n",
      )?;
      write_exec(
        &stub_bin.join("backup-step"),
        r#"#!/bin/sh
printf '%s\n' "backup" >> "$SYSTEMCTL_LOG"
if [ "${CASE9_FAIL_BACKUP:-0}" = "1" ]; then
 exec env -u BACKUP_GPG_RECIPIENT -u ALLOW_UNENCRYPTED_BACKUP "$BACKUP_SCRIPT" "$@"
fi
exec env BACKUP_GPG_RECIPIENT=test "$BACKUP_SCRIPT" "$@"
"#,
      )?;
      let sys_bin = stub_bin.join("systemctl");
      let step_bin = stub_bin.join("backup-step");
      let run_unit_cmd = |cmd: &str, fail_backup: bool| -> i32 {
        let mut c = cmd.replace("${APP_UNIT}", &app_unit_value);
        if let Some(s) = c.strip_prefix('+') {
          c = s.to_string();
        }
        if let Some(rest) = c.strip_prefix("/usr/bin/systemctl") {
          c = format!("{}{}", pstr(&sys_bin), rest);
        }
        if let Some(rest) = c.strip_prefix(backup_abs) {
          c = format!("{}{}", pstr(&step_bin), rest);
        }
        let mut argv = c.split_whitespace();
        let Some(prog) = argv.next() else { return 1; };
        let args: Vec<&str> = argv.collect();
        let mut command = Command::new(prog);
        command.args(&args);
        ctx.apply_ops(
          &mut command,
          &[
            bd(&case9_backup_dir),
            set("SYSTEMCTL_LOG", pstr(&systemctl_log)),
            set("BACKUP_SCRIPT", pstr(&script)),
            set("CASE9_FAIL_BACKUP", if fail_backup { "1" } else { "0" }),
          ],
        );
        command.output().ok().and_then(|o| o.status.code()).unwrap_or(1)
      };
      let replay = |label: &str, fail_backup: bool, failures: &mut i32| {
        let _ = fs::write(&systemctl_log, "");
        let pre_rc = run_unit_cmd(&pre_cmd, fail_backup);
        let mut start_rc = 0;
        if pre_rc == 0 {
          start_rc = run_unit_cmd(&start_cmd, fail_backup);
        }
        let post_rc = run_unit_cmd(&post_cmd, fail_backup);
        let expected = format!("systemctl stop {app_unit_value}\nbackup\nsystemctl start {app_unit_value}");
        let actual = read_trim(&systemctl_log);
        if actual == expected {
          println!("PASS case 9 ({label}): stop -> backup -> start order");
        } else {
          println!("FAIL case 9 ({label}): unexpected order");
          *failures += 1;
        }
        if post_rc != 0 {
          println!("FAIL case 9 ({label}): start command failed");
          *failures += 1;
        }
        if label == "backup failure" && start_rc == 0 {
          println!("FAIL case 9: backup failure injection did not fail");
          *failures += 1;
        }
      };
      let mut case9_failures = 0;
      replay("backup success", false, &mut case9_failures);
      sleep1();
      replay("backup failure", true, &mut case9_failures);
      ctx.failures += case9_failures;
    }
  }
  Ok(ctx.failures)
}
