fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // Workspace plugins (`rustmc-example-plugin`, `rustmc-bedwars`, `rustmc-lobby`,
    // `rustmc-bwaddons`, `rustmc-killtitle`, `rustmc-owner-announcer`, `rustmc-skins`) use
    // `crate-type = ["rlib", "cdylib"]` and export `rustmc_plugin_api_version`,
    // `rustmc_plugin_abi_fingerprint`, `rustmc_create_plugin`, and `rustmc_destroy_plugin`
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
