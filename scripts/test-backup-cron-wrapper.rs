#!/usr/bin/env rust-script
#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

struct Cleanup(PathBuf);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn find_repo_root() -> Result<PathBuf, String> {
    if let Ok(v) = env::var("REPO_ROOT") {
        let p = PathBuf::from(v);
        if p.join("scripts").join("backup-cron-wrapper.rs").is_file() {
            return Ok(p);
        }
    }
    if let Ok(mut cur) = env::current_dir() {
        loop {
            if cur.join("scripts").join("backup-cron-wrapper.rs").is_file() {
                return Ok(cur);
            }
            if !cur.pop() {
                break;
            }
        }
    }
    Err("could not locate repository root containing scripts/backup-cron-wrapper.rs".to_string())
}

fn make_work_dir() -> Result<PathBuf, String> {
    let base = env::temp_dir();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    for i in 0..1000u64 {
        let p = base.join(format!(
            "oi-cron-wrapper-{}-{}-{}",
            std::process::id(),
            nanos,
            i
        ));
        match fs::create_dir(&p) {
            Ok(()) => {
                fs::create_dir_all(p.join("bin")).map_err(|e| e.to_string())?;
                return Ok(p);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("failed to create temporary work directory".to_string())
}

fn current_euid() -> u32 {
    Command::new("id")
        .arg("-u")
        .output()
        .ok()
        .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok())
        .unwrap_or(0)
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

struct Harness {
    work: PathBuf,
    capture: PathBuf,
    wrapper: PathBuf,
    failures: i32,
}

impl Harness {
    fn out_log(&self) -> PathBuf {
        self.work.join("out.log")
    }

    fn run_combined(&self, env_file_override: Option<&Path>) -> (bool, String) {
        let mut cmd = Command::new(&self.wrapper);
        cmd.env("WRAPPER_CAPTURE", &self.capture);
        cmd.env_remove("BACKUP_ENV_FILE");
        if let Some(p) = env_file_override {
            cmd.env("BACKUP_ENV_FILE", p);
        }
        match cmd.output() {
            Ok(o) => {
                let mut combined = String::from_utf8_lossy(&o.stdout).to_string();
                combined.push_str(&String::from_utf8_lossy(&o.stderr));
                let _ = fs::write(self.out_log(), &combined);
                (o.status.success(), combined)
            }
            Err(e) => {
                let msg = format!("spawn error: {e}\n");
                let _ = fs::write(self.out_log(), &msg);
                (false, msg)
            }
        }
    }

    fn run_separate(
        &self,
        env_file_override: Option<&Path>,
        stdout_path: Option<&Path>,
        stderr_path: Option<&Path>,
    ) -> (bool, String, String) {
        let mut cmd = Command::new(&self.wrapper);
        cmd.env("WRAPPER_CAPTURE", &self.capture);
        cmd.env_remove("BACKUP_ENV_FILE");
        if let Some(p) = env_file_override {
            cmd.env("BACKUP_ENV_FILE", p);
        }
        match cmd.output() {
            Ok(o) => {
                let stdout = String::from_utf8_lossy(&o.stdout).to_string();
                let stderr = String::from_utf8_lossy(&o.stderr).to_string();
                if let Some(p) = stdout_path {
                    let _ = fs::write(p, &stdout);
                }
                if let Some(p) = stderr_path {
                    let _ = fs::write(p, &stderr);
                }
                (o.status.success(), stdout, stderr)
            }
            Err(e) => (false, String::new(), format!("spawn error: {e}")),
        }
    }

    fn expect(&mut self, name: &str, expect_success: bool, env_file_override: Option<&Path>) {
        let (ok, combined) = self.run_combined(env_file_override);
        if expect_success {
            if ok {
                println!("PASS {name}");
            } else {
                println!("FAIL {name}: expected success but failed");
                eprintln!("{combined}");
                self.failures += 1;
            }
        } else if ok {
            println!("FAIL {name}: expected failure but succeeded");
            self.failures += 1;
        } else {
            println!("PASS {name}");
        }
    }

    fn assert_capture_absent(&mut self, name: &str) {
        if self.capture.exists() {
            println!("FAIL {name}: exec was called");
            self.failures += 1;
        } else {
            println!("PASS {name}: exec not called");
        }
    }

    fn assert_capture_line(&mut self, name: &str, expected: &str) {
        let content = fs::read_to_string(&self.capture).unwrap_or_default();
        if content.lines().any(|l| l == expected) {
            println!("PASS {name}: {expected}");
        } else {
            println!("FAIL {name}: missing '{expected}'");
            self.failures += 1;
        }
    }

    fn assert_file_absent(&mut self, name: &str, path: &Path) {
        if path.exists() {
            println!("FAIL {name}: unexpected side effect at {}", path.display());
            self.failures += 1;
        } else {
            println!("PASS {name}: no side effect");
        }
    }

    fn assert_log_contains(&mut self, name: &str, expected: &str, log: &Path) {
        let content = fs::read_to_string(log).unwrap_or_default();
        if content.contains(expected) {
            println!("PASS {name}: found '{expected}'");
        } else {
            println!("FAIL {name}: missing '{expected}'");
            self.failures += 1;
        }
    }

    fn assert_log_absent(&mut self, name: &str, unexpected: &str, log: &Path) {
        let content = fs::read_to_string(log).unwrap_or_default();
        if content.contains(unexpected) {
            println!("FAIL {name}: unexpected '{unexpected}' leaked to log");
            self.failures += 1;
        } else {
            println!("PASS {name}: '{unexpected}' absent");
        }
    }
}

fn run() -> Result<i32, String> {
    let repo_root = find_repo_root()?;
    let work = make_work_dir()?;
    let _cleanup = Cleanup(work.clone());

    let source = fs::read_to_string(
        repo_root.join("scripts").join("backup-cron-wrapper.rs"),
    )
    .map_err(|e| format!("failed to read wrapper source: {e}"))?;
    let env_file = work.join("backup.env");
    let dummy_rotate = work.join("bin").join("backup-rotate");
    let expected_exec = "/opt/openIllustration/target/release/backup-rotate";
    if !source.contains(expected_exec) {
        return Err(format!(
            "backup-cron-wrapper.rs must exec precompiled binary `{expected_exec}`"
        ));
    }
    let wrapper_src_text = source
        .replace(
            "/etc/openillustration/backup.env",
            &env_file.to_string_lossy(),
        )
        .replace(expected_exec, &dummy_rotate.to_string_lossy());
    let wrapper_src = work.join("wrapper.rs");
    fs::write(&wrapper_src, wrapper_src_text).map_err(|e| e.to_string())?;
    let wrapper = work.join("wrapper");
    let compile = Command::new("rustc")
        .args(["--edition", "2021", "-O"])
        .arg(&wrapper_src)
        .arg("-o")
        .arg(&wrapper)
        .output()
        .map_err(|e| format!("failed to run rustc: {e}"))?;
    if !compile.status.success() {
        return Err(format!(
            "rustc failed to compile isolated wrapper: {}",
            String::from_utf8_lossy(&compile.stderr)
        ));
    }

    let dummy = r#"#!/usr/bin/env bash
set -euo pipefail
{
	printf 'INVOKED=1\n'
	printf 'RECIPIENT=%s\n' "${BACKUP_GPG_RECIPIENT:-<unset>}"
	printf 'MARKER=%s\n' "${BACKUP_PREFIX:-<unset>}"
	printf 'ARGC=%s\n' "$#"
	printf 'ARGS=%s\n' "$*"
} >>"${WRAPPER_CAPTURE}"
"#;
    write_exec(&dummy_rotate, dummy)?;

    let capture = work.join("capture.log");
    let mut h = Harness {
        work: work.clone(),
        capture: capture.clone(),
        wrapper: wrapper.clone(),
        failures: 0,
    };
    let euid = current_euid();

    println!("=== ケース1: 環境ファイルが存在しない/読めない場合は fail-closed ===");
    let _ = fs::remove_file(&env_file);
    let _ = fs::remove_file(&capture);
    h.expect("case1 missing env file", false, None);
    h.assert_capture_absent("case1 missing env file");
    if euid == 0 {
        println!("SKIP case1 unreadable env file (root ignores mode 000)");
    } else {
        fs::write(&env_file, "BACKUP_GPG_RECIPIENT=should-not-propagate\n")
            .map_err(|e| e.to_string())?;
        set_mode(&env_file, 0);
        h.expect("case1 unreadable env file", false, None);
        h.assert_capture_absent("case1 unreadable env file");
    }

    println!("=== ケース2: パースした値が exec 先へ伝播する ===");
    let _ = fs::remove_file(&env_file);
    fs::write(&env_file, "BACKUP_GPG_RECIPIENT=test@example.com\n").map_err(|e| e.to_string())?;
    set_mode(&env_file, 0o600);
    let _ = fs::remove_file(&capture);
    h.expect("case2 propagation", true, None);
    h.assert_capture_line("case2", "INVOKED=1");
    h.assert_capture_line("case2", "RECIPIENT=test@example.com");
    h.assert_capture_line("case2", "ARGC=0");
    h.assert_capture_line("case2", "ARGS=");

    println!("=== ケース3: 制限付きパーサではシェル記法が評価されない ===");
    let case3_env = format!(
        "BACKUP_GPG_RECIPIENT=test@example.com\nBACKUP_PREFIX=\"$(printf injected > {}/pwned)\"\n",
        work.display()
    );
    fs::write(&env_file, case3_env).map_err(|e| e.to_string())?;
    set_mode(&env_file, 0o600);
    let _ = fs::remove_file(&capture);
    let pwned = work.join("pwned");
    let _ = fs::remove_file(&pwned);
    h.expect("case3 restricted parser", true, None);
    let expected_marker = format!("MARKER=\"$(printf injected > {}/pwned)\"", work.display());
    h.assert_capture_line("case3 literal value", &expected_marker);
    h.assert_capture_line("case3", "RECIPIENT=test@example.com");
    h.assert_file_absent("case3 command substitution not evaluated", &pwned);

    println!("=== ケース4: シンボリックリンクの環境ファイルは拒否 ===");
    let link = work.join("backup.env.link");
    let _ = fs::remove_file(&link);
    symlink(&env_file, &link).map_err(|e| e.to_string())?;
    let _ = fs::remove_file(&capture);
    h.expect("case4 symlink env file", false, Some(&link));
    h.assert_capture_absent("case4 symlink env file");

    println!("=== ケース5: 600/400 以外の権限は拒否 ===");
    set_mode(&env_file, 0o644);
    let _ = fs::remove_file(&capture);
    h.expect("case5 insecure mode", false, None);
    h.assert_capture_absent("case5 insecure mode");
    set_mode(&env_file, 0o600);

    println!("=== ケース6: 不正行エラーに行内容・値・キー名を含めない ===");
    let _ = fs::remove_file(&env_file);
    let _ = fs::remove_file(&capture);
    fs::write(
        &env_file,
        "# leading comment\n\nSECRET_TOKEN dummy-placeholder-value\n",
    )
    .map_err(|e| e.to_string())?;
    set_mode(&env_file, 0o600);
    let case6_out = work.join("case6.out");
    let case6_err = work.join("case6.err");
    let (ok, _, _) = h.run_separate(None, Some(&case6_out), Some(&case6_err));
    if ok {
        println!("FAIL case6 invalid line: expected failure but succeeded");
        h.failures += 1;
    } else {
        println!("PASS case6 invalid line: rejected");
    }
    h.assert_capture_absent("case6 invalid line");
    h.assert_log_contains(
        "case6 line number and fixed message",
        "Invalid line #3 in backup env file (expected KEY=VALUE)",
        &case6_err,
    );
    h.assert_log_absent(
        "case6 line content absent",
        "SECRET_TOKEN dummy-placeholder-value",
        &case6_err,
    );
    h.assert_log_absent("case6 key name absent", "SECRET_TOKEN", &case6_err);
    h.assert_log_absent(
        "case6 value absent",
        "dummy-placeholder-value",
        &case6_err,
    );

    println!("=== ケース7: 不正キー行も行番号のみでキー名を漏らさない ===");
    let _ = fs::remove_file(&env_file);
    let _ = fs::remove_file(&capture);
    fs::write(&env_file, "# leading comment\n\nBAD-KEY=placeholder-value\n")
        .map_err(|e| e.to_string())?;
    set_mode(&env_file, 0o600);
    let case7_out = work.join("case7.out");
    let case7_err = work.join("case7.err");
    let (ok, _, _) = h.run_separate(None, Some(&case7_out), Some(&case7_err));
    if ok {
        println!("FAIL case7 invalid key: expected failure but succeeded");
        h.failures += 1;
    } else {
        println!("PASS case7 invalid key: rejected");
    }
    h.assert_capture_absent("case7 invalid key");
    h.assert_log_contains(
        "case7 line number and fixed message",
        "Invalid key #3 in backup env file",
        &case7_err,
    );
    h.assert_log_absent("case7 key name absent", "BAD-KEY", &case7_err);
    h.assert_log_absent("case7 value absent", "placeholder-value", &case7_err);

    println!("=== ケース8: allowlist 外のキー（BASH_ENV 等）は拒否 ===");
    let _ = fs::remove_file(&env_file);
    let _ = fs::remove_file(&capture);
    fs::write(&env_file, "BASH_ENV=/tmp/evil.sh\n").map_err(|e| e.to_string())?;
    set_mode(&env_file, 0o600);
    let case8_out = work.join("case8.out");
    let case8_err = work.join("case8.err");
    let (ok, _, _) = h.run_separate(None, Some(&case8_out), Some(&case8_err));
    if ok {
        println!("FAIL case8 disallowed key: expected failure but succeeded");
        h.failures += 1;
    } else {
        println!("PASS case8 disallowed key: rejected");
    }
    h.assert_capture_absent("case8 disallowed key");
    h.assert_log_contains(
        "case8 fixed message",
        "Disallowed key #1 in backup env file",
        &case8_err,
    );
    h.assert_log_absent("case8 key name absent", "BASH_ENV", &case8_err);
    h.assert_log_absent("case8 value absent", "/tmp/evil.sh", &case8_err);

    println!("=== ケース9: deploy/openillustration-backup.cron が事前コンパイル済みバイナリを参照する ===");
    let cron_path = repo_root.join("deploy").join("openillustration-backup.cron");
    let cron_text = fs::read_to_string(&cron_path)
        .map_err(|e| format!("failed to read {}: {e}", cron_path.display()))?;
    let expected_cron_bin = "/opt/openIllustration/target/release/backup-cron-wrapper";
    if cron_text.contains(expected_cron_bin) && !cron_text.contains("/scripts/backup-cron-wrapper.rs") {
        println!("PASS case9: cron template uses precompiled backup-cron-wrapper binary");
    } else {
        println!("FAIL case9: cron template must invoke `{expected_cron_bin}` instead of `.rs`");
        h.failures += 1;
    }

    Ok(h.failures)
}

fn main() {
    match run() {
        Ok(0) => {
            println!("backup-cron-wrapper tests OK");
            std::process::exit(0);
        }
        Ok(n) => {
            eprintln!("backup-cron-wrapper tests FAILED ({n})");
            std::process::exit(1);
        }
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    }
}
