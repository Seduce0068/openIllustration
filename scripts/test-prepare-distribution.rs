#!/usr/bin/env rust-script
#![forbid(unsafe_code)]
#![allow(dead_code, unused_variables, unused_imports, unused_mut)]

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, exit};

fn fail_count(failures: &mut i32, msg: &str) {
    println!("{}", msg);
    *failures += 1;
}

fn sh(program: &str, args: &[&str], envs: &[(&str, &str)], cwd: Option<&Path>, log: &Path) -> (bool, String, String) {
    let mut cmd = Command::new(program);
    cmd.args(args);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    if let Some(c) = cwd {
        cmd.current_dir(c);
    }
    let out = cmd.output();
    match out {
        Ok(o) => {
            let stdout = String::from_utf8_lossy(&o.stdout).to_string();
            let stderr = String::from_utf8_lossy(&o.stderr).to_string();
            let combined = format!("{}{}", stdout, stderr);
            let _ = fs::write(log, &combined);
            (o.status.success(), stdout, stderr)
        }
        Err(e) => {
            let msg = format!("command spawn error: {}", e);
            let _ = fs::write(log, &msg);
            (false, String::new(), msg)
        }
    }
}

fn find_repo_root() -> PathBuf {
    if let Ok(v) = env::var("REPO_ROOT") {
        let p = PathBuf::from(v);
        if p.join("scripts").join("prepare-distribution.rs").exists() {
            return p;
        }
    }
    let mut cur = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    loop {
        if cur.join("scripts").join("prepare-distribution.rs").exists() {
            return cur;
        }
        if !cur.pop() {
            break;
        }
    }
    PathBuf::from(".")
}

fn main() {
    let repo_root = find_repo_root();
    let script_src = repo_root.join("scripts").join("prepare-distribution.rs");

    let work = env::temp_dir().join(format!("rustify-tpd-work-{}", std::process::id()));
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work).expect("create work dir");

    let script = work.join("prepare-distribution-bin");
    let compile = Command::new("rustc")
        .args(["--edition", "2021"])
        .arg(&script_src)
        .arg("-o")
        .arg(&script)
        .output()
        .expect("failed to run rustc");
    if !compile.status.success() {
        eprintln!(
            "rustc failed to compile prepare-distribution.rs: {}",
            String::from_utf8_lossy(&compile.stderr)
        );
        exit(1);
    }
    let script_str = script.to_string_lossy().to_string();

    let bin_dir = work.join("bin");
    fs::create_dir_all(&bin_dir).expect("bin dir");
    let fixture_dir = work.join("fixtures");
    fs::create_dir_all(fixture_dir.join("crate-a")).expect("d");
    fs::create_dir_all(fixture_dir.join("crate-b")).expect("d");
    fs::create_dir_all(fixture_dir.join("missing")).expect("d");
    fs::write(fixture_dir.join("crate-a").join("LICENSE"), "DUMMY LICENSE TEXT A\nsecond line\n").expect("w");
    fs::write(fixture_dir.join("crate-b").join("LICENSE-MIT"), "DUMMY LICENSE TEXT B\n").expect("w");

    let cargo_dummy = r#"#!/usr/bin/env bash
set -euo pipefail

case "${1:-}" in
	metadata)
		if [[ "${DUMMY_METADATA_EMPTY:-0}" == "1" ]]; then
			jq -n '{ packages: [] }'
		elif [[ "${DUMMY_METADATA_MISSING_LICENSE:-0}" == "1" ]]; then
			jq -n --arg dir "${DUMMY_FIXTURE_DIR:?}" '{
				packages: [
					{
						name: "missing-license-crate",
						version: "0.1.0",
						license_file: ($dir + "/missing/NO_SUCH_LICENSE"),
						manifest_path: ($dir + "/missing/Cargo.toml"),
						source: "registry+https://example.invalid/index"
					}
				]
			}'
		else
			jq -n --arg dir "${DUMMY_FIXTURE_DIR:?}" '{
				packages: [
					{
						name: "fixture-crate-a",
						version: "1.2.3",
						license_file: ($dir + "/crate-a/LICENSE"),
						manifest_path: ($dir + "/crate-a/Cargo.toml"),
						source: "registry+https://example.invalid/index"
					},
					{
						name: "fixture-crate-b",
						version: "4.5.6",
						license_file: ($dir + "/crate-b/LICENSE-MIT"),
						manifest_path: ($dir + "/crate-b/Cargo.toml"),
						source: "registry+https://example.invalid/index"
					}
				]
			}'
		fi
		exit 0
		;;
	deny)
		;;
	*)
		echo "dummy cargo: unsupported command: ${1:-}" >&2
		exit 1
		;;
esac

case "${2:-}" in
	check)
		if [[ "${3:-}" != "licenses" ]]; then
			echo "dummy cargo: unsupported deny check target: ${3:-}" >&2
			exit 1
		fi
		if [[ "${DUMMY_CARGO_DENY_FAIL:-0}" == "1" ]]; then
			echo "dummy cargo: deny check licenses failed" >&2
			exit 1
		fi
		exit 0
		;;
	list)
		if [[ "${3:-}" != "--format" || "${4:-}" != "json" ]]; then
			echo "dummy cargo: unsupported deny list args: $*" >&2
			exit 1
		fi
		cat <<'JSON'
{
	"licenses": [
		["MIT", ["crate-mit-a", "crate-mit-b"]],
		["Apache-2.0", ["crate-apache"]]
	]
}
JSON
		exit 0
		;;
	*)
		echo "dummy cargo: unsupported deny subcommand: ${2:-}" >&2
		exit 1
		;;
esac
"#;
    let cargo_path = bin_dir.join("cargo");
    fs::write(&cargo_path, cargo_dummy).expect("write cargo dummy");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&cargo_path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&cargo_path, perms).unwrap();
    }

    let orig_path = env::var("PATH").unwrap_or_default();
    let dummy_path = format!("{}:{}", bin_dir.to_string_lossy(), orig_path);

    let dummy_fixture_dir = fixture_dir.to_string_lossy().to_string();
    let log_path = work.join("out.log");

    let normal_out = work.join("out-normal");
    let consistency_out = work.join("out-consistency");
    let fail_out = work.join("out-fail");
    let existing_out = work.join("out-existing");

    let artifacts = ["LICENSE", "DEPENDENCIES.tsv", "NOTICE", "THIRD_PARTY_LICENSES"];

    let mut failures = 0;

    // helper macros via inline closures? We'll just inline.

    // Case1
    {
        let envs = [("DUMMY_FIXTURE_DIR", dummy_fixture_dir.as_str()), ("PATH", dummy_path.as_str())];
        let (ok, _, _) = sh(&script_str, &[&normal_out.to_string_lossy()], &envs, None, &log_path);
        if ok { println!("PASS case1 generate"); } else { println!("FAIL case1 generate: expected success but failed"); let _ = fs::read_to_string(&log_path).map(|s| eprintln!("{}", s)); failures += 1; }
    }
    // assert_present normal
    {
        let dir = &normal_out;
        let name = "case1 artifacts";
        for a in &artifacts {
            if dir.join(a).exists() { println!("PASS {}: {}", name, a); } else { println!("FAIL {}: {} missing", name, a); failures += 1; }
        }
    }
    // assert_license_text
    for (file, expected) in [("fixture-crate-a-1.2.3.txt", fixture_dir.join("crate-a").join("LICENSE")),
                             ("fixture-crate-b-4.5.6.txt", fixture_dir.join("crate-b").join("LICENSE-MIT"))] {
        let out_file = normal_out.join("THIRD_PARTY_LICENSES").join(file);
        if out_file.is_file() {
            let a = fs::read(&out_file).unwrap_or_default();
            let b = fs::read(&expected).unwrap_or_default();
            if a == b { println!("PASS case1 license text: {} matches fixture", file); } else { println!("FAIL case1 license text: {} missing or differs", file); failures += 1; }
        } else { println!("FAIL case1 license text: {} missing or differs", file); failures += 1; }
    }

    // Case2
    {
        let envs = [("DUMMY_FIXTURE_DIR", dummy_fixture_dir.as_str()), ("PATH", dummy_path.as_str())];
        let (ok, _, _) = sh(&script_str, &[&consistency_out.to_string_lossy()], &envs, None, &log_path);
        if ok { println!("PASS case2 generate"); } else { println!("FAIL case2 generate: expected success but failed"); let _ = fs::read_to_string(&log_path).map(|s| eprintln!("{}", s)); failures += 1; }
    }
    // assert_notice_matches_tsv
    {
        let dir = &consistency_out;
        let name = "case2 consistency";
        let notice_count = fs::read_to_string(dir.join("NOTICE")).ok()
            .map(|s| s.lines().find(|l| l.starts_with("License entries: ")).map(|l| l.trim_start_matches("License entries: ").trim().to_string()).unwrap_or_default())
            .unwrap_or_default();
        let tsv_count = fs::read_to_string(dir.join("DEPENDENCIES.tsv")).ok()
            .map(|s| s.lines().count().to_string()).unwrap_or_default();
        // wc -l counts newlines; match bash: wc -l < file. Rust lines().count() may differ if no trailing newline. Use bytes count of '\n'.
        let tsv_bytes = fs::read(dir.join("DEPENDENCIES.tsv")).unwrap_or_default();
        let tsv_lc = tsv_bytes.iter().filter(|&b| *b == b'\n').count().to_string();
        if !notice_count.is_empty() && notice_count == tsv_lc {
            println!("PASS {}: NOTICE={} == DEPENDENCIES.tsv lines={}", name, notice_count, tsv_lc);
        } else {
            println!("FAIL {}: NOTICE='{}' != DEPENDENCIES.tsv lines='{}'", name, notice_count, tsv_lc);
            failures += 1;
        }
    }
    for (file, expected) in [("fixture-crate-a-1.2.3.txt", fixture_dir.join("crate-a").join("LICENSE")),
                             ("fixture-crate-b-4.5.6.txt", fixture_dir.join("crate-b").join("LICENSE-MIT"))] {
        let out_file = consistency_out.join("THIRD_PARTY_LICENSES").join(file);
        if out_file.is_file() {
            let a = fs::read(&out_file).unwrap_or_default();
            let b = fs::read(&expected).unwrap_or_default();
            if a == b { println!("PASS case2 license text: {} matches fixture", file); } else { println!("FAIL case2 license text: {} missing or differs", file); failures += 1; }
        } else { println!("FAIL case2 license text: {} missing or differs", file); failures += 1; }
    }

    // Case3 deny failure
    {
        let envs = [("DUMMY_FIXTURE_DIR", dummy_fixture_dir.as_str()), ("PATH", dummy_path.as_str()), ("DUMMY_CARGO_DENY_FAIL", "1")];
        let (ok, _, _) = sh(&script_str, &[&fail_out.to_string_lossy()], &envs, None, &log_path);
        if ok { println!("FAIL case3 deny failure: expected failure but succeeded"); let _ = fs::read_to_string(&log_path).map(|s| eprintln!("{}", s)); failures += 1; } else { println!("PASS case3 deny failure"); }
    }
    // assert_absent fail_out
    {
        let dir = &fail_out;
        let name = "case3 artifacts";
        for a in &artifacts {
            if dir.join(a).exists() { println!("FAIL {}: {} unexpectedly generated", name, a); failures += 1; } else { println!("PASS {}: {} not generated", name, a); }
        }
    }

    // Case4 existing overwrite
    {
        let dir = &existing_out;
        fs::create_dir_all(dir.join("THIRD_PARTY_LICENSES")).expect("d");
        fs::write(dir.join("LICENSE"), "OLD LICENSE MARKER\n").expect("w");
        fs::write(dir.join("DEPENDENCIES.tsv"), "OLD\toldcrate\n").expect("w");
        fs::write(dir.join("NOTICE"), "License entries: 999\n").expect("w");
        fs::write(dir.join("THIRD_PARTY_LICENSES").join("stale.txt"), "stale license\n").expect("w");
    }
    {
        let envs = [("DUMMY_FIXTURE_DIR", dummy_fixture_dir.as_str()), ("PATH", dummy_path.as_str())];
        let (ok, _, _) = sh(&script_str, &[&existing_out.to_string_lossy()], &envs, None, &log_path);
        if ok { println!("PASS case4 generate over existing"); } else { println!("FAIL case4 generate over existing: expected success but failed"); let _ = fs::read_to_string(&log_path).map(|s| eprintln!("{}", s)); failures += 1; }
    }
    {
        let dir = &existing_out;
        let name = "case4 artifacts";
        for a in &artifacts {
            if dir.join(a).exists() { println!("PASS {}: {}", name, a); } else { println!("FAIL {}: {} missing", name, a); failures += 1; }
        }
    }
    // LICENSE overwritten equals repo_root/LICENSE
    {
        let a = fs::read(existing_out.join("LICENSE")).unwrap_or_default();
        let b = fs::read(repo_root.join("LICENSE")).unwrap_or_default();
        if a == b { println!("PASS case4: LICENSE overwritten"); } else { println!("FAIL case4: LICENSE not overwritten"); failures += 1; }
    }
    // DEPENDENCIES.tsv overwritten
    {
        let content = fs::read_to_string(existing_out.join("DEPENDENCIES.tsv")).unwrap_or_default();
        if content.contains("crate-mit-a") && !content.contains("oldcrate") { println!("PASS case4: DEPENDENCIES.tsv overwritten"); } else { println!("FAIL case4: DEPENDENCIES.tsv not overwritten"); failures += 1; }
    }
    // NOTICE overwritten
    {
        let content = fs::read_to_string(existing_out.join("NOTICE")).unwrap_or_default();
        if !content.contains("999") { println!("PASS case4: NOTICE overwritten"); } else { println!("FAIL case4: NOTICE not overwritten"); failures += 1; }
    }
    // assert_notice_matches_tsv existing
    {
        let dir = &existing_out;
        let name = "case4 consistency";
        let notice_count = fs::read_to_string(dir.join("NOTICE")).ok()
            .and_then(|s| s.lines().find(|l| l.starts_with("License entries: ")).map(|l| l.trim_start_matches("License entries: ").trim().to_string()))
            .unwrap_or_default();
        let tsv_bytes = fs::read(dir.join("DEPENDENCIES.tsv")).unwrap_or_default();
        let tsv_lc = tsv_bytes.iter().filter(|&b| *b == b'\n').count().to_string();
        if !notice_count.is_empty() && notice_count == tsv_lc {
            println!("PASS {}: NOTICE={} == DEPENDENCIES.tsv lines={}", name, notice_count, tsv_lc);
        } else {
            println!("FAIL {}: NOTICE='{}' != DEPENDENCIES.tsv lines='{}'", name, notice_count, tsv_lc);
            failures += 1;
        }
    }
    for (file, expected) in [("fixture-crate-a-1.2.3.txt", fixture_dir.join("crate-a").join("LICENSE")),
                             ("fixture-crate-b-4.5.6.txt", fixture_dir.join("crate-b").join("LICENSE-MIT"))] {
        let out_file = existing_out.join("THIRD_PARTY_LICENSES").join(file);
        if out_file.is_file() {
            let a = fs::read(&out_file).unwrap_or_default();
            let b = fs::read(&expected).unwrap_or_default();
            if a == b { println!("PASS case4 license text: {} matches fixture", file); } else { println!("FAIL case4 license text: {} missing or differs", file); failures += 1; }
        } else { println!("FAIL case4 license text: {} missing or differs", file); failures += 1; }
    }
    if !existing_out.join("THIRD_PARTY_LICENSES").join("stale.txt").exists() {
        println!("PASS case4: stale.txt removed");
    } else {
        println!("FAIL case4: stale.txt still present");
        failures += 1;
    }

    // Case5 missing license
    let missing_license_out = work.join("out-missing-license");
    {
        let envs = [("DUMMY_FIXTURE_DIR", dummy_fixture_dir.as_str()), ("PATH", dummy_path.as_str()), ("DUMMY_METADATA_MISSING_LICENSE", "1")];
        let (ok, _, _) = sh(&script_str, &[&missing_license_out.to_string_lossy()], &envs, None, &log_path);
        if ok { println!("FAIL case5 missing license file: expected failure but succeeded"); let _ = fs::read_to_string(&log_path).map(|s| eprintln!("{}", s)); failures += 1; } else { println!("PASS case5 missing license file"); }
    }
    {
        let dir = &missing_license_out;
        let name = "case5 artifacts";
        for a in &artifacts {
            if dir.join(a).exists() { println!("FAIL {}: {} unexpectedly generated", name, a); failures += 1; } else { println!("PASS {}: {} not generated", name, a); }
        }
    }

    // Case6 preserved
    let preserved_out = work.join("out-preserved");
    let preserved_snapshot = work.join("out-preserved-snapshot");
    {
        let envs = [("DUMMY_FIXTURE_DIR", dummy_fixture_dir.as_str()), ("PATH", dummy_path.as_str())];
        let (ok, _, _) = sh(&script_str, &[&preserved_out.to_string_lossy()], &envs, None, &log_path);
        if ok { println!("PASS case6 prepare baseline"); } else { println!("FAIL case6 prepare baseline: expected success but failed"); let _ = fs::read_to_string(&log_path).map(|s| eprintln!("{}", s)); failures += 1; }
    }
    // cp -a snapshot
    {
        let _ = fs::remove_dir_all(&preserved_snapshot);
        // recursive copy
        fn copy_dir_all(src: &Path, dst: &Path) {
            fs::create_dir_all(dst).unwrap();
            for entry in fs::read_dir(src).unwrap() {
                let entry = entry.unwrap();
                let ty = entry.file_type().unwrap();
                let src_path = entry.path();
                let dst_path = dst.join(entry.file_name());
                if ty.is_dir() {
                    copy_dir_all(&src_path, &dst_path);
                } else {
                    fs::copy(&src_path, &dst_path).unwrap();
                }
            }
        }
        copy_dir_all(&preserved_out, &preserved_snapshot);
    }
    {
        let envs = [("DUMMY_FIXTURE_DIR", dummy_fixture_dir.as_str()), ("PATH", dummy_path.as_str()), ("DUMMY_METADATA_MISSING_LICENSE", "1")];
        let (ok, _, _) = sh(&script_str, &[&preserved_out.to_string_lossy()], &envs, None, &log_path);
        if ok { println!("FAIL case6 missing license preserves existing: expected failure but succeeded"); let _ = fs::read_to_string(&log_path).map(|s| eprintln!("{}", s)); failures += 1; } else { println!("PASS case6 missing license preserves existing"); }
    }
    // diff -r -q
    {
        let out = Command::new("diff").args(["-r", "-q", &preserved_snapshot.to_string_lossy(), &preserved_out.to_string_lossy()]).output();
        if let Ok(o) = out {
            if o.status.success() { println!("PASS case6: existing artifact tree unchanged"); } else { println!("FAIL case6: existing artifact tree changed"); let _ = fs::read_to_string(&log_path); eprintln!("{}", String::from_utf8_lossy(&o.stdout)); eprintln!("{}", String::from_utf8_lossy(&o.stderr)); failures += 1; }
        } else { println!("FAIL case6: diff failed"); failures += 1; }
    }
    for artifact in ["LICENSE", "DEPENDENCIES.tsv", "NOTICE"] {
        let a = fs::read(preserved_snapshot.join(artifact)).unwrap_or_default();
        let b = fs::read(preserved_out.join(artifact)).unwrap_or_default();
        if a == b { println!("PASS case6: {} unchanged", artifact); } else { println!("FAIL case6: {} missing or changed", artifact); failures += 1; }
    }
    // THIRD_PARTY_LICENSES/*.txt
    if let Ok(rd) = fs::read_dir(preserved_snapshot.join("THIRD_PARTY_LICENSES")) {
        for entry in rd.flatten() {
            let name = entry.file_name();
            let s = entry.path();
            let rel = s.strip_prefix(&preserved_snapshot).unwrap();
            let cur = preserved_out.join(rel);
            if cur.is_file() {
                let a = fs::read(&s).unwrap_or_default();
                let b = fs::read(&cur).unwrap_or_default();
                if a == b { println!("PASS case6: {} unchanged", rel.to_string_lossy()); } else { println!("FAIL case6: {} missing or changed", rel.to_string_lossy()); failures += 1; }
            } else {
                println!("FAIL case6: {} missing or changed", rel.to_string_lossy());
                failures += 1;
            }
        }
    }
    // entry count
    fn count_entries(root: &Path) -> usize {
        let mut count = 0;
        // find root -mindepth 1
        fn walk(dir: &Path, root: &Path, count: &mut usize) {
            if let Ok(rd) = fs::read_dir(dir) {
                for e in rd.flatten() {
                    *count += 1;
                    let p = e.path();
                    if p.is_dir() { walk(&p, root, count); }
                }
            }
        }
        if root.exists() { walk(root, root, &mut count); }
        count
    }
    let sc = count_entries(&preserved_snapshot);
    let cc = count_entries(&preserved_out);
    if sc == cc { println!("PASS case6: no extra entries (snapshot={}, current={})", sc, cc); } else { println!("FAIL case6: entry count changed (snapshot={}, current={})", sc, cc); failures += 1; }
    // .tmp.* leftovers
    {
        // find work -type d name .tmp.* or *.tmp.*
        let mut found = false;
        fn find_tmp(dir: &Path, found: &mut bool) {
            if let Ok(rd) = fs::read_dir(dir) {
                for e in rd.flatten() {
                    let p = e.path();
                    if p.is_dir() {
                        let name = e.file_name();
                        let ns = name.to_string_lossy();
                        if ns.starts_with(".tmp.") || ns.contains(".tmp.") { *found = true; }
                        find_tmp(&p, found);
                    }
                }
            }
        }
        find_tmp(&work, &mut found);
        if !found { println!("PASS case6: no .tmp.* directories left"); } else { println!("FAIL case6: leftover .tmp.* directories"); failures += 1; }
    }

    // Case7 permissions
    let perm_out = work.join("out-perms");
    let exec_source = fixture_dir.join("crate-a").join("LICENSE");
    // chmod 755 exec_source
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&exec_source).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&exec_source, perms).unwrap();
    }
    {
        let envs = [("DUMMY_FIXTURE_DIR", dummy_fixture_dir.as_str()), ("PATH", dummy_path.as_str())];
        let (ok, _, _) = sh(&script_str, &[&perm_out.to_string_lossy()], &envs, None, &log_path);
        if ok { println!("PASS case7 generate"); } else { println!("FAIL case7 generate: expected success but failed"); let _ = fs::read_to_string(&log_path).map(|s| eprintln!("{}", s)); failures += 1; }
    }
    // assert_public_permissions
    {
        let dir = &perm_out;
        let name = "case7 permissions";
        // out_dir mode 755
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir).unwrap().permissions().mode() & 0o777;
            if mode == 0o755 { println!("PASS {}: out_dir mode 755", name); } else { println!("FAIL {}: out_dir mode {:o} (expected 755)", name, mode); failures += 1; }
            for p in [dir.join("LICENSE"), dir.join("NOTICE"), dir.join("DEPENDENCIES.tsv")] {
                let m = fs::metadata(&p).unwrap().permissions().mode() & 0o777;
                if m == 0o644 { println!("PASS {}: {} mode 644", name, p.file_name().unwrap().to_string_lossy()); } else { println!("FAIL {}: {} mode {:o} (expected 644)", name, p.file_name().unwrap().to_string_lossy(), m); failures += 1; }
            }
            let tpl = dir.join("THIRD_PARTY_LICENSES");
            let m = fs::metadata(&tpl).unwrap().permissions().mode() & 0o777;
            if m == 0o755 { println!("PASS {}: THIRD_PARTY_LICENSES dir mode 755", name); } else { println!("FAIL {}: THIRD_PARTY_LICENSES dir mode {:o} (expected 755)", name, m); failures += 1; }
            // find txt files
            let mut txt_count = 0;
            if let Ok(rd) = fs::read_dir(&tpl) {
                for e in rd.flatten() {
                    let p = e.path();
                    if p.is_file() && p.extension().map(|x| x == "txt").unwrap_or(false) {
                        txt_count += 1;
                        let m = fs::metadata(&p).unwrap().permissions().mode() & 0o777;
                        if m == 0o644 { println!("PASS {}: {} mode 644", name, p.file_name().unwrap().to_string_lossy()); } else { println!("FAIL {}: {} mode {:o} (expected 644)", name, p.file_name().unwrap().to_string_lossy(), m); failures += 1; }
                    }
                }
            }
            if txt_count > 0 { println!("PASS {}: checked {} third-party license text(s)", name, txt_count); } else { println!("FAIL {}: no third-party license text generated", name); failures += 1; }
        }
    }
    let perm_txt = perm_out.join("THIRD_PARTY_LICENSES").join("fixture-crate-a-1.2.3.txt");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let pm = fs::metadata(&perm_txt).unwrap().permissions().mode() & 0o777;
        if pm == 0o644 { println!("PASS case7: executable-source license normalized to 644"); } else { println!("FAIL case7: executable-source license mode {:o} (expected 644)", pm); failures += 1; }
    }

    // Case8-12 repo copy
    let repo_copy = work.join("repo-copy");
    fs::create_dir_all(repo_copy.join("scripts")).expect("d");
    let copy_script = repo_copy.join("scripts").join("prepare-distribution-bin");
    fs::copy(&script, &copy_script).expect("copy script");
    fs::copy(repo_root.join("LICENSE"), repo_copy.join("LICENSE")).expect("copy license");
    let copy_script_str = copy_script.to_string_lossy().to_string();

    // Case8
    {
        let out1 = repo_copy.join("dist").join("..").join("escape"); // not used; use string
        // expect failure with arg dist/../escape
        let arg = format!("{}/dist/../escape", repo_copy.to_string_lossy());
        let envs = [("PATH", dummy_path.as_str())];
        let (ok, _, _) = sh(&copy_script_str, &[&arg], &envs, None, &log_path);
        if ok { println!("FAIL case8 dotdot suffix rejected: expected failure but succeeded"); failures += 1; } else { println!("PASS case8 dotdot suffix rejected"); }
        let arg2 = "../escape".to_string();
        let (ok, _, _) = sh(&copy_script_str, &[&arg2], &envs, None, &log_path);
        // cwd should be? original runs from wherever; relative ../escape resolves against cwd. Run with cwd repo_copy? bash script resolves repo_root from script, out_dir relative to cwd. Original test runs bash "$copy_script" "../escape" from current cwd (probably repo? Actually test script cwd is original cwd when running tests, not repo_copy). Hmm.
        // To match, run with cwd = work? Let's just run; if fails expected. 
        if ok { println!("FAIL case8 dotdot prefix rejected: expected failure but succeeded"); failures += 1; } else { println!("PASS case8 dotdot prefix rejected"); }
    }
    // check no escape created
    if work.join("escape").exists() || repo_copy.join("escape").exists() || repo_copy.join("dist").exists() {
        println!("FAIL case8: path escaped via '..'");
        failures += 1;
    } else {
        println!("PASS case8: '..' component refused");
    }

    // Case9
    {
        let envs = [("PATH", dummy_path.as_str())];
        let (ok, _, _) = sh(&copy_script_str, &[&repo_copy.to_string_lossy()], &envs, None, &log_path);
        if ok { println!("FAIL case9 repo_root rejected: expected failure but succeeded"); failures += 1; } else { println!("PASS case9 repo_root rejected"); }
        let (ok, _, _) = sh(&copy_script_str, &[&work.to_string_lossy()], &envs, None, &log_path);
        if ok { println!("FAIL case9 ancestor rejected: expected failure but succeeded"); failures += 1; } else { println!("PASS case9 ancestor rejected"); }
    }
    if !repo_copy.join("LICENSE").exists() {
        println!("FAIL case9: repo_root copy was disturbed");
        failures += 1;
    } else {
        println!("PASS case9: repo_root / ancestor refused and copy intact");
    }

    // Case10: no tools
    let no_tools_bin = work.join("no-tools-bin");
    fs::create_dir_all(&no_tools_bin).expect("d");
    let dirname_path = {
        let (ok, out, _) = sh("sh", &["-c", "command -v dirname"], &[], None, &log_path);
        if ok { out.trim().to_string() } else { "/usr/bin/dirname".to_string() }
    };
    // symlink
    let _ = fs::remove_file(no_tools_bin.join("dirname"));
    std::os::unix::fs::symlink(&dirname_path, no_tools_bin.join("dirname")).ok();
    let out_no_jq = work.join("out-no-jq");
    let no_tools_path = no_tools_bin.to_string_lossy().to_string();
    {
        let (ok, _, _) = sh(&copy_script_str, &[&out_no_jq.to_string_lossy()], &[("PATH", no_tools_path.as_str())], None, &log_path);
        // original uses env PATH=... /bin/bash script out
        if ok { println!("FAIL case10 jq not found: expected failure but succeeded"); failures += 1; } else { println!("PASS case10 jq not found"); }
    }
    let no_cargo_bin = work.join("no-cargo-bin");
    fs::create_dir_all(&no_cargo_bin).expect("d");
    let _ = fs::remove_file(no_cargo_bin.join("dirname"));
    std::os::unix::fs::symlink(&dirname_path, no_cargo_bin.join("dirname")).ok();
    let jq_path = {
        let (ok, out, _) = sh("sh", &["-c", "command -v jq"], &[], None, &log_path);
        if ok { out.trim().to_string() } else { "/usr/bin/jq".to_string() }
    };
    let _ = fs::remove_file(no_cargo_bin.join("jq"));
    std::os::unix::fs::symlink(&jq_path, no_cargo_bin.join("jq")).ok();
    let out_no_cargo = work.join("out-no-cargo");
    let no_cargo_path = no_cargo_bin.to_string_lossy().to_string();
    {
        let (ok, _, _) = sh(&copy_script_str, &[&out_no_cargo.to_string_lossy()], &[("PATH", no_cargo_path.as_str())], None, &log_path);
        if ok { println!("FAIL case10 cargo not found: expected failure but succeeded"); failures += 1; } else { println!("PASS case10 cargo not found"); }
    }
    if !out_no_jq.exists() && !out_no_cargo.exists() {
        println!("PASS case10: no artifact created without required tools");
    } else {
        println!("FAIL case10: artifact created without required tools");
        failures += 1;
    }

    // Case11 signal
    let signal_bin = work.join("signal-bin");
    fs::create_dir_all(&signal_bin).expect("d");
    // copy cargo dummy to cargo-real
    fs::copy(bin_dir.join("cargo"), signal_bin.join("cargo-real")).expect("copy");
    let signal_cargo = r#"#!/usr/bin/env bash
set -euo pipefail
if [[ "${2:-}" == "list" && -n "${SIGNAL_NAME:-}" ]]; then
	kill -"${SIGNAL_NAME}" "$PPID"
fi
exec "${DUMMY_CARGO_REAL}" "$@"
"#;
    fs::write(signal_bin.join("cargo"), signal_cargo).expect("w");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(signal_bin.join("cargo")).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(signal_bin.join("cargo"), perms).unwrap();
    }
    let signal_out = repo_copy.join("out-signal");
    fs::create_dir_all(&signal_out).expect("d");
    fs::write(signal_out.join("marker"), "KEEP ME\n").expect("w");
    let signal_snapshot = work.join("signal-snapshot");
    // cp -a
    {
        fn copy_dir_all(src: &Path, dst: &Path) {
            let _ = fs::remove_dir_all(dst);
            fs::create_dir_all(dst).unwrap();
            for entry in fs::read_dir(src).unwrap() {
                let entry = entry.unwrap();
                let ty = entry.file_type().unwrap();
                let src_path = entry.path();
                let dst_path = dst.join(entry.file_name());
                if ty.is_dir() {
                    copy_dir_all(&src_path, &dst_path);
                } else {
                    fs::copy(&src_path, &dst_path).unwrap();
                }
            }
        }
        copy_dir_all(&signal_out, &signal_snapshot);
    }
    let signal_bin_str = signal_bin.to_string_lossy().to_string();
    let cargo_real_str = signal_bin.join("cargo-real").to_string_lossy().to_string();
    for signal_name in ["INT", "TERM"] {
        let envs = [
            ("PATH", format!("{}:{}", signal_bin_str, dummy_path).as_str()),
            ("DUMMY_CARGO_REAL", cargo_real_str.as_str()),
            ("SIGNAL_NAME", signal_name),
            ("DUMMY_FIXTURE_DIR", dummy_fixture_dir.as_str()),
        ];
        // need env lifetime; build vec of owned strings? sh takes &[(&str,&str)]. Use static-ish via temporary variables.
        let path_env = format!("{}:{}", signal_bin_str, dummy_path);
        let envs = [("PATH", path_env.as_str()), ("DUMMY_CARGO_REAL", cargo_real_str.as_str()), ("SIGNAL_NAME", signal_name), ("DUMMY_FIXTURE_DIR", dummy_fixture_dir.as_str())];
        let (ok, _, _) = sh(&copy_script_str, &[&signal_out.to_string_lossy()], &envs, None, &log_path);
        if ok { println!("FAIL case11 {} triggers rollback: expected failure but succeeded", signal_name); failures += 1; } else { println!("PASS case11 {} triggers rollback", signal_name); }
        // diff snapshot
        let out = Command::new("diff").args(["-r", "-q", &signal_snapshot.to_string_lossy(), &signal_out.to_string_lossy()]).output();
        if let Ok(o) = out {
            if o.status.success() { println!("PASS case11 {}: existing artifact preserved by rollback", signal_name); } else { println!("FAIL case11 {}: existing artifact changed", signal_name); let _ = fs::read_to_string(&log_path); eprintln!("{}", String::from_utf8_lossy(&o.stdout)); eprintln!("{}", String::from_utf8_lossy(&o.stderr)); failures += 1; }
        } else { println!("FAIL case11 {}: diff failed", signal_name); failures += 1; }
    }
    // no .tmp.* leftovers
    {
        let mut found = false;
        fn find_tmp(dir: &Path, found: &mut bool) {
            if let Ok(rd) = fs::read_dir(dir) {
                for e in rd.flatten() {
                    let p = e.path();
                    if p.is_dir() {
                        let ns = e.file_name().to_string_lossy().to_string();
                        if ns.starts_with(".tmp.") || ns.contains(".tmp.") { *found = true; }
                        find_tmp(&p, found);
                    }
                }
            }
        }
        find_tmp(&work, &mut found);
        if !found { println!("PASS case11: no .tmp.* leftovers"); } else { println!("FAIL case11: .tmp.* leftover"); failures += 1; }
    }

    // Case12 rm failure
    let rm_fail_bin = work.join("rm-fail-bin");
    fs::create_dir_all(&rm_fail_bin).expect("d");
    let rm_wrapper = r#"#!/usr/bin/env bash
for arg in "$@"; do
	if [[ "$arg" == *.old.* ]]; then
		echo "simulated old artifact deletion failure" >&2
		exit 14
	fi
done
exec /bin/rm "$@"
"#;
    fs::write(rm_fail_bin.join("rm"), rm_wrapper).expect("w");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(rm_fail_bin.join("rm")).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(rm_fail_bin.join("rm"), perms).unwrap();
    }
    let delete_fail_out = repo_copy.join("out-delete-fail");
    fs::create_dir_all(&delete_fail_out).expect("d");
    fs::write(delete_fail_out.join("marker"), "OLD MARKER\n").expect("w");
    let rm_fail_path = rm_fail_bin.to_string_lossy().to_string();
    let delete_path_env = format!("{}:{}", rm_fail_path, dummy_path);
    {
        let envs = [("PATH", delete_path_env.as_str()), ("DUMMY_FIXTURE_DIR", dummy_fixture_dir.as_str())];
        let (ok, _, _) = sh(&copy_script_str, &[&delete_fail_out.to_string_lossy()], &envs, None, &log_path);
        if ok { println!("FAIL case12 old artifact deletion failure: expected failure but succeeded"); failures += 1; } else { println!("PASS case12 old artifact deletion failure"); }
    }
    let marker = fs::read_to_string(delete_fail_out.join("marker")).unwrap_or_default();
    if delete_fail_out.join("marker").exists() && marker.trim() == "OLD MARKER" {
        println!("PASS case12: old artifact restored after deletion failure");
    } else {
        println!("FAIL case12: old artifact not restored");
        failures += 1;
    }
    // compgen -G "${delete_fail_out}.old.*" ; check no stashed dir
    {
        let pattern = format!("{}{}", delete_fail_out.to_string_lossy(), ".old.*");
        // glob manually: read parent dir entries starting with out-delete-fail.old.
        let parent = delete_fail_out.parent().unwrap();
        let base = delete_fail_out.file_name().unwrap().to_string_lossy().to_string();
        let prefix = format!("{}.old.", base);
        let mut found = false;
        if let Ok(rd) = fs::read_dir(parent) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if name.starts_with(&prefix) { found = true; }
            }
        }
        if found {
            println!("FAIL case12: stashed directory left behind");
            failures += 1;
        } else {
            println!("PASS case12: stashed directory not left behind");
        }
    }

    // Case13 zero deps
    let empty_out = repo_copy.join("out-empty-metadata");
    {
        let envs = [("DUMMY_FIXTURE_DIR", dummy_fixture_dir.as_str()), ("PATH", dummy_path.as_str()), ("DUMMY_METADATA_EMPTY", "1")];
        let (ok, _, _) = sh(&script_str, &[&empty_out.to_string_lossy()], &envs, None, &log_path);
        if ok { println!("FAIL case13 zero dependency metadata: expected failure but succeeded"); let _ = fs::read_to_string(&log_path).map(|s| eprintln!("{}", s)); failures += 1; } else { println!("PASS case13 zero dependency metadata"); }
    }
    {
        let dir = &empty_out;
        let name = "case13 artifacts";
        for a in &artifacts {
            if dir.join(a).exists() { println!("FAIL {}: {} unexpectedly generated", name, a); failures += 1; } else { println!("PASS {}: {} not generated", name, a); }
        }
    }

    // Final
    if failures > 0 {
        eprintln!("prepare-distribution tests FAILED ({})", failures);
        // cleanup
        let _ = fs::remove_dir_all(&work);
        exit(1);
    }
    println!("prepare-distribution tests OK");
    let _ = fs::remove_dir_all(&work);
    exit(0);
}
