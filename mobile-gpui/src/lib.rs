extern crate gpui_mobile;

pub mod api;
pub mod app_view;
pub mod bridge;
pub mod markdown;
pub mod motion;
pub mod storage;
pub mod theme;
pub mod ui;

#[cfg(target_os = "android")]
use gpui::{prelude::*, App, Application, WindowOptions};
#[cfg(target_os = "android")]
use gpui_mobile::android::jni as gpui_jni;

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_gpui_mobile_GpuiActivity_nativeOnVelumDeepLink<'local>(
    mut env: ::jni::EnvUnowned<'local>,
    _class: ::jni::objects::JClass<'local>,
    url: ::jni::objects::JString<'local>,
) {
    env.with_env(|env| -> ::jni::errors::Result<()> {
        if let Ok(s) = url.try_to_string(env) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                log::info!("velum-mobile: received deep link ({} chars)", trimmed.len());
                bridge::push_deep_link(trimmed.to_string());
            }
        }
        Ok(())
    })
    .resolve::<::jni::errors::LogErrorAndDefault>();
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: android_activity::AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("velum-mobile"),
    );

    gpui_jni::install_panic_hook();
    log::info!("velum-mobile: android_main entered");

    if let Some(files) = app.internal_data_path() {
        bridge::init_files_dir(files);
    }

    if gpui_jni::shared_platform().is_some() {
        log::warn!("velum-mobile: android_main re-entered with existing platform; skipping duplicate App init");
        return;
    }

    let _platform = gpui_jni::init_platform(&app);
    let shared = match gpui_jni::shared_platform() {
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
