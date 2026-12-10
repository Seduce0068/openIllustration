#!/usr/bin/env rust-script
#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    let code = match run() {
        Ok(failures) => {
            if failures > 0 {
                eprintln!("backup-rotate tests FAILED ({failures})");
                1
            } else {
                println!("backup-rotate tests OK");
                0
            }
        }
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    };
    std::process::exit(code);
}

fn run() -> Result<i32, Box<dyn std::error::Error>> {
    let repo_root = find_repo_root()?;
    let script = repo_root.join("scripts").join("backup-rotate.sh");

    let work = env::temp_dir().join(format!("rustify-backup-rotate-{}", std::process::id()));
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(work.join("bin"))?;
    fs::create_dir_all(work.join("backups"))?;
    fs::create_dir_all(work.join("offsite"))?;
    // backup-rotate requires 0700 backup dir
    chmod(&work.join("backups"), "700");

    let stub_root = "aaaabbbbccccddddeeeeffff00001111aaaabbbbccccddddeeeeffff00001111";
    env::set_var("STUB_AUDIT_ROOT", stub_root);

    // stub commands
    write_stub(&work.join("bin").join("backup_db"), r#"#!/usr/bin/env bash
set -euo pipefail
for arg in "$@"; do
  if [[ "$arg" == --output ]]; then
    shift
    printf 'dummy backup' > "$1"
    exit 0
  fi
  shift
done
echo "missing --output" >&2
exit 1
"#)?;
    write_stub(&work.join("bin").join("verify_backup"), "#!/usr/bin/env bash\necho \"dummy verify\"\n")?;
    write_stub(&work.join("bin").join("verify_audit_log"), r#"#!/usr/bin/env bash
if [[ -n "${AUDIT_VERIFY_LOG:-}" ]]; then
  printf '%s\n' "$*" >> "$AUDIT_VERIFY_LOG"
fi
echo "audit_chain_digest: count=1 first=Some(1) last=Some(1) root=${STUB_AUDIT_ROOT}"
echo "audit_log_verification: OK"
"#)?;
    write_stub(&work.join("bin").join("gpg"), r#"#!/usr/bin/env bash
set -euo pipefail
for arg in "$@"; do
  if [[ "$arg" == --output ]]; then
    shift
    printf 'dummy encrypted' > "$1"
    exit 0
  fi
  shift
done
echo "missing --output" >&2
exit 1
"#)?;
    for f in ["backup_db", "verify_backup", "verify_audit_log", "gpg"] {
        chmod(&work.join("bin").join(f), "+x");
    }

    let bin_dir = work.join("bin");
    let gpg_bin = work.join("bin").join("gpg");
    let backup_dir = work.join("backups");
    let database_url = format!("file:{}/unused.db", work.display());
    let audit_log = work.join("audit-verify.log");

    let mut failures = 0i32;

    // helper closures via functions
    // Case: no recipient
    {
        let mut c = Command::new(&script);
        c.env("BIN_DIR", &bin_dir)
            .env("GPG_BIN", &gpg_bin)
            .env("BACKUP_DIR", &backup_dir)
            .env("DATABASE_URL", &database_url)
            .env("JWT_SECRET", "test_secret_for_backup_rotate_script_123")
            .env("ALLOW_MOCK_AUTH", "1")
            .env("AUDIT_VERIFY_LOG", &audit_log);
        c.env_remove("BACKUP_GPG_RECIPIENT");
        c.env_remove("ALLOW_UNENCRYPTED_BACKUP");
        expect_failure("no recipient", c, &mut failures);
    }

    // Case: invalid retention
    {
        let mut c = Command::new(&script);
        c.env("BIN_DIR", &bin_dir)
            .env("GPG_BIN", &gpg_bin)
            .env("BACKUP_DIR", &backup_dir)
            .env("DATABASE_URL", &database_url)
            .env("JWT_SECRET", "test_secret_for_backup_rotate_script_123")
            .env("ALLOW_MOCK_AUTH", "1")
            .env("AUDIT_VERIFY_LOG", &audit_log)
            .env("BACKUP_GPG_RECIPIENT", "test")
            .env("RETENTION_DAYS", "abc");
        expect_failure("invalid retention", c, &mut failures);
    }

    // Case: plain backup opt-out
    {
        let mut c = Command::new(&script);
        c.env("BIN_DIR", &bin_dir)
            .env("GPG_BIN", &gpg_bin)
            .env("BACKUP_DIR", &backup_dir)
            .env("DATABASE_URL", &database_url)
            .env("JWT_SECRET", "test_secret_for_backup_rotate_script_123")
            .env("ALLOW_MOCK_AUTH", "1")
            .env("AUDIT_VERIFY_LOG", &audit_log);
        c.env_remove("BACKUP_GPG_RECIPIENT");
        c.env("ALLOW_UNENCRYPTED_BACKUP", "1");
        expect_success("plain backup (opt-out)", c, &mut failures);
    }
    std::thread::sleep(std::time::Duration::from_secs(1));

    // Case: encrypted backup
    {
        let mut c = Command::new(&script);
        c.env("BIN_DIR", &bin_dir)
            .env("GPG_BIN", &gpg_bin)
            .env("BACKUP_DIR", &backup_dir)
            .env("DATABASE_URL", &database_url)
            .env("JWT_SECRET", "test_secret_for_backup_rotate_script_123")
            .env("ALLOW_MOCK_AUTH", "1")
            .env("AUDIT_VERIFY_LOG", &audit_log)
            .env("BACKUP_GPG_RECIPIENT", "test");
        expect_success("encrypted backup", c, &mut failures);
    }

    // cleanup
    let _ = fs::remove_dir_all(&work);

    Ok(failures)
}

fn find_repo_root() -> Result<PathBuf, Box<dyn std::error::Error>> {
    if let Ok(v) = env::var("REPO_ROOT") {
        let p = PathBuf::from(v);
        if p.join("scripts").join("backup-rotate.sh").exists() {
            return Ok(p);
        }
    }
    let mut cur = env::current_dir()?;
    loop {
        if cur.join("scripts").join("backup-rotate.sh").exists() {
            return Ok(cur);
        }
        if !cur.pop() {
            break;
        }
    }
    // fallback: parent of current exe? 
    Err("could not locate repo root containing scripts/backup-rotate.sh".into())
}

fn write_stub(path: &Path, content: &str) -> Result<(), Box<dyn std::error::Error>> {
    let mut f = fs::File::create(path)?;
    f.write_all(content.as_bytes())?;
    Ok(())
}

fn chmod(path: &Path, mode: &str) {
    let _ = Command::new("chmod").arg(mode).arg(path).status();
}

fn expect_failure(name: &str, mut cmd: Command, failures: &mut i32) {
    match cmd.output() {
        Ok(out) => {
            if out.status.success() {
                println!("FAIL {name}: expected failure but succeeded");
                *failures += 1;
            } else {
                println!("PASS {name}");
            }
        }
        Err(e) => {
            println!("FAIL {name}: spawn error: {e}");
            *failures += 1;
        }
    }
}

fn expect_success(name: &str, mut cmd: Command, failures: &mut i32) {
    match cmd.output() {
        Ok(out) => {
            if out.status.success() {
                println!("PASS {name}");
            } else {
                println!("FAIL {name}: expected success but failed");
                eprintln!("{}", String::from_utf8_lossy(&out.stderr));
                *failures += 1;
            }
        }
        Err(e) => {
            println!("FAIL {name}: spawn error: {e}");
            *failures += 1;
        }
    }
}
