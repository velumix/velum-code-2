fn main() {
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=assets/velum.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // Embeds the Velum icon into the executable, so Explorer, the taskbar
        // and the tray can all use it.
        let _ = embed_resource::compile("app.rc", embed_resource::NONE);
        // GPUI render/layout recursion (notably the split PreviewPane) uses
        // far more main-thread stack in unoptimized builds than the default
        // 1 MiB Windows reserve — debug builds overflowed opening a webview
        // preview. Reserve 16 MiB so debug and release behave the same.
        if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            println!("cargo:rustc-link-arg=/STACK:16777216");
        }
    }
}
