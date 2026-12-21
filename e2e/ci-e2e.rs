#!/usr/bin/env rust-script
#![forbid(unsafe_code)]

use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static STAGE: Mutex<String> = Mutex::new(String::new());
static ERROR_REPORTED: AtomicBool = AtomicBool::new(false);
static WORKDIR: Mutex<Option<PathBuf>> = Mutex::new(None);

fn set_stage(s: &str) {
    *STAGE.lock().unwrap() = s.to_string();
}

fn current_stage() -> String {
    STAGE.lock().unwrap().clone()
}

fn cleanup_and_exit(code: i32) -> ! {
    if let Ok(mut g) = WORKDIR.lock() {
        if let Some(p) = g.take() {
            let _ = fs::remove_dir_all(p);
        }
    }
    std::process::exit(code);
}

fn stage_fail_early(msg: &str) -> ! {
    eprintln!("{msg}");
    if ERROR_REPORTED.load(Ordering::SeqCst) {
        cleanup_and_exit(1);
    }
    ERROR_REPORTED.store(true, Ordering::SeqCst);
    let st = current_stage();
    eprintln!("::error::E2E setup failed at stage \"{st}\": {msg}");
    cleanup_and_exit(1);
}

fn stage_fail(msg: &str) -> ! {
    if ERROR_REPORTED.load(Ordering::SeqCst) {
        eprintln!("{msg}");
        cleanup_and_exit(1);
    }
    ERROR_REPORTED.store(true, Ordering::SeqCst);
    let st = current_stage();
    eprintln!("::error::E2E setup failed at stage \"{st}\": {msg}");
    cleanup_and_exit(1);
}

fn stage_fail_status(code: i32) -> ! {
    if ERROR_REPORTED.load(Ordering::SeqCst) {
        cleanup_and_exit(if code == 0 { 1 } else { code });
    }
    ERROR_REPORTED.store(true, Ordering::SeqCst);
    let st = current_stage();
    eprintln!("::error::E2E setup failed at stage \"{st}\" (exit {code})");
    cleanup_and_exit(if code == 0 { 1 } else { code });
}

fn is_executable(path: &Path) -> bool {
    fs::metadata(path)
        .map(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
        .unwrap_or(false)
}

fn command_in_path(name: &str) -> bool {
    let path = env::var("PATH").unwrap_or_default();
    path.split(':')
        .filter(|d| !d.is_empty())
        .any(|d| is_executable(&Path::new(d).join(name)))
}

fn run_status(program: &str, args: &[&str], cwd: Option<&Path>) -> i32 {
    let mut cmd = Command::new(program);
    cmd.args(args);
    if let Some(d) = cwd {
        cmd.current_dir(d);
    }
    match cmd.status() {
        Ok(s) => s.code().unwrap_or(1),
        Err(_) => 127,
    }
}

fn run_output(program: &str, args: &[&str]) -> Option<String> {
    let o = Command::new(program).args(args).output().ok()?;
    if !o.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&o.stdout).trim().to_string())
}

fn require_status(code: i32) {
    if code != 0 {
        stage_fail_status(code);
    }
}

fn assert_major_numeric(label: &str, value: &str, allow_empty: bool) {
    if value.is_empty() {
        if allow_empty {
            return;
        }
        stage_fail_early(&format!(
            "{label} is empty: expected a numeric major version."
        ));
    }
    let bytes = value.as_bytes();
    let numeric = if bytes.len() == 1 {
        bytes[0].is_ascii_digit()
    } else {
        bytes[0] >= b'1' && bytes[0] <= b'9' && bytes.iter().all(|b| b.is_ascii_digit())
    };
    if !numeric {
        stage_fail_early(&format!("{label} is not numeric: '{value}'."));
    }
    let max_major = "999999999";
    if value.len() > max_major.len()
        || (value.len() == max_major.len() && value > max_major)
    {
        stage_fail_early(&format!("{label} exceeds the supported major version range."));
    }
}

fn split_comma(s: &str) -> Vec<String> {
    if s.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in s.chars() {
        if ch == ',' {
            out.push(std::mem::take(&mut cur));
        } else {
            cur.push(ch);
        }
    }
    if !s.ends_with(',') {
        out.push(cur);
    }
    out
}

fn select_e2e_projects(
    explicit: &str,
    firefox_ok: u8,
    webkit_ok: u8,
) -> Result<(Vec<String>, bool), ()> {
    let allowed = ["chromium", "firefox", "webkit", "iphone", "pixel"];
    if !explicit.is_empty() {
        let parsed = split_comma(explicit);
        for project in &parsed {
            if !allowed.contains(&project.as_str()) {
                eprintln!(
                    "unknown E2E project: {} (allowed: {})",
                    project,
                    allowed.join(" ")
                );
                return Err(());
            }
        }
        return Ok((parsed, false));
    }
    if firefox_ok == 1 && webkit_ok == 1 {
        Ok((
            vec![
                "chromium".to_string(),
                "firefox".to_string(),
                "webkit".to_string(),
            ],
            false,
        ))
    } else {
        Ok((vec!["chromium".to_string()], true))
    }
}

fn format_e2e_browser_selection(
    projects: &[String],
    firefox_ok: u8,
    webkit_ok: u8,
    warn: bool,
) -> (String, String) {
    let joined = projects.join(" ");
    let annotation = if warn {
        format!(
            "::warning::E2E browser fallback: firefox={} webkit={}; running {}",
            firefox_ok, webkit_ok, joined
        )
    } else {
        String::new()
    };
    let summary = format!(
        "### E2E browser selection\n\n- Firefox executable: {}\n- WebKit executable: {}\n- Fallback to chromium: {}\n- Running projects: {}\n",
        firefox_ok, webkit_ok, if warn { 1 } else { 0 }, joined
    );
    (annotation, summary)
}

fn write_e2e_browser_selection(annotation: &str, summary: &str) {
    let actions = env::var("GITHUB_ACTIONS").unwrap_or_default();
    let summary_path = env::var("GITHUB_STEP_SUMMARY").unwrap_or_default();
    if actions.is_empty() || summary_path.is_empty() {
        return;
    }
    let p = Path::new(&summary_path);
    if !fs::metadata(p).map(|m| m.is_file()).unwrap_or(false) {
        return;
    }
    let mut file = match OpenOptions::new().append(true).open(p) {
        Ok(f) => f,
        Err(_) => return,
    };
    if !annotation.is_empty() {
        println!("{annotation}");
    }
    let _ = file.write_all(format!("{summary}\n").as_bytes());
}

fn write_e2e_artifact_output(archive_path: &str) {
    if env::var("GITHUB_ACTIONS").unwrap_or_default().is_empty() {
        return;
    }
    if let Ok(out_path) = env::var("GITHUB_OUTPUT") {
        if !out_path.is_empty() {
            let p = Path::new(&out_path);
            if fs::metadata(p).map(|m| m.is_file()).unwrap_or(false) {
                if let Ok(mut f) = OpenOptions::new().append(true).open(p) {
                    let _ = writeln!(f, "e2e_failure_archive={archive_path}");
                }
            }
        }
    }
    if let Ok(sum_path) = env::var("GITHUB_STEP_SUMMARY") {
        if !sum_path.is_empty() {
            let p = Path::new(&sum_path);
            if fs::metadata(p).map(|m| m.is_file()).unwrap_or(false) {
                if let Ok(mut f) = OpenOptions::new().append(true).open(p) {
                    let _ = write!(
                        f,
                        "### E2E failure artifact\n\n- archive: {archive_path}\n"
                    );
                }
            }
        }
    }
}

fn detect_browser_executable(browser: &str) -> bool {
    let cache_root = env::var("PLAYWRIGHT_BROWSERS_PATH").unwrap_or_else(|_| {
        let home = env::var("HOME").unwrap_or_default();
        format!("{}/.cache/ms-playwright", home)
    });
    let root = Path::new(&cache_root);
    let binary = match browser {
        "firefox" => find_browser_binary(root, 4, |p| {
            p.file_name().map(|n| n == "firefox-bin").unwrap_or(false)
        }),
        "webkit" => find_browser_binary(root, 5, |p| {
            p.file_name().map(|n| n == "MiniBrowser").unwrap_or(false)
                && p.parent()
                    .and_then(|x| x.file_name())
                    .map(|n| n == "bin")
                    .unwrap_or(false)
        }),
        _ => return false,
    };
    let Some(binary) = binary else {
        return false;
    };
    let out = Command::new("ldd")
        .arg(&binary)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output();
    match out {
        Ok(o) if o.status.success() => {
            !String::from_utf8_lossy(&o.stdout).contains("not found")
        }
        _ => false,
    }
}

fn find_browser_binary<F>(
    dir: &Path,
    max_depth: usize,
    matcher: F,
) -> Option<PathBuf>
where
    F: Fn(&Path) -> bool + Copy,
{
    fn walk<F: Fn(&Path) -> bool + Copy>(
        dir: &Path,
        depth: usize,
        max_depth: usize,
        matcher: F,
    ) -> Option<PathBuf> {
        if depth >= max_depth {
            return None;
        }
        let entries = fs::read_dir(dir).ok()?;
        for entry in entries.flatten() {
            let p = entry.path();
            let ft = match entry.file_type() {
                Ok(ft) => ft,
                Err(_) => continue,
            };
            if ft.is_file() {
                let mode = fs::metadata(&p).map(|m| m.permissions().mode()).unwrap_or(0);
                if (mode & 0o100) != 0 && matcher(&p) {
                    return Some(p);
                }
            } else if ft.is_dir() {
                if let Some(found) = walk(&p, depth + 1, max_depth, matcher) {
                    return Some(found);
                }
            }
        }
        None
    }
    walk(dir, 0, max_depth, matcher)
}

fn install_playwright_browsers(browsers: &[String], e2e_dir: &Path) -> bool {
    let max_attempts = 3u32;
    let mut attempt = 1u32;
    let mut delay: u64 = env::var("PLAYWRIGHT_INSTALL_BACKOFF_SECONDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(2);
    while attempt <= max_attempts {
        let mut cmd = Command::new("npx");
        cmd.arg("playwright").arg("install").args(browsers);
        cmd.current_dir(e2e_dir);
        let ok = matches!(cmd.status(), Ok(s) if s.success());
        if ok {
            return true;
        }
        if attempt == max_attempts {
            return false;
        }
        eprintln!(
            "warning: playwright install failed (attempt {attempt}/{max_attempts}); retrying in {delay}s."
        );
        std::thread::sleep(Duration::from_secs(delay));
        delay = delay.saturating_mul(2);
        attempt += 1;
    }
    false
}

fn external_css_files(repo_root: &Path) -> Result<Vec<PathBuf>, ()> {
    let mut out = vec![PathBuf::from("client/input.css")];
    let mut stack = vec![repo_root.join("client").join("dist")];
    while let Some(dir) = stack.pop() {
        let entries = fs::read_dir(&dir).map_err(|_| ())?;
        for entry in entries.flatten() {
            let p = entry.path();
            let ft = entry.file_type().map_err(|_| ())?;
            if ft.is_dir() {
                stack.push(p);
            } else if p
                .extension()
                .map(|x| x == "css")
                .unwrap_or(false)
            {
                out.push(p);
            }
        }
    }
    Ok(out)
}

fn assert_no_external_asset_reference(target: &Path) {
    let data = match fs::read(target) {
        Ok(d) => d,
        Err(_) => stage_fail(&format!(
            "failed to scan {} for external asset references (grep status: 2).",
            target.display()
        )),
    };
    let patterns: [&[u8]; 3] = [
        b"cdn.tailwindcss.com",
        b"fonts.googleapis.com",
        b"fonts.gstatic.com",
    ];
    if patterns
        .iter()
        .any(|pat| data.windows(pat.len()).any(|w| w == *pat))
    {
        stage_fail(&format!(
            "external asset reference remains in {}",
            target.display()
        ));
    }
}

fn find_error_context_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                let ft = match entry.file_type() {
                    Ok(ft) => ft,
                    Err(_) => continue,
                };
                if ft.is_dir() {
                    walk(&p, out);
                } else if p.file_name().map(|n| n == "error-context.md").unwrap_or(false) {
                    out.push(p);
                }
            }
        }
    }
    walk(root, &mut out);
    out
}

fn report_e2e_failure(label: &str, repo_root: &Path, artifact_dir: &str) -> ! {
    if !ERROR_REPORTED.swap(true, Ordering::SeqCst) {
        println!("::error::Playwright E2E failed ({label})");
    }
    let files = find_error_context_files(Path::new("e2e/test-results"));
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    for p in &files {
        let _ = writeln!(lock, "{}", p.display());
    }
    for p in &files {
        if let Ok(data) = fs::read(p) {
            let end = data.len().min(20000);
            let _ = lock.write_all(&data[..end]);
        }
    }
    let _ = lock.flush();
    let _ = fs::create_dir_all(artifact_dir);
    let stamp = run_output("date", &["-u", "+%Y%m%dT%H%M%SZ"]).unwrap_or_default();
    let archive = format!(
        "{}/e2e-failure-{}-{}.tar.gz",
        artifact_dir, label, stamp
    );
    let mut cmd = Command::new("tar");
    cmd.args([
        "-czf",
        &archive,
        "-C",
        &repo_root.to_string_lossy(),
        "e2e/test-results",
        "e2e/playwright-report",
    ])
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    if matches!(cmd.status(), Ok(s) if s.success()) {
        println!("E2E failure artifacts: {archive}");
        write_e2e_artifact_output(&archive);
    } else {
        eprintln!("warning: failed to archive E2E artifacts");
    }
    cleanup_and_exit(1);
}

fn prune_failure_archives(artifact_dir: &Path) {
    if !artifact_dir.is_dir() {
        return;
    }
    let entries = match fs::read_dir(artifact_dir) {
        Ok(e) => e,
        Err(_) => {
            println!("::error::failed to sort E2E failure archives");
            cleanup_and_exit(1);
        }
    };
    let mut items: Vec<(f64, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !(name.starts_with("e2e-failure-") && name.ends_with(".tar.gz")) {
            continue;
        }
        let p = entry.path();
        let meta = match entry.metadata() {
            Ok(m) => m,
            Err(_) => {
                println!("::error::failed to sort E2E failure archives");
                cleanup_and_exit(1);
            }
        };
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        items.push((mtime, p));
    }
    items.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.1.cmp(&a.1))
    });
    for (idx, (_, p)) in items.iter().enumerate() {
        if idx >= 7 {
            let _ = Command::new("rm")
                .args(["-f", "--", &p.to_string_lossy()])
                .status();
        }
    }
}

fn find_repo_root() -> PathBuf {
    if let Ok(v) = env::var("REPO_ROOT") {
        let p = PathBuf::from(v);
        if p.join("e2e").join("ci-e2e.sh").is_file() {
            return p;
        }
    }
    if let Ok(mut cur) = env::current_dir() {
        loop {
            if cur.join("e2e").join("ci-e2e.sh").is_file() {
                return cur;
            }
            if !cur.pop() {
                break;
            }
        }
    }
    env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn make_work_dir() -> Result<PathBuf, String> {
    let base = env::temp_dir();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    for i in 0..1000u64 {
        let p = base.join(format!("oi-e2e-{}-{}-{}", std::process::id(), nanos, i));
        match fs::create_dir(&p) {
            Ok(()) => return Ok(p),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err("failed to create temporary work dir".to_string()),
        }
    }
    Err("failed to create temporary work dir".to_string())
}

fn digest_sha256_hex(path: &Path) -> Option<String> {
    let o = Command::new("sha256sum").arg(path).output().ok()?;
    if !o.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&o.stdout);
    s.split_whitespace().next().map(|x| x.to_string())
}

fn verify_trunk_archive(archive: &Path, expected: &str, version: &str, extract_dir: &Path) {
    if !archive.is_file() {
        stage_fail(&format!("trunk archive is missing: {}", archive.display()));
    }
    let digest = digest_sha256_hex(archive).unwrap_or_default();
    if digest != expected {
        let _ = fs::remove_file(archive);
        eprintln!("trunk {version} の sha256 が一致しない。");
        ERROR_REPORTED.store(true, Ordering::SeqCst);
        let st = current_stage();
        eprintln!("::error::E2E setup failed at stage \"{st}\" (exit 1)");
        cleanup_and_exit(1);
    }
    if fs::create_dir_all(extract_dir).is_err() {
        stage_fail("failed to create trunk extraction directory");
    }
    let code = run_status(
        "tar",
        &[
            "-xzf",
            &archive.to_string_lossy(),
            "-C",
            &extract_dir.to_string_lossy(),
            "trunk",
        ],
        None,
    );
    require_status(code);
}

fn main() {
    if env::var("E2E_LIB_ONLY").unwrap_or_else(|_| "0".to_string()) == "1" {
        eprintln!("E2E_LIB_ONLY=1 is for sourcing function definitions only; direct execution is refused.");
        std::process::exit(1);
    }

    let repo_root = find_repo_root();
    if env::set_current_dir(&repo_root).is_err() {
        set_stage("bootstrap");
        stage_fail("failed to enter repository root");
    }
    let repo_root = env::current_dir().unwrap_or(repo_root);

    set_stage("trunk-install");
    let workdir = match make_work_dir() {
        Ok(d) => d,
        Err(e) => {
            set_stage("bootstrap");
            stage_fail(&e);
        }
    };
    *WORKDIR.lock().unwrap() = Some(workdir.clone());

    let trunk_version = "v0.21.14";
    let trunk_tarball = "trunk-x86_64-unknown-linux-gnu.tar.gz";
    let trunk_sha256 = "f2b4680cd239693a646a2795e4633c625328d7b2a044fbe749fa3a2fe9e7036b";
    let trunk_cache = repo_root
        .join(".e2e-cache")
        .join(format!("trunk-{}", trunk_version));
    if fs::create_dir_all(&trunk_cache).is_err() {
        stage_fail_status(1);
    }
    let trunk_archive = trunk_cache.join(trunk_tarball);
    if trunk_archive.is_file() {
        println!("==> trunk {trunk_version} のキャッシュ済みアーカイブを使用");
    } else {
        println!("==> trunk {trunk_version} を導入");
        let url = format!(
            "https://github.com/trunk-rs/trunk/releases/download/{}/{}",
            trunk_version, trunk_tarball
        );
        let code = run_status(
            "curl",
            &[
                "-sSfL",
                "--connect-timeout",
                "10",
                "--retry",
                "3",
                "--retry-delay",
                "2",
                "-o",
                &trunk_archive.to_string_lossy(),
                &url,
            ],
            None,
        );
        require_status(code);
    }
    let extract_dir = workdir.join("bin");
    verify_trunk_archive(
        &trunk_archive,
        trunk_sha256,
        trunk_version,
        &extract_dir,
    );
    let trunk_bin = extract_dir.join("trunk");
    if let Ok(m) = fs::metadata(&trunk_bin) {
        let mut perms = m.permissions();
        perms.set_mode(m.permissions().mode() | 0o111);
        let _ = fs::set_permissions(&trunk_bin, perms);
    } else {
        stage_fail_status(1);
    }
    let old_path = env::var("PATH").unwrap_or_default();
    env::set_var(
        "PATH",
        format!("{}:{}", extract_dir.to_string_lossy(), old_path),
    );
    env::remove_var("NO_COLOR");
    for cmd in ["trunk", "node", "npm"] {
        let code = run_status(cmd, &["--version"], None);
        require_status(code);
    }

    set_stage("version-check");
    let min_node_major = env::var("MIN_NODE_MAJOR")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "22".to_string());
    let min_node_minor = env::var("MIN_NODE_MINOR")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "12".to_string());
    assert_major_numeric("MIN_NODE_MAJOR", &min_node_major, true);
    assert_major_numeric("MIN_NODE_MINOR", &min_node_minor, false);
    let node_version = run_output("node", &["--version"]).unwrap_or_else(|| {
        stage_fail("Unable to parse Node version: ");
    });
    let rest = node_version.strip_prefix('v').unwrap_or("");
    let parts: Vec<&str> = rest.split('.').collect();
    if parts.len() < 3
        || parts[0].is_empty()
        || parts[1].is_empty()
        || !parts[0].bytes().all(|b| b.is_ascii_digit())
        || !parts[1].bytes().all(|b| b.is_ascii_digit())
    {
        stage_fail(&format!("Unable to parse Node version: {node_version}"));
    }
    let node_major: u64 = parts[0].parse().unwrap_or(0);
    let node_minor: u64 = parts[1].parse().unwrap_or(0);
    let min_major: u64 = min_node_major.parse().unwrap_or(0);
    let min_minor: u64 = min_node_minor.parse().unwrap_or(0);
    if node_major < min_major || (node_major == min_major && node_minor < min_minor) {
        stage_fail(&format!(
            "Node {node_version} is older than the required {min_node_major}.{min_node_minor}."
        ));
    }
    let max_node_major = env::var("MAX_NODE_MAJOR").unwrap_or_default();
    assert_major_numeric("MAX_NODE_MAJOR", &max_node_major, true);
    if !max_node_major.is_empty() {
        let maxn: u64 = max_node_major.parse().unwrap_or(0);
        if node_major > maxn {
            eprintln!(
                "warning: Node {node_major} is newer than the validated major {max_node_major}."
            );
        }
    }

    let chrome_bin = if command_in_path("google-chrome") {
        "google-chrome".to_string()
    } else if is_executable(Path::new("/opt/google/chrome/chrome")) {
        "/opt/google/chrome/chrome".to_string()
    } else {
        stage_fail(
            "Google Chrome が見つからない。channel: chrome を使う E2E には必須。",
        );
    };
    let chrome_version = run_output(&chrome_bin, &["--version"]).unwrap_or_else(|| {
        stage_fail_status(1);
    });
    println!("{chrome_version}");
    let min_chrome_major = env::var("MIN_CHROME_MAJOR")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "120".to_string());
    assert_major_numeric("MIN_CHROME_MAJOR", &min_chrome_major, true);
    let chrome_major = chrome_version
        .char_indices()
        .find_map(|(i, c)| {
            if c.is_ascii_digit() {
                let rest = &chrome_version[i..];
                let len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
                Some(rest[..len].to_string())
            } else {
                None
            }
        })
        .unwrap_or_default();
    assert_major_numeric("Chrome major version", &chrome_major, false);
    let chrome_n: u64 = chrome_major.parse().unwrap_or(0);
    let min_chrome_n: u64 = min_chrome_major.parse().unwrap_or(0);
    if chrome_n < min_chrome_n {
        stage_fail(&format!(
            "Chrome {chrome_major} is older than the required major {min_chrome_major}."
        ));
    }
    let mut max_chrome_major = env::var("MAX_CHROME_MAJOR").unwrap_or_default();
    if !env::var("CI").unwrap_or_default().is_empty() && max_chrome_major.is_empty() {
        max_chrome_major = "140".to_string();
    }
    assert_major_numeric("MAX_CHROME_MAJOR", &max_chrome_major, true);
    if !max_chrome_major.is_empty() {
        let maxc: u64 = max_chrome_major.parse().unwrap_or(0);
        if chrome_n > maxc {
            stage_fail(&format!(
                "Chrome {chrome_major} is newer than the supported major {max_chrome_major}."
            ));
        }
    }

    let artifact_dir = env::var("E2E_ARTIFACT_DIR").unwrap_or_else(|_| {
        repo_root
            .join("e2e-artifacts")
            .to_string_lossy()
            .to_string()
    });
    let jwt_secret = match run_output("openssl", &["rand", "-hex", "32"]) {
        Some(s) if !s.is_empty() => s,
        _ => stage_fail_status(1),
    };
    env::set_var("E2E_JWT_SECRET", jwt_secret);
    env::set_var("E2E_REUSE", "0");
    env::set_var(
        "DATABASE_URL",
        format!("file:{}/e2e.db", workdir.to_string_lossy()),
    );
    let client_port = env::var("E2E_CLIENT_PORT")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "18080".to_string());
    env::set_var("E2E_CLIENT_PORT", client_port);
    let ci = env::var("CI").unwrap_or_default();
    let is_ci = !ci.is_empty();

    let mut e2e_projects_explicit = env::var("E2E_PROJECTS").unwrap_or_default();
    if is_ci && e2e_projects_explicit.is_empty() {
        e2e_projects_explicit = "chromium,firefox,webkit".to_string();
    }
    if env::var("E2E_MOBILE").unwrap_or_else(|_| "0".to_string()) == "1" {
        if e2e_projects_explicit.is_empty() {
            e2e_projects_explicit = "chromium".to_string();
        }
        let names = split_comma(&e2e_projects_explicit);
        let mut merged: Vec<String> = Vec::new();
        for existing in names {
            if existing.is_empty() {
                continue;
            }
            merged.push(existing);
        }
        for mobile in ["iphone", "pixel"] {
            if !merged.iter().any(|x| x == mobile) {
                merged.push(mobile.to_string());
            }
        }
        e2e_projects_explicit = merged.join(",");
    }

    let mut firefox_executable: u8 = 0;
    let mut webkit_executable: u8 = 0;
    if e2e_projects_explicit.is_empty() {
        if detect_browser_executable("firefox") {
            firefox_executable = 1;
        }
        if detect_browser_executable("webkit") {
            webkit_executable = 1;
        }
    } else {
        firefox_executable = 1;
        webkit_executable = 1;
    }
    let (selected_projects, warn_fallback) = match select_e2e_projects(
        &e2e_projects_explicit,
        firefox_executable,
        webkit_executable,
    ) {
        Ok(v) => v,
        Err(()) => stage_fail_early("E2E project selection failed"),
    };
    if warn_fallback && is_ci {
        ERROR_REPORTED.store(true, Ordering::SeqCst);
        eprintln!(
            "::error::E2E browser fallback to chromium is not allowed in CI (E2E_PROJECTS={})",
            e2e_projects_explicit
        );
        cleanup_and_exit(1);
    }
    if warn_fallback {
        eprintln!(
            "warning: firefox={} webkit={}; chromium へフォールバックします。",
            firefox_executable, webkit_executable
        );
    }

    let mut project_args: Vec<String> = Vec::new();
    let mut install_browsers: Vec<String> = Vec::new();
    for project in &selected_projects {
        project_args.push(format!("--project={project}"));
        if project == "firefox" || project == "webkit" {
            install_browsers.push(project.clone());
        }
    }

    set_stage("npm-ci");
    println!("==> E2E 依存の導入（channel: chrome のバイナリは取得しない）");
    let e2e_dir = repo_root.join("e2e");
    {
        let mut cmd = Command::new("npm");
        cmd.args(["ci", "--ignore-scripts", "--no-audit", "--no-fund"])
            .current_dir(&e2e_dir)
            .env("PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD", "1");
        let code = match cmd.status() {
            Ok(s) => s.code().unwrap_or(1),
            Err(_) => 127,
        };
        require_status(code);
    }
    if !install_browsers.is_empty() {
        set_stage("browser-install");
        println!(
            "==> Playwright ブラウザ導入: {}",
            install_browsers.join(" ")
        );
        if !install_playwright_browsers(&install_browsers, &e2e_dir) {
            ERROR_REPORTED.store(true, Ordering::SeqCst);
            eprintln!(
                "::error::E2E setup failed at stage \"browser-install\" after 3 attempts"
            );
            cleanup_and_exit(1);
        }
    }

    if !e2e_projects_explicit.is_empty() {
        firefox_executable = 0;
        webkit_executable = 0;
        if detect_browser_executable("firefox") {
            firefox_executable = 1;
        }
        if detect_browser_executable("webkit") {
            webkit_executable = 1;
        }
    }
    let (annotation, summary) = format_e2e_browser_selection(
        &selected_projects,
        firefox_executable,
        webkit_executable,
        warn_fallback,
    );
    write_e2e_browser_selection(&annotation, &summary);

    println!("==> サーバーとクライアントを事前ビルド");
    set_stage("server-build");
    require_status(run_status("cargo", &["build", "-p", "server", "--locked"], None));
    set_stage("npm-ci");
    let client_dir = repo_root.join("client");
    {
        let mut cmd = Command::new("npm");
        cmd.args(["ci", "--ignore-scripts", "--no-audit", "--no-fund"])
            .current_dir(&client_dir);
        let code = match cmd.status() {
            Ok(s) => s.code().unwrap_or(1),
            Err(_) => 127,
        };
        require_status(code);
    }
    {
        let mut cmd = Command::new("npm");
        cmd.args(["run", "build-css"]).current_dir(&client_dir);
        let code = match cmd.status() {
            Ok(s) => s.code().unwrap_or(1),
            Err(_) => 127,
        };
        require_status(code);
    }
    set_stage("trunk-build");
    {
        let mut cmd = Command::new("trunk");
        cmd.arg("build").current_dir(&client_dir);
        let code = match cmd.status() {
            Ok(s) => s.code().unwrap_or(1),
            Err(_) => 127,
        };
        require_status(code);
    }
    set_stage("external-asset-gate");
    for required in ["client/dist/index.html", "client/input.css"] {
        if !fs::metadata(required).map(|m| m.is_file()).unwrap_or(false) {
            stage_fail(&format!("required file is missing: {required}"));
        }
    }
    assert_no_external_asset_reference(Path::new("client/dist/index.html"));
    let css_files = match external_css_files(&repo_root) {
        Ok(v) => v,
        Err(()) => stage_fail("failed to enumerate generated CSS under client/dist."),
    };
    for css in &css_files {
        assert_no_external_asset_reference(css);
    }

    println!("==> 型チェック");
    set_stage("typecheck");
    {
        let mut cmd = Command::new("npm");
        cmd.args(["run", "typecheck"]).current_dir(&e2e_dir);
        let code = match cmd.status() {
            Ok(s) => s.code().unwrap_or(1),
            Err(_) => 127,
        };
        require_status(code);
    }

    println!(
        "==> Playwright テスト: {}",
        selected_projects.join(" ")
    );
    {
        let mut args: Vec<String> = vec![
            "test".to_string(),
            "--".to_string(),
            "tests/real-api.spec.ts".to_string(),
        ];
        args.extend(project_args.iter().cloned());
        args.push("--workers=1".to_string());
        let mut cmd = Command::new("npm");
        cmd.args(&args).current_dir(&e2e_dir);
        let ok = matches!(cmd.status(), Ok(s) if s.success());
        if !ok {
            report_e2e_failure("real-api", &repo_root, &artifact_dir);
        }
    }

    set_stage("test-discovery");
    let tests_dir = Path::new("e2e/tests");
    let entries = match fs::read_dir(tests_dir) {
        Ok(e) => e,
        Err(_) => stage_fail("failed to enumerate remaining E2E specs under e2e/tests."),
    };
    let mut remaining_names: Vec<String> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.ends_with(".spec.ts") && name != "real-api.spec.ts" {
            remaining_names.push(name);
        }
    }
    remaining_names.sort();
    if remaining_names.is_empty() {
        stage_fail(
            "no remaining E2E specs found under e2e/tests (excluding real-api.spec.ts).",
        );
    }
    let remaining_specs: Vec<String> = remaining_names
        .into_iter()
        .map(|n| format!("tests/{n}"))
        .collect();
    {
        let mut args: Vec<String> = vec!["test".to_string(), "--".to_string()];
        args.extend(remaining_specs.iter().cloned());
        args.extend(project_args.iter().cloned());
        let mut cmd = Command::new("npm");
        cmd.args(&args).current_dir(&e2e_dir);
        let ok = matches!(cmd.status(), Ok(s) if s.success());
        if !ok {
            report_e2e_failure("unit-specs", &repo_root, &artifact_dir);
        }
    }

    prune_failure_archives(Path::new(&artifact_dir));
    cleanup_and_exit(0);
}
