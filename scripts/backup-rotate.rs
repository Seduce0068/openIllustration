#!/usr/bin/env rust-script
#![forbid(unsafe_code)]
// trap "exit 130" INT
// trap "exit 143" TERM

use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

static STAGE: Mutex<String> = Mutex::new(String::new());
static TMP_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);
static ROTATION_LIST: Mutex<Option<PathBuf>> = Mutex::new(None);
static HEARTBEAT_TMP: Mutex<Option<PathBuf>> = Mutex::new(None);
static ALERT_CMD: Mutex<Option<String>> = Mutex::new(None);

fn set_stage(s: &str) {
    *STAGE.lock().unwrap_or_else(|e| e.into_inner()) = s.to_string();
}

fn is_executable(path: &Path) -> bool {
    if let Ok(meta) = fs::metadata(path) {
        meta.is_file() && (meta.permissions().mode() & 0o111) != 0
    } else {
        false
    }
}

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

fn command_available(bin: &str) -> bool {
    let p = Path::new(bin);
    if bin.contains('/') {
        return is_executable(p);
    }
    match env::var("PATH") {
        Ok(path) => {
            for dir in path.split(':') {
                if is_executable(&Path::new(dir).join(bin)) {
                    return true;
                }
            }
            false
        }
        Err(_) => false,
    }
}

fn spawn_error_code(program: &str, err: &std::io::Error) -> i32 {
    eprintln!("error: failed to execute `{}`: {}", program, err);
    match err.kind() {
        std::io::ErrorKind::NotFound => 127,
        std::io::ErrorKind::PermissionDenied => 126,
        _ => 126,
    }
}

fn run_cmd_status(program: &str, args: &[&str]) -> i32 {
    match Command::new(program).args(args).status() {
        Ok(s) => s.code().unwrap_or(1),
        Err(e) => spawn_error_code(program, &e),
    }
}

fn run_cmd_output(program: &str, args: &[&str]) -> Result<(i32, String), i32> {
    match Command::new(program).args(args).output() {
        Ok(o) => {
            let code = o.status.code().unwrap_or(1);
            let stdout = String::from_utf8_lossy(&o.stdout).to_string();
            Ok((code, stdout))
        }
        Err(e) => Err(spawn_error_code(program, &e)),
    }
}

fn mktemp_dir(template: &str) -> Result<PathBuf, i32> {
    let (code, out) = run_cmd_output("mktemp", &["-d", template])?;
    if code != 0 {
        return Err(code);
    }
    Ok(PathBuf::from(out.trim()))
}

fn mktemp_file(template: &str) -> Result<PathBuf, i32> {
    let (code, out) = run_cmd_output("mktemp", &[template])?;
    if code != 0 {
        return Err(code);
    }
    Ok(PathBuf::from(out.trim()))
}

fn stat_mode(path: &Path) -> Result<String, i32> {
    let (code, out) = run_cmd_output("stat", &["-c", "%a", "--", path.to_str().unwrap_or("")])?;
    if code != 0 {
        return Err(code);
    }
    Ok(out.trim().to_string())
}

fn stat_mtime(path: &Path) -> Result<i64, i32> {
    let (code, out) = run_cmd_output("stat", &["-c", "%Y", "--", path.to_str().unwrap_or("")])?;
    if code != 0 {
        return Err(code);
    }
    out.trim().parse::<i64>().map_err(|_| 1)
}

fn date_now_epoch() -> Result<i64, i32> {
    let (code, out) = run_cmd_output("date", &["-u", "+%s"])?;
    if code != 0 {
        return Err(code);
    }
    out.trim().parse::<i64>().map_err(|_| 1)
}

fn date_stamp() -> Result<String, i32> {
    let (code, out) = run_cmd_output("date", &["-u", "+%Y%m%dT%H%M%SZ"])?;
    if code != 0 {
        return Err(code);
    }
    Ok(out.trim().to_string())
}

fn hostname() -> String {
    if let Ok((code, out)) = run_cmd_output("hostname", &[]) {
        if code == 0 {
            return out.trim().to_string();
        }
    }
    String::new()
}

fn assert_publishable(target: &Path) -> Result<(), i32> {
    let symlink = fs::symlink_metadata(target)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false);
    if symlink {
        eprintln!("Refusing to write through a symlink: {}", target.display());
        return Err(1);
    }
    if target.exists() {
        eprintln!("backup already exists: {}", target.display());
        return Err(1);
    }
    Ok(())
}

fn run_bin(bin_dir: &Path, name: &str, args: &[String]) -> i32 {
    let path = bin_dir.join(name);
    let (program_label, mut cmd) = if is_executable(&path) {
        let mut c = Command::new(&path);
        c.args(args);
        (path.display().to_string(), c)
    } else {
        let mut c = Command::new("cargo");
        c.args(["run", "--quiet", "-p", "server", "--bin", name, "--"]);
        c.args(args);
        ("cargo".to_string(), c)
    };
    match cmd.status() {
        Ok(s) => s.code().unwrap_or(1),
        Err(e) => spawn_error_code(&program_label, &e),
    }
}

fn run_bin_output(bin_dir: &Path, name: &str, args: &[String]) -> Result<(i32, String), i32> {
    let path = bin_dir.join(name);
    let (program_label, mut cmd) = if is_executable(&path) {
        let mut c = Command::new(&path);
        c.args(args);
        (path.display().to_string(), c)
    } else {
        let mut c = Command::new("cargo");
        c.args(["run", "--quiet", "-p", "server", "--bin", name, "--"]);
        c.args(args);
        ("cargo".to_string(), c)
    };
    match cmd.output() {
        Ok(o) => {
            let code = o.status.code().unwrap_or(1);
            let stdout = String::from_utf8_lossy(&o.stdout).to_string();
            Ok((code, stdout))
        }
        Err(e) => Err(spawn_error_code(&program_label, &e)),
    }
}

fn valid_prefix(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    let chars: Vec<char> = s.chars().collect();
    let first = chars[0];
    if !(first.is_ascii_alphanumeric()) {
        return false;
    }
    for c in &chars[1..] {
        if !(c.is_ascii_alphanumeric() || *c == '.' || *c == '_' || *c == '-') {
            return false;
        }
    }
    if s.contains("..") {
        return false;
    }
    true
}

fn valid_nonneg_int(s: &str) -> bool {
    if s == "0" {
        return true;
    }
    let chars: Vec<char> = s.chars().collect();
    if chars.is_empty() {
        return false;
    }
    if !chars[0].is_ascii_digit() || chars[0] == '0' {
        return false;
    }
    for c in &chars {
        if !c.is_ascii_digit() {
            return false;
        }
    }
    true
}

fn le_gt_max(value: &str, max: &str) -> bool {
    // returns true if value > max (for equal length) using lexical compare
    if value.len() > max.len() {
        return true;
    }
    if value.len() < max.len() {
        return false;
    }
    value > max
}

fn hex_digit(c: char) -> bool {
    c.is_ascii_hexdigit()
}

fn cleanup_failure() {
    if let Some(p) = TMP_DIR.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = Command::new("rm").args(["-rf", "--", p.to_str().unwrap_or("")]).status();
    }
    if let Some(p) = ROTATION_LIST.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = Command::new("rm").args(["-f", "--", p.to_str().unwrap_or("")]).status();
    }
    if let Some(p) = HEARTBEAT_TMP.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = Command::new("rm").args(["-f", "--", p.to_str().unwrap_or("")]).status();
    }
}

fn main() {
    let code = match run() {
        Ok(()) => 0,
        Err(c) => c,
    };
    if code != 0 {
        cleanup_failure();
        let stage = STAGE.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(cmd) = ALERT_CMD.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            let msg = format!(
                "openIllustration backup failed at {} (exit {}) on {}",
                stage,
                code,
                hostname()
            );
            let _ = Command::new(cmd).arg(msg).output();
        }
    }
    std::process::exit(code);
}

fn run() -> Result<(), i32> {
    // repo root from source location
    let source_path = PathBuf::from(file!());
    let repo_root = source_path
        .parent()
        .and_then(|p| p.parent())
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    let _ = env::set_current_dir(&repo_root);
    let repo_root = env::current_dir().unwrap_or(repo_root);

    set_stage("setup");

    let backup_dir = PathBuf::from(
        env::var("BACKUP_DIR").unwrap_or_else(|_| format!("{}/backups", repo_root.display())),
    );
    // prefix: unset only default
    let prefix = env::var("BACKUP_PREFIX").unwrap_or_else(|_| "openillustration".to_string());
    let retention_days_str = env::var("RETENTION_DAYS").unwrap_or_else(|_| "30".to_string());
    let min_keep_str = env::var("MIN_KEEP").unwrap_or_else(|_| "3".to_string());
    let bin_dir = PathBuf::from(
        env::var("BIN_DIR").unwrap_or_else(|_| format!("{}/target/debug", repo_root.display())),
    );
    let gpg_recipient = env::var("BACKUP_GPG_RECIPIENT").unwrap_or_default();
    let gpg_bin = env::var("GPG_BIN").unwrap_or_else(|_| "gpg".to_string());
    let find_bin = env::var("FIND_BIN").unwrap_or_else(|_| "find".to_string());
    let allow_plaintext = env::var("ALLOW_UNENCRYPTED_BACKUP").unwrap_or_else(|_| "0".to_string());
    let offsitecopy = env::var("OFFSITE_COPY_CMD").unwrap_or_default();
    let offsitedest = env::var("OFFSITE_DEST").unwrap_or_default();
    let alert_cmd = env::var("ALERT_CMD").unwrap_or_default();

    let audit_expect_root = env::var("AUDIT_EXPECT_ROOT").unwrap_or_default();

    if !alert_cmd.is_empty() {
        if !is_executable(Path::new(&alert_cmd)) {
            eprintln!("ALERT_CMD is not executable: {}", alert_cmd);
            return Err(1);
        }
        *ALERT_CMD.lock().unwrap_or_else(|e| e.into_inner()) = Some(alert_cmd.clone());
    }

    // prefix validation
    if !valid_prefix(&prefix) {
        eprintln!("invalid BACKUP_PREFIX: use letters, digits, '.', '_' or '-' (no '..')");
        return Err(1);
    }

    // audit expect root
    if !audit_expect_root.is_empty() {
        if audit_expect_root.len() != 64 || !audit_expect_root.chars().all(hex_digit) {
            eprintln!("AUDIT_EXPECT_ROOT must be a 64-character hexadecimal Merkle root");
            return Err(1);
        }
    }

    // retention/min_keep validation
    if !valid_nonneg_int(&retention_days_str) || !valid_nonneg_int(&min_keep_str) {
        eprintln!("RETENTION_DAYS and MIN_KEEP must be non-negative integers without leading zeros");
        return Err(1);
    }
    let max_retention_days = "20000";
    if le_gt_max(&retention_days_str, max_retention_days) {
        eprintln!("RETENTION_DAYS must not exceed {}", max_retention_days);
        return Err(1);
    }
    let max_min_keep = "1000";
    if le_gt_max(&min_keep_str, max_min_keep) {
        eprintln!("MIN_KEEP must not exceed {}", max_min_keep);
        return Err(1);
    }
    let retention_days: i64 = retention_days_str.parse().unwrap_or(0);
    let min_keep: i64 = min_keep_str.parse().unwrap_or(0);
    if min_keep < 1 {
        eprintln!("MIN_KEEP must be at least 1");
        return Err(1);
    }

    let now_epoch = date_now_epoch()?;
    if now_epoch - retention_days * 86400 <= 0 {
        eprintln!("RETENTION_DAYS is too large for the current clock: cutoff would be non-positive");
        return Err(1);
    }

    if !gpg_recipient.is_empty() && !command_available(&gpg_bin) {
        eprintln!("BACKUP_GPG_RECIPIENT is set but {} is not available", gpg_bin);
        return Err(1);
    }
    if gpg_recipient.is_empty() {
        if !offsitecopy.is_empty() || !offsitedest.is_empty() {
            eprintln!("Refusing to copy an unencrypted backup offsite; set BACKUP_GPG_RECIPIENT");
            return Err(1);
        }
        if allow_plaintext != "1" {
            eprintln!("BACKUP_GPG_RECIPIENT is not set; set ALLOW_UNENCRYPTED_BACKUP=1 for local development only");
            return Err(1);
        }
        eprintln!("WARNING: producing an unencrypted backup (ALLOW_UNENCRYPTED_BACKUP=1)");
    }
    if (offsitecopy.is_empty()) != (offsitedest.is_empty()) {
        eprintln!("OFFSITE_COPY_CMD and OFFSITE_DEST must be set together");
        return Err(1);
    }
    if !offsitecopy.is_empty() && !is_executable(Path::new(&offsitecopy)) {
        eprintln!("OFFSITE_COPY_CMD is not executable: {}", offsitecopy);
        return Err(1);
    }

    // backup_dir checks
    let sym_meta = fs::symlink_metadata(&backup_dir);
    if let Ok(m) = &sym_meta {
        if m.file_type().is_symlink() {
            eprintln!("error: backup directory {} must not be a symbolic link", backup_dir.display());
            return Err(1);
        }
    }
    if backup_dir.exists() {
        let mode = stat_mode(&backup_dir)?;
        if mode != "700" {
            eprintln!("error: backup directory {} has mode {}; expected 700", backup_dir.display(), mode);
            return Err(1);
        }
        if !backup_dir.is_dir() {
            eprintln!("error: backup directory {} is not a directory", backup_dir.display());
            return Err(1);
        }
    }
    fs::create_dir_all(&backup_dir).map_err(|_| 1)?;
    if run_cmd_status("chmod", &["700", "--", backup_dir.to_str().unwrap_or("")]) != 0 {
        eprintln!("error: failed to restrict permissions on {}", backup_dir.display());
        return Err(1);
    }
    let actual_mode = stat_mode(&backup_dir)?;
    if actual_mode != "700" {
        eprintln!("error: backup directory {} has mode {}; expected 700", backup_dir.display(), actual_mode);
        return Err(1);
    }

    let stamp = date_stamp()?;
    let output = backup_dir.join(format!("{}-{}.db", prefix, stamp));
    let encrypted = backup_dir.join(format!("{}-{}.db.gpg", prefix, stamp));
    assert_publishable(&output)?;
    if !gpg_recipient.is_empty() {
        assert_publishable(&encrypted)?;
    }
    let audit_root_output = backup_dir.join(format!("{}-{}.audit-root", prefix, stamp));
    assert_publishable(&audit_root_output)?;
    let heartbeat_file = backup_dir.join(".last-success");

    let tmp_dir = mktemp_dir(&format!("{}/.{}-{}.XXXXXX", backup_dir.display(), prefix, stamp))?;
    let _ = run_cmd_status("chmod", &["700", "--", tmp_dir.to_str().unwrap_or("")]);
    *TMP_DIR.lock().unwrap_or_else(|e| e.into_inner()) = Some(tmp_dir.clone());
    let tmp_db = tmp_dir.join(format!("{}.db", prefix));
    let tmp_encrypted = tmp_dir.join(format!("{}.db.gpg", prefix));

    eprintln!("==> backup: {}", output.display());

    // backup_db
    set_stage("backup_db");
    let args = vec!["--output".to_string(), tmp_db.to_str().unwrap().to_string()];
    let rc = run_bin(&bin_dir, "backup_db", &args);
    if rc != 0 {
        return Err(rc);
    }
    let _ = run_cmd_status("chmod", &["600", "--", tmp_db.to_str().unwrap_or("")]);

    // verify_backup
    set_stage("verify_backup");
    let args = vec!["--input".to_string(), tmp_db.to_str().unwrap().to_string()];
    let rc = run_bin(&bin_dir, "verify_backup", &args);
    if rc != 0 {
        return Err(rc);
    }

    // verify_audit_log
    set_stage("verify_audit_log");
    let mut audit_verify_args: Vec<String> = vec![
        "--database-url".to_string(),
        format!("file:{}", tmp_db.display()),
    ];
    if !audit_expect_root.is_empty() {
        audit_verify_args.push("--expect-root".to_string());
        audit_verify_args.push(audit_expect_root.clone());
    }
    let (rc, audit_verify_output) = run_bin_output(&bin_dir, "verify_audit_log", &audit_verify_args)?;
    if rc != 0 {
        return Err(rc);
    }
    // parse root
    let mut audit_root_line: Option<String> = None;
    for line in audit_verify_output.lines() {
        if line.starts_with("audit_chain_digest: ") {
            if let Some(pos) = line.rfind(" root=") {
                let hex = &line[pos + 6..];
                if hex.len() == 64 && hex.chars().all(hex_digit) {
                    audit_root_line = Some(line.to_string());
                }
            }
        }
    }
    let audit_root_line = audit_root_line.unwrap_or_default();
    let audit_root = if let Some(pos) = audit_root_line.rfind(" root=") {
        audit_root_line[pos + 6..].to_string()
    } else {
        String::new()
    };
    if audit_root.len() != 64 || !audit_root.chars().all(hex_digit) {
        eprintln!("verify_audit_log did not report a valid Merkle root");
        return Err(1);
    }
    let tmp_audit_root = tmp_dir.join(format!("{}.audit-root", prefix));
    fs::write(&tmp_audit_root, format!("{}\n", audit_root)).map_err(|_| 1)?;
    run_cmd_status("chmod", &["600", tmp_audit_root.to_str().unwrap_or("")]);

    // publish
    set_stage("publish");
    assert_publishable(&output)?;
    // mv -T tmp_db output
    let rc = run_cmd_status("mv", &["-T", "--", tmp_db.to_str().unwrap_or(""), output.to_str().unwrap_or("")]);
    if rc != 0 {
        return Err(rc);
    }
    assert_publishable(&audit_root_output)?;
    let rc = run_cmd_status("mv", &["-T", "--", tmp_audit_root.to_str().unwrap_or(""), audit_root_output.to_str().unwrap_or("")]);
    if rc != 0 {
        return Err(rc);
    }

    if !gpg_recipient.is_empty() {
        set_stage("encrypt");
        eprintln!("==> encrypting backup for {}", gpg_recipient);
        let rc = run_cmd_status(
            &gpg_bin,
            &[
                "--batch",
                "--yes",
                "--encrypt",
                "--recipient",
                &gpg_recipient,
                "--output",
                tmp_encrypted.to_str().unwrap_or(""),
                output.to_str().unwrap_or(""),
            ],
        );
        if rc != 0 {
            let _ = Command::new("rm").args(["-f", "--", tmp_encrypted.to_str().unwrap_or("")]).status();
            return Err(1);
        }
        let _ = run_cmd_status("chmod", &["600", tmp_encrypted.to_str().unwrap_or("")]);
        set_stage("sign");
        let tmp_signature = PathBuf::from(format!("{}.asc", tmp_encrypted.display()));
        let rc = run_cmd_status(
            &gpg_bin,
            &[
                "--batch",
                "--yes",
                "--detach-sign",
                "--armor",
                "--output",
                tmp_signature.to_str().unwrap_or(""),
                tmp_encrypted.to_str().unwrap_or(""),
            ],
        );
        if rc != 0 {
            let _ = Command::new("rm").args(["-f", "--", tmp_signature.to_str().unwrap_or(""), tmp_encrypted.to_str().unwrap_or("")]).status();
            return Err(1);
        }
        let _ = run_cmd_status("chmod", &["600", tmp_signature.to_str().unwrap_or("")]);
        set_stage("publish");
        assert_publishable(&encrypted)?;
        let rc = run_cmd_status("mv", &["-T", "--", tmp_encrypted.to_str().unwrap_or(""), encrypted.to_str().unwrap_or("")]);
        if rc != 0 {
            return Err(rc);
        }
        assert_publishable(&PathBuf::from(format!("{}.asc", encrypted.display())))?;
        let rc = run_cmd_status("mv", &["-T", "--", tmp_signature.to_str().unwrap_or(""), format!("{}.asc", encrypted.display()).as_str()]);
        if rc != 0 {
            return Err(rc);
        }
        // rm -f output
        let rc = run_cmd_status("rm", &["-f", "--", output.to_str().unwrap_or("")]);
        if rc != 0 {
            return Err(rc);
        }
        eprintln!("==> plaintext removed: {}", output.display());
        eprintln!("==> detached signature: {}.asc", encrypted.file_name().unwrap_or_default().to_string_lossy());
    }

    set_stage("finalize");
    let rc = run_cmd_status("rmdir", &[tmp_dir.to_str().unwrap_or("")]);
    if rc != 0 {
        return Err(rc);
    }
    *TMP_DIR.lock().unwrap_or_else(|e| e.into_inner()) = None;

    // offsite
    if !offsitecopy.is_empty() {
        set_stage("offsite");
        let mut artifact = output.clone();
        if !gpg_recipient.is_empty() {
            artifact = encrypted.clone();
        }
        if !audit_root_output.exists() || !audit_root_output.is_file() {
            eprintln!("error: audit root is missing for offsite copy");
            return Err(1);
        }
        let mut copies: Vec<PathBuf> = vec![audit_root_output.clone(), artifact.clone()];
        if !gpg_recipient.is_empty() {
            let sig = PathBuf::from(format!("{}.asc", encrypted.display()));
            if !sig.exists() || !sig.is_file() {
                eprintln!("error: detached signature is missing for offsite copy");
                return Err(1);
            }
            copies.push(sig);
        }
        eprintln!("==> offsite copy: audit root, artifact, then detached signature");
        for copy_path in &copies {
            let rc = run_cmd_status(&offsitecopy, &[copy_path.to_str().unwrap_or(""), &offsitedest]);
            if rc != 0 {
                eprintln!("WARNING: offsite copy partially completed: only some generation artifacts were sent; manual cleanup at the offsite destination is required (see Runbook)");
                return Err(1); // bash exits 1? Actually offsitecopy failure returns its code? Bash `if ! offsitecopy; then echo; exit 1; fi` -> exit 1
            }
        }
    }

    // rotation
    set_stage("rotate");
    let cutoff = now_epoch - retention_days * 86400;
    let rotation_list_path = mktemp_file(&format!("{}/.{}-rotate.XXXXXX", backup_dir.display(), prefix))?;
    *ROTATION_LIST.lock().unwrap_or_else(|e| e.into_inner()) = Some(rotation_list_path.clone());

    // find | sort
    let find_child = Command::new(&find_bin)
        .args([
            backup_dir.to_str().unwrap_or(""),
            "-maxdepth",
            "1",
            "-type",
            "f",
            "(",
            "-name",
            &format!("{}-*.db", prefix),
            "-o",
            "-name",
            &format!("{}-*.db.gpg", prefix),
            ")",
            "-print0",
        ])
        .stdout(Stdio::piped())
        .spawn();
    let mut find_child = match find_child {
        Ok(c) => c,
        Err(_) => return Err(1),
    };
    let mut find_stdout = find_child.stdout.take().unwrap();
    let sort_out_file = fs::File::create(&rotation_list_path).map_err(|_| 1)?;
    let mut sort_child = Command::new("sort")
        .arg("-zr")
        .stdin(Stdio::piped())
        .stdout(sort_out_file)
        .spawn()
        .map_err(|_| 1)?;
    // pipe find stdout to sort stdin
    {
        let mut sort_stdin = sort_child.stdin.take().unwrap();
        let mut buf = Vec::new();
        use std::io::Read;
        find_stdout.read_to_end(&mut buf).ok();
        sort_stdin.write_all(&buf).ok();
    }
    let find_status = find_child.wait().map_err(|_| 1)?;
    let sort_status = sort_child.wait().map_err(|_| 1)?;
    if !find_status.success() || !sort_status.success() {
        eprintln!("error: failed to enumerate backups in {}", backup_dir.display());
        return Err(1);
    }

    // read rotation list
    let data = fs::read(&rotation_list_path).map_err(|_| 1)?;
    let _ = fs::remove_file(&rotation_list_path);
    *ROTATION_LIST.lock().unwrap_or_else(|e| e.into_inner()) = None;
    let mut files: Vec<PathBuf> = Vec::new();
    for chunk in data.split(|&b| b == 0) {
        if !chunk.is_empty() {
            files.push(PathBuf::from(String::from_utf8_lossy(chunk).to_string()));
        }
    }
    let mut scanned = 0i64;
    let mut pruned = 0i64;
    for file in &files {
        scanned += 1;
        if scanned <= min_keep {
            continue;
        }
        let mtime = stat_mtime(file)?;
        if mtime < cutoff {
            let _ = Command::new("rm").args(["-f", "--", file.to_str().unwrap_or("")]).status();
            // audit root removal
            let base = if file.to_str().unwrap_or("").ends_with(".db.gpg") {
                file.to_str().unwrap_or("").trim_end_matches(".db.gpg")
            } else {
                file.to_str().unwrap_or("").trim_end_matches(".db")
            };
            let audit_root_path = format!("{}.audit-root", base);
            let _ = Command::new("rm").args(["-f", "--", &audit_root_path]).status();
            let asc_path = format!("{}.asc", file.display());
            let _ = Command::new("rm").args(["-f", "--", &asc_path]).status();
            pruned += 1;
            eprintln!("pruned: {}", file.display());
        }
    }

    // heartbeat
    set_stage("heartbeat");
    let heartbeat_tmp_path = mktemp_file(&format!("{}/.{}-heartbeat.XXXXXX", backup_dir.display(), prefix))?;
    *HEARTBEAT_TMP.lock().unwrap_or_else(|e| e.into_inner()) = Some(heartbeat_tmp_path.clone());
    let symlink = fs::symlink_metadata(&heartbeat_file)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false);
    if symlink || (heartbeat_file.exists() && !heartbeat_file.is_file()) {
        eprintln!("Refusing to write heartbeat through a non-regular target");
        return Err(1);
    }
    let heartbeat_ts = format!(
        "{}-{}-{}T{}:{}:{}Z",
        &stamp[0..4],
        &stamp[4..6],
        &stamp[6..8],
        &stamp[9..11],
        &stamp[11..13],
        &stamp[13..15]
    );
    fs::write(&heartbeat_tmp_path, format!("{}\n", heartbeat_ts)).map_err(|_| 1)?;
    run_cmd_status("chmod", &["600", heartbeat_tmp_path.to_str().unwrap_or("")]);
    let rc = run_cmd_status("mv", &["-T", "--", heartbeat_tmp_path.to_str().unwrap_or(""), heartbeat_file.to_str().unwrap_or("")]);
    if rc != 0 {
        return Err(rc);
    }
    *HEARTBEAT_TMP.lock().unwrap_or_else(|e| e.into_inner()) = None;
    eprintln!("==> heartbeat: {}", heartbeat_file.display());

    eprintln!("==> complete: kept={} pruned={} retention_days={}", scanned - pruned, pruned, retention_days);

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutex_recovers_from_poison() {
        let _ = std::panic::catch_unwind(|| {
            let _guard = STAGE.lock().unwrap_or_else(|e| e.into_inner());
            panic!("poison STAGE");
        });
        assert!(STAGE.is_poisoned());
        set_stage("recovered");
        assert_eq!(*STAGE.lock().unwrap_or_else(|e| e.into_inner()), "recovered");

        let _ = std::panic::catch_unwind(|| {
            let _guard = ALERT_CMD.lock().unwrap_or_else(|e| e.into_inner());
            panic!("poison ALERT_CMD");
        });
        assert!(ALERT_CMD.is_poisoned());
        *ALERT_CMD.lock().unwrap_or_else(|e| e.into_inner()) = Some("/bin/true".to_string());
        assert_eq!(
            *ALERT_CMD.lock().unwrap_or_else(|e| e.into_inner()),
            Some("/bin/true".to_string())
        );
    }

    #[test]
    fn run_cmd_distinguishes_not_found_from_exit_one() {
        let missing = "/nonexistent-openillustration-test-command-9f8e7d";
        assert_eq!(run_cmd_status(missing, &[]), 127);
        assert_eq!(run_cmd_output(missing, &[]), Err(127));
        assert_eq!(run_cmd_status("false", &[]), 1);
        assert_eq!(run_cmd_output("false", &[]), Ok((1, String::new())));
    }

    #[cfg(unix)]
    #[test]
    fn run_cmd_returns_126_on_permission_denied() {
        let path = env::temp_dir().join(format!(
            "oi-backup-rotate-noexec-{}.sh",
            std::process::id()
        ));
        fs::write(&path, "#!/bin/sh\nexit 0\n").unwrap();
        let mut perms = fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o600);
        fs::set_permissions(&path, perms).unwrap();

        let path_str = path.to_str().unwrap();
        let status_rc = run_cmd_status(path_str, &[]);
        let output_res = run_cmd_output(path_str, &[]);
        let _ = fs::remove_file(&path);

        assert_eq!(status_rc, 126);
        assert_eq!(output_res, Err(126));
    }
}
