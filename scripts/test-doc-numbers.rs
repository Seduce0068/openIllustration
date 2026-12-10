#!/usr/bin/env rust-script
#![forbid(unsafe_code)]

use std::env;
use std::path::PathBuf;
use std::process::{Command, exit};

fn find_repo_root() -> PathBuf {
    if let Ok(v) = env::var("REPO_ROOT") {
        let p = PathBuf::from(v);
        if p.join("scripts").join("test-doc-numbers.sh").exists() {
            return p;
        }
    }
    let mut cur = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    loop {
        if cur.join("scripts").join("test-doc-numbers.sh").exists() {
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
    let script = repo_root.join("scripts").join("test-doc-numbers.sh");

    let status = Command::new("bash")
        .arg(&script)
        .current_dir(&repo_root)
        .status();

    match status {
        Ok(s) => {
            if s.success() {
                exit(0);
            } else {
                exit(s.code().unwrap_or(1));
            }
        }
        Err(e) => {
            eprintln!("failed to run test-doc-numbers.sh: {}", e);
            exit(1);
        }
    }
}

