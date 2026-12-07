fn main() {
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=assets/velum.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // Embeds the Velum icon into the executable, so Explorer, the taskbar
        // and the tray can all use it.
        let _ = embed_resource::compile("app.rc", embed_resource::NONE);
    }
}
