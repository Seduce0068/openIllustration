#!/usr/bin/env rust-script
#![forbid(unsafe_code)]

use std::env;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::process::{exit, Command};

fn fail(msg: &str) -> ! {
    eprintln!("{}", msg);
    exit(1)
}

fn main() {
    let env_file = env::var("BACKUP_ENV_FILE")
        .unwrap_or_else(|_| "/etc/openillustration/backup.env".to_string());

    let sym_meta = match fs::symlink_metadata(&env_file) {
        Ok(m) => m,
        Err(_) => fail(&format!(
            "Backup env file must be a regular non-symlink file: {}",
            env_file
        )),
    };
    if sym_meta.file_type().is_symlink() {
        fail(&format!(
            "Backup env file must be a regular non-symlink file: {}",
            env_file
        ));
    }
    let meta = match fs::metadata(&env_file) {
        Ok(m) => m,
        Err(_) => fail(&format!(
            "Backup env file is not accessible: {}",
            env_file
        )),
    };
    if !meta.is_file() {
        fail(&format!(
            "Backup env file must be a regular non-symlink file: {}",
            env_file
        ));
    }

    let euid = match Command::new("id").arg("-u").output() {
        Ok(o) if o.status.success() => {
            let s = String::from_utf8_lossy(&o.stdout);
            match s.trim().parse::<u32>() {
                Ok(v) => v,
                Err(_) => fail("Failed to determine current uid"),
            }
        }
        _ => fail("Failed to determine current uid"),
    };

    let owner = meta.uid();
    if owner != euid && owner != 0 {
        fail(&format!(
            "Backup env file has an unexpected owner (uid={}): {}",
            owner, env_file
        ));
    }

    let mode = meta.mode() & 0o777;
    match mode {
        0o600 | 0o400 => {}
        0 => {
            if euid != 0 {
                fail(&format!(
                    "Backup env file must be mode 600 or 400: {}",
                    env_file
                ));
            }
        }
        _ => {
            fail(&format!(
                "Backup env file must be mode 600 or 400: {}",
                env_file
            ));
        }
    }

    let file = match File::open(&env_file) {
        Ok(f) => f,
        Err(_) => fail(&format!(
            "Backup env file is not readable: {}",
            env_file
        )),
    };

    let reader = BufReader::new(file);

    const ALLOWED: &[&str] = &[
        "DATABASE_URL",
        "DATABASE_TOKEN",
        "BACKUP_DIR",
        "BACKUP_PREFIX",
        "BACKUP_GPG_RECIPIENT",
        "RETENTION_DAYS",
        "MIN_KEEP",
        "ALLOW_UNENCRYPTED_BACKUP",
        "OFFSITE_COPY_CMD",
        "OFFSITE_DEST",
        "ALERT_CMD",
        "AUDIT_EXPECT_ROOT",
        "BIN_DIR",
        "GPG_BIN",
        "FIND_BIN",
    ];

    let mut line_number: usize = 0;
    for line_res in reader.lines() {
        let line = match line_res {
            Ok(l) => l,
            Err(_) => fail(&format!(
                "Backup env file is not readable: {}",
                env_file
            )),
        };
        line_number += 1;
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = match line.split_once('=') {
            Some(pair) => pair,
            None => fail(&format!(
                "Invalid line #{} in backup env file (expected KEY=VALUE)",
                line_number
            )),
        };

        let mut valid_key = true;
        let mut chars = key.chars();
        match chars.next() {
            Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
            _ => valid_key = false,
        }
        if valid_key {
            for c in chars {
                if !(c.is_ascii_alphanumeric() || c == '_') {
                    valid_key = false;
                    break;
                }
            }
        }
        if !valid_key || key.is_empty() {
            fail(&format!(
                "Invalid key #{} in backup env file",
                line_number
            ));
        }
        if !ALLOWED.contains(&key) {
            fail(&format!(
                "Disallowed key #{} in backup env file",
                line_number
            ));
        }
        env::set_var(key, value);
    }

    let err = Command::new("/opt/openIllustration/target/release/backup-rotate").exec();
    eprintln!("Failed to execute backup-rotate: {}", err);
    exit(1);
}
