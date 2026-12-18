use std::collections::BTreeSet;
use std::env;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::PathBuf;

fn main() {
    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR must be set"));
    let psl_path = manifest_dir.join("../../../shared/data/public_suffix_list.txt");
    println!("cargo:rerun-if-changed={}", psl_path.display());

    let raw = fs::read_to_string(&psl_path).unwrap_or_else(|err| {
        panic!("failed to read PSL file at {}: {err}", psl_path.display());
    });

    let mut exact = BTreeSet::new();
    let mut wildcards = BTreeSet::new();
    let mut exceptions = BTreeSet::new();

    for raw_line in raw.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with("//") {
            continue;
        }

        enum Target {
            Exact,
            Wildcard,
            Exception,
        }

        let (target, rule) = if let Some(rest) = line.strip_prefix('!') {
            (Target::Exception, rest)
        } else if let Some(rest) = line.strip_prefix("*.") {
            (Target::Wildcard, rest)
        } else if !line.contains('.') {
            // The PSL default rule already handles ordinary one-label TLDs.
            continue;
        } else {
            (Target::Exact, line)
        };

        let normalized = if is_clean_lowercase_ascii_host(rule) {
            Some(rule.to_owned())
        } else {
            normalize_psl_host(rule)
        };

        if let Some(entry) = normalized {
            match target {
                Target::Exact => {
                    exact.insert(entry);
                }
                Target::Wildcard => {
                    wildcards.insert(entry);
                }
                Target::Exception => {
                    exceptions.insert(entry);
                }
            }
        }
    }

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR must be set"));
    let out_path = out_dir.join("psl_data.rs");
    let file = File::create(&out_path).unwrap_or_else(|err| {
        panic!("failed to create {}: {err}", out_path.display());
    });
    let mut writer = BufWriter::new(file);

    write_slice(&mut writer, "PSL_EXACT", &exact);
    write_slice(&mut writer, "PSL_WILDCARDS", &wildcards);
    write_slice(&mut writer, "PSL_EXCEPTIONS", &exceptions);
    writer.flush().expect("failed to flush psl_data.rs");
}

fn write_slice(writer: &mut BufWriter<File>, name: &str, items: &BTreeSet<String>) {
    writeln!(writer, "pub static {name}: &[&str] = &[").expect("write slice header");
    for item in items {
        writeln!(writer, "    {item:?},").expect("write slice entry");
    }
    writeln!(writer, "];").expect("write slice footer");
}

fn is_clean_lowercase_ascii_host(host: &str) -> bool {
    let bytes = host.as_bytes();
    if bytes.is_empty() || bytes.len() > 253 {
        return false;
    }

    let mut label_len = 0usize;
    let mut has_letter = false;
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'.' {
            if label_len == 0 || label_len > 63 || bytes[idx - 1] == b'-' {
                return false;
            }
            label_len = 0;
            continue;
        }
        if b.is_ascii_lowercase() {
            has_letter = true;
        } else if b == b'-' {
            if label_len == 0 {
                return false;
            }
        } else if !b.is_ascii_digit() {
            return false;
        }
        label_len += 1;
    }

    has_letter && label_len > 0 && label_len <= 63 && bytes[bytes.len() - 1] != b'-'
}

fn normalize_psl_host(value: &str) -> Option<String> {
    let trimmed = value.trim().trim_end_matches('.');
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    let ascii = idna::domain_to_ascii(trimmed).ok()?;
    let cleaned = ascii.trim_end_matches('.').to_ascii_lowercase();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}
