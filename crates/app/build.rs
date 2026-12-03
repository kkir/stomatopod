fn main() {
    // Scan only Rust sources for class names, not the bundled scripts.
    let mut config = topcoat::tailwind::BuildConfig::new()
        .cwd("src")
        .input("../styles.css");
    // Topcoat downloads a pinned, checksum-verified Tailwind CLI by default.
    // Set TAILWIND_CLI to use a preinstalled one (offline or proxied builds).
    println!("cargo:rerun-if-env-changed=TAILWIND_CLI");
    // Printing any rerun-if directive replaces Cargo's default of rerunning on
    // every package change, so name what Tailwind reads.
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=styles.css");
    if std::env::var_os("TAILWIND_CLI").is_some() {
        config = config.executable_env("TAILWIND_CLI");
    }
    config.render().unwrap();
}
