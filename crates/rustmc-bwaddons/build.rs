fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // Allow multiple `declare_plugin!` C-ABI definitions (`rustmc_plugin_api_version`,
    // `rustmc_plugin_abi_fingerprint`, `rustmc_create_plugin`, `rustmc_destroy_plugin`)
    // only when test binaries statically link both `rustmc-bedwars` and `rustmc-bwaddons`.
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if matches!(
        target_os.as_str(),
        "linux" | "freebsd" | "netbsd" | "openbsd" | "dragonfly" | "android"
    ) {
        println!("cargo:rustc-link-arg-tests=-Wl,--allow-multiple-definition");
    } else if target_os == "windows" {
        let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
        if target_env == "msvc" {
            println!("cargo:rustc-link-arg-tests=/FORCE:MULTIPLE");
        } else {
            println!("cargo:rustc-link-arg-tests=-Wl,--allow-multiple-definition");
        }
    }
}
