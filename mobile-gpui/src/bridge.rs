//! Lightweight Android JNI bridge for app files dir, clipboard, QR scanner,
//! deep-link queue, haptic feedback, and device model.
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

static FILES_DIR: OnceLock<PathBuf> = OnceLock::new();
static DEEP_LINKS: OnceLock<Mutex<VecDeque<String>>> = OnceLock::new();

fn deep_link_queue() -> &'static Mutex<VecDeque<String>> {
    DEEP_LINKS.get_or_init(|| Mutex::new(VecDeque::new()))
}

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

pub fn write_clipboard_text(text: &str) -> bool {
    #[cfg(target_os = "android")]
    {
        android_imp::write_clipboard(text)
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = text;
        false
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

pub fn trigger_qr_scan() -> Result<(), String> {
    #[cfg(target_os = "android")]
    {
        android_imp::start_qr_scan()
    }
    #[cfg(not(target_os = "android"))]
    {
        Err("QR scanning is only available on Android.".into())
    }
}

pub fn push_deep_link(url: String) {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return;
    }
    let mut queue = deep_link_queue()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    while queue.len() >= 16 {
        queue.pop_front();
    }
    queue.push_back(trimmed.to_string());
}

pub fn drain_deep_links() -> Vec<String> {
    let mut queue = deep_link_queue()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    queue.drain(..).collect()
}

#[cfg(target_os = "android")]
mod android_imp {
    use gpui_mobile::android::jni as jni_helpers;
    use jni::objects::{JObject, JString, JValue};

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

    pub fn write_clipboard(text: &str) -> bool {
        jni_helpers::with_env(|env| {
            let act = jni_helpers::activity(env)?;
            let cls = jni_helpers::find_app_class(env, BRIDGE_CLASS)?;
            let jtext = JString::from_str(env, text)
                .map_err(|e| format!("JString::from_str failed: {e}"))?;
            let jtext_obj: &JObject = jtext.as_ref();
            let ok = env
                .call_static_method(
                    &cls,
                    jni::jni_str!("setClipboardText"),
                    jni::jni_sig!("(Landroid/content/Context;Ljava/lang/String;)Z"),
                    &[JValue::Object(&act), JValue::Object(jtext_obj)],
                )
                .and_then(|v| v.z())
                .map_err(|e| {
                    env.exception_describe();
                    env.exception_clear();
                    format!("setClipboardText failed: {e}")
                })?;
            Ok(ok)
        })
        .unwrap_or(false)
    }

    pub fn start_qr_scan() -> Result<(), String> {
        let err = jni_helpers::with_env(|env| {
            let act = jni_helpers::activity(env)?;
            let cls = jni_helpers::find_app_class(env, BRIDGE_CLASS)?;
            let res = env
                .call_static_method(
                    &cls,
                    jni::jni_str!("startQrScan"),
                    jni::jni_sig!("(Landroid/app/Activity;)Ljava/lang/String;"),
                    &[JValue::Object(&act)],
                )
                .and_then(|v| v.l())
                .map_err(|e| {
                    env.exception_describe();
                    env.exception_clear();
                    format!("startQrScan failed: {e}")
                })?;
            Ok(jni_helpers::get_string(env, &res))
        })?;
        let trimmed = err.trim();
        if trimmed.is_empty() {
            Ok(())
        } else {
            Err(trimmed.to_string())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deep_link_queue_roundtrips_and_ignores_blank() {
        let _ = drain_deep_links();
        push_deep_link("   ".into());
        push_deep_link("velum://pair?url=https://box.ts.net:8443&pair=TOK1".into());
        push_deep_link("https://box.ts.net:8443/#pair=TOK2".into());
        let drained = drain_deep_links();
        assert_eq!(drained.len(), 2);
        assert_eq!(drained[0], "velum://pair?url=https://box.ts.net:8443&pair=TOK1");
        assert_eq!(drained[1], "https://box.ts.net:8443/#pair=TOK2");
        assert!(drain_deep_links().is_empty());
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn qr_scan_reports_android_only_on_host() {
        let err = trigger_qr_scan().expect_err("host target should report Android-only");
        assert!(err.contains("Android"));
    }
}
