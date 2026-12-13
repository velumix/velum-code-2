extern crate gpui_mobile;

pub mod api;
pub mod app_view;
pub mod bridge;
pub mod storage;
pub mod theme;

#[cfg(target_os = "android")]
use gpui::{prelude::*, App, Application, WindowOptions};
#[cfg(target_os = "android")]
use gpui_mobile::android::jni;

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: android_activity::AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("velum-mobile"),
    );

    jni::install_panic_hook();
    log::info!("velum-mobile: android_main entered");

    if let Some(files) = app.internal_data_path() {
        bridge::init_files_dir(files);
    }

    let _platform = jni::init_platform(&app);
    let shared = match jni::shared_platform() {
        Some(s) => s,
        None => {
            log::error!("velum-mobile: shared_platform() returned None");
            return;
        }
    };

    Application::with_platform(shared.into_rc()).run(|cx: &mut App| {
        log::info!("velum-mobile: opening GPUI mobile window");
        if let Err(err) = cx.open_window(
            WindowOptions {
                window_bounds: None,
                ..Default::default()
            },
            |_window, cx| cx.new(|cx| app_view::MobileApp::new(cx)),
        ) {
            log::error!("velum-mobile: cx.open_window failed: {err:#}");
        }
        cx.activate(true);
    });
}
