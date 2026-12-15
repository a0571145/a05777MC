use std::path::{Path, PathBuf};

const FNV1A_64_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV1A_64_PRIME: u64 = 0x1000_0000_01b3;

const FNV1A_128_OFFSET: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
const FNV1A_128_PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;

fn fnv1a_64_bytes(bytes: &[u8]) -> u64 {
    let mut h = FNV1A_64_OFFSET;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(FNV1A_64_PRIME);
    }
    h
}

fn hash_update_128(hash: &mut u128, bytes: &[u8]) {
    for &b in bytes {
        *hash ^= u128::from(b);
        *hash = hash.wrapping_mul(FNV1A_128_PRIME);
    }
}

fn hash_required_file(path: &Path, logical_path: &str, hash: &mut u128) {
    assert!(
        path.is_file(),
        "required ABI fingerprint file is missing or not a file: {} (logical: {logical_path})",
        path.display()
    );
    println!("cargo:rerun-if-changed={}", path.display());
    let bytes = std::fs::read(path).unwrap_or_else(|e| {
        panic!(
            "failed to read required ABI fingerprint file {} (logical: {logical_path}): {e}",
            path.display()
        )
    });
    hash_update_128(hash, b"FILE\0");
    hash_update_128(hash, logical_path.as_bytes());
    hash_update_128(hash, b"\0");
    hash_update_128(hash, &(bytes.len() as u64).to_le_bytes());
    hash_update_128(hash, &bytes);
    hash_update_128(hash, b"\0");
}

fn hash_required_dir_rs(dir: &Path, logical_prefix: &str, hash: &mut u128) -> usize {
    assert!(
        dir.is_dir(),
        "required ABI fingerprint directory is missing or not a directory: {} (logical: {logical_prefix})",
        dir.display()
    );
    println!("cargo:rerun-if-changed={}", dir.display());

    let read_dir = std::fs::read_dir(dir).unwrap_or_else(|e| {
        panic!(
            "failed to read required ABI fingerprint directory {} (logical: {logical_prefix}): {e}",
            dir.display()
        )
    });

    let mut entries = Vec::new();
    for entry_res in read_dir {
        let entry = entry_res.unwrap_or_else(|e| {
            panic!(
                "failed to read directory entry in {} (logical: {logical_prefix}): {e}",
                dir.display()
            )
        });
        entries.push(entry);
    }

    // Sort deterministically by UTF-8/lossy file name for cross-platform reproducibility.
    entries.sort_by_key(|e| e.file_name().to_string_lossy().into_owned());

    let mut rs_count = 0usize;
    for entry in entries {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let logical_path = format!("{logical_prefix}/{name}");
        let meta = std::fs::metadata(&path).unwrap_or_else(|e| {
            panic!(
                "failed to stat ABI fingerprint path {} (logical: {logical_path}): {e}",
                path.display()
            )
        });
        if meta.is_dir() {
            rs_count += hash_required_dir_rs(&path, &logical_path, hash);
        } else if meta.is_file() && path.extension().and_then(|s| s.to_str()) == Some("rs") {
            hash_required_file(&path, &logical_path, hash);
            rs_count += 1;
        }
    }
    rs_count
}

fn hash_required_abi_crate(crate_dir: &Path, logical_name: &str, hash: &mut u128) {
    let cargo_toml = crate_dir.join("Cargo.toml");
    let build_rs = crate_dir.join("build.rs");
    let src_dir = crate_dir.join("src");
    hash_required_file(&cargo_toml, &format!("{logical_name}/Cargo.toml"), hash);
    println!("cargo:rerun-if-changed={}", build_rs.display());
    if build_rs.is_file() {
        hash_required_file(&build_rs, &format!("{logical_name}/build.rs"), hash);
    } else {
        hash_update_128(hash, b"BUILD_RS_ABSENT\0");
        hash_update_128(hash, logical_name.as_bytes());
        hash_update_128(hash, b"\0");
    }
    let rs_files = hash_required_dir_rs(&src_dir, &format!("{logical_name}/src"), hash);
    assert!(
        rs_files > 0,
        "required ABI crate directory {} contained 0 `.rs` files",
        src_dir.display()
    );
}

fn sanitize_token(raw: &str) -> String {
    raw.trim().replace(['\r', '\n', '|'], "_")
}

fn query_rustc_identity(rustc: &str) -> (String, u64) {
    if let Ok(output) = std::process::Command::new(rustc).arg("-Vv").output() {
        if output.status.success() {
            let text = String::from_utf8(output.stdout)
                .expect("`rustc -Vv` output must be valid UTF-8");
            let normalized = text.replace("\r\n", "\n");
            let trimmed = normalized.trim();
            let first_line = trimmed
                .lines()
                .next()
                .map(sanitize_token)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "unknown".to_string());
            return (first_line, fnv1a_64_bytes(trimmed.as_bytes()));
        }
    }

    let output = std::process::Command::new(rustc)
        .arg("--version")
        .output()
        .unwrap_or_else(|e| panic!("failed to invoke `{rustc} --version`: {e}"));
    assert!(
        output.status.success(),
        "`{rustc} --version` failed with status {}",
        output.status
    );
    let version = sanitize_token(
        &String::from_utf8(output.stdout)
            .expect("`rustc --version` output must be valid UTF-8"),
    );
    let hash = fnv1a_64_bytes(version.as_bytes());
    (version, hash)
}

fn main() {
    let manifest_dir = PathBuf::from(
        std::env::var_os("CARGO_MANIFEST_DIR")
            .expect("CARGO_MANIFEST_DIR must be set when running a05777mc-plugin build.rs"),
    );

    println!(
        "cargo:rerun-if-changed={}",
        manifest_dir.join("build.rs").display()
    );
    println!("cargo:rerun-if-env-changed=RUSTC");
    println!("cargo:rerun-if-env-changed=PROFILE");
    println!("cargo:rerun-if-env-changed=TARGET");
    println!("cargo:rerun-if-env-changed=OPT_LEVEL");
    println!("cargo:rerun-if-env-changed=DEBUG");
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");
    println!("cargo:rerun-if-env-changed=CARGO_ENCODED_RUSTFLAGS");
    println!("cargo:rerun-if-env-changed=CARGO_CFG_PANIC");
    println!("cargo:rerun-if-env-changed=CARGO_CFG_DEBUG_ASSERTIONS");
    println!("cargo:rerun-if-env-changed=CARGO_CFG_TARGET_ENV");
    println!("cargo:rerun-if-env-changed=CARGO_CFG_TARGET_FEATURE");

    let pkg_version = sanitize_token(
        &std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "unknown".to_string()),
    );
    let target = sanitize_token(
        &std::env::var("TARGET").unwrap_or_else(|_| "unknown".to_string()),
    );
    let target_env = sanitize_token(
        &std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_else(|_| "none".to_string()),
    );
    let target_env = if target_env.is_empty() {
        "none".to_string()
    } else {
        target_env
    };
    let target_feature_raw = std::env::var("CARGO_CFG_TARGET_FEATURE").unwrap_or_default();
    let mut features: Vec<&str> = target_feature_raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    features.sort_unstable();
    features.dedup();
    let target_feature_canonical = features.join(",");
    let target_feature_hash = fnv1a_64_bytes(target_feature_canonical.as_bytes());
    let crt_static = if features.contains(&"crt-static") {
        "cs1"
    } else {
        "cs0"
    };

    let profile = sanitize_token(
        &std::env::var("PROFILE").unwrap_or_else(|_| "unknown".to_string()),
    );
    let opt_level = sanitize_token(
        &std::env::var("OPT_LEVEL").unwrap_or_else(|_| "unknown".to_string()),
    );
    let debug = sanitize_token(
        &std::env::var("DEBUG").unwrap_or_else(|_| "unknown".to_string()),
    );
    let panic_mode = sanitize_token(
        &std::env::var("CARGO_CFG_PANIC").unwrap_or_else(|_| "unwind".to_string()),
    );
    let debug_assertions = if std::env::var_os("CARGO_CFG_DEBUG_ASSERTIONS").is_some() {
        "da1"
    } else {
        "da0"
    };
    let rustflags = std::env::var("CARGO_ENCODED_RUSTFLAGS").unwrap_or_default();
    let rustflags_hash = fnv1a_64_bytes(rustflags.as_bytes());

    let crates_dir = manifest_dir
        .parent()
        .expect("a05777mc-plugin must reside under crates/");
    let workspace_root = crates_dir
        .parent()
        .expect("crates/ must reside under the workspace root");

    let mut abi_src_hash: u128 = FNV1A_128_OFFSET;
    hash_required_file(
        &workspace_root.join("Cargo.toml"),
        "workspace/Cargo.toml",
        &mut abi_src_hash,
    );
    hash_required_abi_crate(&manifest_dir, "a05777mc-plugin", &mut abi_src_hash);
    hash_required_abi_crate(
        &crates_dir.join("a05777mc-types"),
        "a05777mc-types",
        &mut abi_src_hash,
    );
    hash_required_abi_crate(
        &crates_dir.join("a05777mc-bedwars-api"),
        "a05777mc-bedwars-api",
        &mut abi_src_hash,
    );

    let lock_path = workspace_root.join("Cargo.lock");
    println!("cargo:rerun-if-changed={}", lock_path.display());
    if lock_path.is_file() {
        hash_required_file(&lock_path, "workspace/Cargo.lock", &mut abi_src_hash);
    } else {
        hash_update_128(&mut abi_src_hash, b"LOCK_ABSENT\0");
    }

    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let (rustc_version, rustc_vv_hash) = query_rustc_identity(&rustc);

    let fingerprint = format!(
        "{pkg_version}|{target}|env={target_env}|{crt_static}|tf={target_feature_hash:016x}|{profile}|opt={opt_level}|dbg={debug}|panic={panic_mode}|{debug_assertions}|rf={rustflags_hash:016x}|abi={abi_src_hash:032x}|rvv={rustc_vv_hash:016x}|{rustc_version}"
    );
    println!("cargo:rustc-env=A05777MC_ABI_FINGERPRINT={fingerprint}");
}
