#!/usr/bin/env rust-script
#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn next_suffix() -> u64 {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    nanos.wrapping_add(n)
}

fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path)
        .map(|m| {
            if !m.is_file() {
                return false;
            }
            #[cfg(unix)]
            {
                (m.permissions().mode() & 0o111) != 0
            }
            #[cfg(not(unix))]
            {
                true
            }
        })
        .unwrap_or(false)
}

fn command_exists(name: &str) -> bool {
    let Some(path) = env::var_os("PATH") else {
        return false;
    };
    for dir in env::split_paths(&path) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        if is_executable_file(&dir.join(name)) {
            return true;
        }
        #[cfg(windows)]
        {
            let pathext = env::var("PATHEXT")
                .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
            for ext in pathext.split(';').filter(|e| !e.is_empty()) {
                if is_executable_file(&dir.join(format!("{name}{ext}"))) {
                    return true;
                }
            }
        }
    }
    false
}

fn canonical_or_abs(p: &Path) -> PathBuf {
    fs::canonicalize(p).unwrap_or_else(|_| {
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            env::current_dir()
                .map(|c| c.join(p))
                .unwrap_or_else(|_| p.to_path_buf())
        }
    })
}

fn find_repo_root() -> PathBuf {
    if let Ok(v) = env::var("REPO_ROOT") {
        let p = PathBuf::from(v);
        if p.join("LICENSE").is_file() && p.join("scripts").is_dir() {
            return canonical_or_abs(&p);
        }
    }
    if let Ok(exe) = env::current_exe() {
        let exe = canonical_or_abs(&exe);
        for anc in exe.ancestors().skip(1) {
            if anc.join("LICENSE").is_file() && anc.join("scripts").is_dir() {
                return anc.to_path_buf();
            }
        }
        if let Some(script_dir) = exe.parent() {
            if let Some(root) = script_dir.parent() {
                if root.join("LICENSE").is_file() && root.join("scripts").is_dir() {
                    return root.to_path_buf();
                }
            }
        }
    }
    if let Ok(mut cur) = env::current_dir() {
        loop {
            if cur.join("LICENSE").is_file() && cur.join("scripts").is_dir() {
                return canonical_or_abs(&cur);
            }
            if !cur.pop() {
                break;
            }
        }
    }
    canonical_or_abs(Path::new("."))
}

fn lexical_abs(base: &Path, raw: &str) -> String {
    let joined = if raw.starts_with('/') {
        PathBuf::from(raw)
    } else {
        base.join(raw)
    };
    let mut out = String::new();
    for part in joined.to_string_lossy().split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        out.push('/');
        out.push_str(part);
    }
    if out.is_empty() {
        "/".to_string()
    } else {
        out
    }
}

fn resolve_out_dir_abs(repo_root: &Path, raw: &str) -> String {
    if let Ok(o) = Command::new("realpath")
        .args(["-m", "--", raw])
        .output()
    {
        if o.status.success() {
            let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if !s.is_empty() {
                return s;
            }
        }
    }
    if let Ok(o) = Command::new("readlink")
        .args(["-f", "--", raw])
        .output()
    {
        if o.status.success() {
            let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if !s.is_empty() {
                return s;
            }
        }
    }
    lexical_abs(repo_root, raw)
}

fn cargo_command(args: &[&str]) -> Command {
    let mut cmd = Command::new("bash");
    cmd.arg("-c")
        .arg(
            "child=''; trap 'kill \"$child\" 2>/dev/null; exit 143' TERM; \
             trap 'kill \"$child\" 2>/dev/null; exit 130' INT; \
             cargo \"$@\" & child=$!; wait \"$child\"; rc=$?; exit \"$rc\"",
        )
        .arg("cargo")
        .args(args);
    cmd
}

fn run_cargo_status(args: &[&str]) -> Result<(), i32> {
    let status = cargo_command(args).status();
    match status {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(s.code().unwrap_or(1)),
        Err(_) => Err(1),
    }
}

fn cargo_stdout(args: &[&str]) -> Result<Vec<u8>, i32> {
    let out = cargo_command(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .output();
    match out {
        Ok(o) if o.status.success() => Ok(o.stdout),
        Ok(o) => Err(o.status.code().unwrap_or(1)),
        Err(_) => Err(1),
    }
}

fn jq_filter(input: &[u8], filter: &str) -> Result<Vec<u8>, i32> {
    let mut child = match Command::new("jq")
        .args(["-r", filter])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
    {
        Ok(c) => c,
        Err(_) => return Err(1),
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(input);
    }
    match child.wait_with_output() {
        Ok(o) if o.status.success() => Ok(o.stdout),
        Ok(o) => Err(o.status.code().unwrap_or(1)),
        Err(_) => Err(1),
    }
}

fn date_utc(fmt: &str) -> String {
    match Command::new("date").args(["-u", fmt]).output() {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim().to_string(),
        _ => String::new(),
    }
}

fn date_local(fmt: &str) -> String {
    match Command::new("date").arg(fmt).output() {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim().to_string(),
        _ => String::new(),
    }
}

fn make_work_dir(out_dir: &str) -> Result<PathBuf, i32> {
    for _ in 0..1000 {
        let suffix = format!("{:08x}", next_suffix() & 0xffff_ffff);
        let p = PathBuf::from(format!("{}.tmp.{}", out_dir, suffix));
        match fs::create_dir(&p) {
            Ok(()) => {
                #[cfg(unix)]
                let _ = fs::set_permissions(&p, fs::Permissions::from_mode(0o700));
                return Ok(p);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err(1),
        }
    }
    Err(1)
}

fn make_stash_name(out_dir: &str) -> PathBuf {
    let stamp = date_local("+%Y%m%dT%H%M%S");
    let pid = std::process::id();
    loop {
        let n = next_suffix();
        let p = PathBuf::from(format!(
            "{}.old.{}.{}.{}",
            out_dir,
            stamp,
            pid,
            n % 32768
        ));
        if !p.exists() {
            return p;
        }
    }
}

fn set_tree_permissions(path: &Path) -> Result<(), i32> {
    #[cfg(unix)]
    {
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).map_err(|_| 1)?;
        let entries = fs::read_dir(path).map_err(|_| 1)?;
        for entry in entries.flatten() {
            let p = entry.path();
            let meta = fs::metadata(&p).map_err(|_| 1)?;
            if meta.is_dir() {
                set_tree_permissions(&p)?;
            } else if meta.is_file() {
                fs::set_permissions(&p, fs::Permissions::from_mode(0o644)).map_err(|_| 1)?;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

struct Guard {
    phase: Phase,
    work_dir: PathBuf,
    out_dir: PathBuf,
    old_dir: Option<PathBuf>,
}

enum Phase {
    Build,
    Stashed,
    Published,
    Done,
}

impl Drop for Guard {
    fn drop(&mut self) {
        match self.phase {
            Phase::Build => {
                let _ = fs::remove_dir_all(&self.work_dir);
            }
            Phase::Stashed => {
                if let Some(old) = &self.old_dir {
                    if old.is_dir() {
                        let _ = fs::rename(old, &self.out_dir);
                    }
                }
                let _ = fs::remove_dir_all(&self.work_dir);
            }
            Phase::Published => {
                let _ = fs::remove_dir_all(&self.out_dir);
                if let Some(old) = &self.old_dir {
                    if old.is_dir() {
                        let _ = fs::rename(old, &self.out_dir);
                    }
                }
            }
            Phase::Done => {}
        }
    }
}

fn run() -> Result<(), i32> {
    let repo_root = find_repo_root();
    if env::set_current_dir(&repo_root).is_err() {
        eprintln!("failed to enter repository root");
        return Err(1);
    }
    let repo_root = canonical_or_abs(&repo_root);

    let arg = env::args().nth(1).unwrap_or_default();
    let mut out_dir = if arg.is_empty() {
        "dist-license".to_string()
    } else {
        arg
    };
    while out_dir.len() > 1 && out_dir.ends_with('/') {
        out_dir.pop();
    }
    let slash_form = format!("/{}/", out_dir);
    if slash_form.contains("/../") {
        eprintln!("refusing unsafe output directory: {}", out_dir);
        return Err(1);
    }
    let out_dir_abs = resolve_out_dir_abs(&repo_root, &out_dir);
    let repo_str = repo_root.to_string_lossy().to_string();
    if out_dir_abs == "/"
        || out_dir_abs == repo_str
        || repo_str.starts_with(&format!("{}/", out_dir_abs))
    {
        eprintln!("refusing unsafe output directory: {}", out_dir);
        return Err(1);
    }

    for tool in ["jq", "cargo"] {
        if !command_exists(tool) {
            eprintln!("required tool not found: {}", tool);
            return Err(1);
        }
    }

    println!("==> cargo deny check licenses");
    run_cargo_status(&["deny", "check", "licenses"])?;

    let out_path = PathBuf::from(&out_dir);
    let parent = out_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if fs::create_dir_all(parent).is_err() {
        eprintln!("failed to create parent directory: {}", parent.display());
        return Err(1);
    }

    let work_dir = make_work_dir(&out_dir)?;
    let mut guard = Guard {
        phase: Phase::Build,
        work_dir: work_dir.clone(),
        out_dir: out_path.clone(),
        old_dir: None,
    };

    println!("==> ライセンス本文を配置");
    if fs::copy(repo_root.join("LICENSE"), work_dir.join("LICENSE")).is_err() {
        eprintln!("failed to copy LICENSE");
        return Err(1);
    }

    println!("==> 依存ライセンス一覧を生成");
    let deny_json = cargo_stdout(&["deny", "list", "--format", "json"])?;
    let deny_filter = ".licenses[]\n| .[0] as $license\n| .[1][]\n| [$license, .] | @tsv\n";
    let tsv = jq_filter(&deny_json, deny_filter)?;
    if fs::write(work_dir.join("DEPENDENCIES.tsv"), &tsv).is_err() {
        eprintln!("failed to write DEPENDENCIES.tsv");
        return Err(1);
    }
    let dependency_count = tsv.iter().filter(|b| **b == b'\n').count();
    println!("==> 依存ライセンスエントリ: {}", dependency_count);

    println!("==> NOTICE を生成");
    let generated = date_utc("+%Y-%m-%dT%H:%M:%SZ");
    let notice = format!(
        "openIllustration / Digital Guild\n\
Generated: {}\n\
License entries: {}\n\
Copyright (c) 2026 openIllustration\n\
\n\
This distribution is licensed under AGPL-3.0-or-later.\n\
See LICENSE for the full text.\n\
\n\
Third-party dependencies and their licenses are listed in\n\
DEPENDENCIES.tsv. License texts of bundled crates are copied\n\
into THIRD_PARTY_LICENSES/ when available in the local cargo registry.\n",
        generated, dependency_count
    );
    if fs::write(work_dir.join("NOTICE"), notice).is_err() {
        eprintln!("failed to write NOTICE");
        return Err(1);
    }

    println!("==> クレートのライセンス本文を収集");
    let metadata = cargo_stdout(&["metadata", "--format-version", "1"])?;
    let licenses_dir = work_dir.join("THIRD_PARTY_LICENSES");
    if fs::create_dir_all(&licenses_dir).is_err() {
        eprintln!("failed to create THIRD_PARTY_LICENSES");
        return Err(1);
    }
    if let Ok(entries) = fs::read_dir(&licenses_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() && p.extension().map(|x| x == "txt").unwrap_or(false) {
                let _ = fs::remove_file(&p);
            }
        }
    }
    let metadata_filter = r#".packages[] | select(.source != null) | [.name, .version, (.license_file // "-"), (.manifest_path | sub("/Cargo.toml$"; ""))] | @tsv"#;
    let meta_tsv = jq_filter(&metadata, metadata_filter)?;
    let meta_text = String::from_utf8_lossy(&meta_tsv);
    for line in meta_text.split('\n') {
        if line.is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        let name = parts.first().copied().unwrap_or("");
        let version = parts.get(1).copied().unwrap_or("");
        let license_file = parts.get(2).copied().unwrap_or("-");
        let manifest_dir = parts.get(3).copied().unwrap_or("");
        if name.is_empty() {
            continue;
        }
        let mut src: Option<PathBuf> = None;
        if !license_file.is_empty() && Path::new(license_file).is_file() {
            src = Some(PathBuf::from(license_file));
        } else if !manifest_dir.is_empty() {
            for candidate in [
                "LICENSE",
                "LICENSE.txt",
                "LICENSE-MIT",
                "LICENSE-APACHE",
                "COPYING",
            ] {
                let p = Path::new(manifest_dir).join(candidate);
                if p.is_file() {
                    src = Some(p);
                    break;
                }
            }
        }
        match src {
            Some(s) => {
                let dest = licenses_dir.join(format!("{}-{}.txt", name, version));
                if fs::copy(&s, &dest).is_err() {
                    eprintln!("failed to copy license text for {}-{}", name, version);
                    return Err(1);
                }
            }
            None => {
                eprintln!("no license text found for {}-{}", name, version);
                return Err(1);
            }
        }
    }

    let count = fs::read_dir(&licenses_dir)
        .map(|rd| rd.flatten().filter(|e| e.path().is_file()).count())
        .unwrap_or(0);

    let notice_text = fs::read_to_string(work_dir.join("NOTICE")).unwrap_or_default();
    let notice_entries = notice_text
        .lines()
        .find_map(|l| l.strip_prefix("License entries: "))
        .unwrap_or("")
        .trim()
        .to_string();
    let tsv_text = dependency_count.to_string();
    if notice_entries.is_empty() || notice_entries != tsv_text {
        eprintln!(
            "license entry count mismatch: NOTICE={} DEPENDENCIES.tsv={}",
            notice_entries, tsv_text
        );
        return Err(1);
    }
    if count < 1 {
        eprintln!("no license texts bundled; refusing to publish");
        return Err(1);
    }

    if out_path.exists() {
        let old = make_stash_name(&out_dir);
        if fs::rename(&out_path, &old).is_err() {
            eprintln!("failed to stash existing output directory: {}", out_path.display());
            return Err(1);
        }
        guard.old_dir = Some(old);
        guard.phase = Phase::Stashed;
    }

    set_tree_permissions(&work_dir)?;
    if fs::rename(&work_dir, &out_path).is_err() {
        eprintln!("failed to publish output directory: {}", out_path.display());
        return Err(1);
    }
    guard.phase = Phase::Published;

    if let Some(old) = guard.old_dir.clone() {
        let status = Command::new("rm").args(["-rf", &old.to_string_lossy()]).status();
        let ok = matches!(status, Ok(s) if s.success());
        if !ok {
            eprintln!("旧成果物の削除に失敗した: {}", old.display());
            return Err(1);
        }
        guard.old_dir = None;
    }
    guard.phase = Phase::Done;
    println!(
        "==> 完了: {} (依存ライセンス本文 {} 件)",
        out_dir, count
    );
    Ok(())
}

fn main() {
    match run() {
        Ok(()) => std::process::exit(0),
        Err(code) => std::process::exit(if code == 0 { 1 } else { code }),
    }
}
