fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // Workspace plugins (`a05777mc-example-plugin`, `a05777mc-bedwars`, `a05777mc-lobby`,
    // `a05777mc-bwaddons`, `a05777mc-killtitle`, `a05777mc-owner-announcer`, `a05777mc-skins`) use
    // `crate-type = ["rlib", "cdylib"]` and export `a05777mc_plugin_api_version`,
    // `a05777mc_plugin_abi_fingerprint`, `a05777mc_create_plugin`, and `a05777mc_destroy_plugin`
    // via `declare_plugin!`. When multiple plugin crates are statically linked into server
    // binaries or tests as built-in fallback plugins, allow multiple definitions of those
    // C-ABI entrypoint symbols (they are only invoked via `dlsym` on `.cdylib` files).
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if matches!(
        target_os.as_str(),
        "linux" | "freebsd" | "netbsd" | "openbsd" | "dragonfly" | "android"
    ) {
        println!("cargo:rustc-link-arg=-Wl,--allow-multiple-definition");
    } else if target_os == "windows" {
        let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
        if target_env == "msvc" {
            println!("cargo:rustc-link-arg=/FORCE:MULTIPLE");
        } else {
            println!("cargo:rustc-link-arg=-Wl,--allow-multiple-definition");
        }
    }
}
