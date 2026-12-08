use std::path::Path;

fn hash_dir_rs(dir: &Path, hash: &mut u64) {
    println!("cargo:rerun-if-changed={}", dir.display());
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = read_dir.filter_map(Result::ok).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            hash_dir_rs(&path, hash);
        } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
            println!("cargo:rerun-if-changed={}", path.display());
            if let Ok(bytes) = std::fs::read(&path) {
                for &b in path.to_string_lossy().as_bytes() {
                    *hash ^= u64::from(b);
                    *hash = hash.wrapping_mul(0x1000_0000_01b3);
                }
                for &b in &bytes {
                    *hash ^= u64::from(b);
                    *hash = hash.wrapping_mul(0x1000_0000_01b3);
                }
            }
        }
    }
}

fn fnv1a_str(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in s.as_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x1000_0000_01b3);
    }
    h
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-env-changed=RUSTC");
    println!("cargo:rerun-if-env-changed=PROFILE");
    println!("cargo:rerun-if-env-changed=TARGET");
    println!("cargo:rerun-if-env-changed=OPT_LEVEL");
    println!("cargo:rerun-if-env-changed=DEBUG");
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");
    println!("cargo:rerun-if-env-changed=CARGO_ENCODED_RUSTFLAGS");
    println!("cargo:rerun-if-env-changed=CARGO_CFG_PANIC");
    println!("cargo:rerun-if-env-changed=CARGO_CFG_DEBUG_ASSERTIONS");

    let pkg_version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "unknown".to_string());
    let target = std::env::var("TARGET").unwrap_or_else(|_| "unknown".to_string());
    let profile = std::env::var("PROFILE").unwrap_or_else(|_| "unknown".to_string());
    let opt_level = std::env::var("OPT_LEVEL").unwrap_or_else(|_| "unknown".to_string());
    let debug = std::env::var("DEBUG").unwrap_or_else(|_| "unknown".to_string());
    let panic_mode = std::env::var("CARGO_CFG_PANIC").unwrap_or_else(|_| "unwind".to_string());
    let debug_assertions = if std::env::var_os("CARGO_CFG_DEBUG_ASSERTIONS").is_some() {
        "da1"
    } else {
        "da0"
    };
    let rustflags = std::env::var("CARGO_ENCODED_RUSTFLAGS").unwrap_or_default();
    let rustflags_hash = fnv1a_str(&rustflags);

    let mut abi_src_hash: u64 = 0xcbf2_9ce4_8422_2325;
    hash_dir_rs(Path::new("src"), &mut abi_src_hash);
    let types_src = Path::new("../rustmc-types/src");
    if types_src.is_dir() {
        hash_dir_rs(types_src, &mut abi_src_hash);
    }

    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let output = std::process::Command::new(&rustc)
        .arg("--version")
        .output()
        .unwrap_or_else(|e| panic!("failed to invoke `{rustc} --version`: {e}"));
    assert!(
        output.status.success(),
        "`{rustc} --version` failed with status {}",
        output.status
    );
    let rustc_version = String::from_utf8(output.stdout)
        .expect("`rustc --version` output must be valid UTF-8")
        .trim()
        .to_owned();

    let fingerprint = format!(
        "{pkg_version}|{target}|{profile}|opt={opt_level}|dbg={debug}|panic={panic_mode}|{debug_assertions}|rf={rustflags_hash:016x}|abi={abi_src_hash:016x}|{rustc_version}"
    );
    println!("cargo:rustc-env=RUSTMC_ABI_FINGERPRINT={fingerprint}");
}
