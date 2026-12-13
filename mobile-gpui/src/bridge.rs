//! Lightweight Android JNI bridge for app files dir, clipboard paste, and device model.
use std::path::PathBuf;
use std::sync::OnceLock;

static FILES_DIR: OnceLock<PathBuf> = OnceLock::new();

pub fn init_files_dir(path: PathBuf) {
    let _ = FILES_DIR.set(path);
}

pub fn app_files_dir() -> Option<PathBuf> {
    if let Some(dir) = FILES_DIR.get() {
        return Some(dir.clone());
    }
    #[cfg(not(target_os = "android"))]
    {
        return Some(std::env::temp_dir().join("velum-mobile-gpui"));
    }
    #[cfg(target_os = "android")]
    {
        None
    }
}

pub fn read_clipboard_text() -> Option<String> {
    #[cfg(target_os = "android")]
    {
        android_imp::read_clipboard()
    }
    #[cfg(not(target_os = "android"))]
    {
        None
    }
}

pub fn device_model_name() -> String {
    #[cfg(target_os = "android")]
    {
        android_imp::device_model().unwrap_or_else(|| "Android Device".into())
    }
    #[cfg(not(target_os = "android"))]
    {
        "Android Device".into()
    }
}

pub fn haptic_tap() {
    #[cfg(target_os = "android")]
    {
        let _ = gpui_mobile::packages::vibration::vibrate(14);
    }
}

#[cfg(target_os = "android")]
mod android_imp {
    use gpui_mobile::android::jni as jni_helpers;
    use jni::objects::JValue;

    const BRIDGE_CLASS: &str = "dev.gpui.mobile.VelumBridge";

    pub fn read_clipboard() -> Option<String> {
        let raw = jni_helpers::with_env(|env| {
            let act = jni_helpers::activity(env)?;
            let cls = jni_helpers::find_app_class(env, BRIDGE_CLASS)?;
            let res = env
                .call_static_method(
                    &cls,
                    jni::jni_str!("getClipboardText"),
                    jni::jni_sig!("(Landroid/content/Context;)Ljava/lang/String;"),
                    &[JValue::Object(&act)],
                )
                .and_then(|v| v.l())
                .map_err(|e| {
                    env.exception_describe();
                    env.exception_clear();
                    format!("getClipboardText failed: {e}")
                })?;
            Ok(jni_helpers::get_string(env, &res))
        })
        .ok()?;
        let trimmed = raw.trim().to_string();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    }

    pub fn device_model() -> Option<String> {
        let raw = jni_helpers::with_env(|env| {
            let cls = jni_helpers::find_app_class(env, BRIDGE_CLASS)?;
            let res = env
                .call_static_method(
                    &cls,
                    jni::jni_str!("getDeviceModel"),
                    jni::jni_sig!("()Ljava/lang/String;"),
                    &[],
                )
                .and_then(|v| v.l())
                .map_err(|e| {
                    env.exception_describe();
                    env.exception_clear();
                    format!("getDeviceModel failed: {e}")
                })?;
            Ok(jni_helpers::get_string(env, &res))
        })
        .ok()?;
        let trimmed = raw.trim().to_string();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    }
}
