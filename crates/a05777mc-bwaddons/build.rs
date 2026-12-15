fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // Allow multiple `declare_plugin!` C-ABI definitions (`a05777mc_plugin_api_version`,
    // `a05777mc_plugin_abi_fingerprint`, `a05777mc_create_plugin`, `a05777mc_destroy_plugin`)
    // only when test binaries statically link both `a05777mc-bedwars` and `a05777mc-bwaddons`.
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
