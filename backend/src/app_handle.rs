//! Native backend handle replacing `crate::AppHandle`.
//!
//! The GPUI shell is the only frontend now, so the backend no longer runs
//! inside a Tauri application. This module provides the small slice of the
//! Tauri runtime the backend actually used, with the same shapes so call
//! sites stay mechanical:
//!
//! - managed state (`manage` / `state` / `try_state`) as a type-indexed
//!   registry of `Arc`s — cloning a `State` never holds a lock;
//! - a JSON event bus (`emit` / `listen_any`) whose payloads serialize
//!   exactly like Tauri's did, so headless listeners see identical text;
//! - `path().app_config_dir()` resolving to the same per-user directory
//!   Tauri used for `com.velumix.musecode`, so existing installs keep
//!   finding their data.
use std::{
    any::{Any, TypeId},
    collections::HashMap,
    marker::PhantomData,
    ops::Deref,
    path::PathBuf,
    sync::{Arc, RwLock},
};

type Listener = Arc<dyn Fn(Event) + Send + Sync>;

struct Inner {
    states: RwLock<HashMap<TypeId, Arc<dyn Any + Send + Sync>>>,
    listeners: RwLock<HashMap<String, Vec<Listener>>>,
    identifier: String,
    /// Held for the process lifetime on Windows so a second launch exits
    /// instead of starting a competing backend (the old single-instance
    /// plugin's job, minus the window-raising we never had headless).
    #[cfg(windows)]
    _instance_lock: Option<InstanceLock>,
}

#[cfg(windows)]
struct InstanceLock(windows::Win32::Foundation::HANDLE);
// The mutex handle is only held (never waited on) after creation.
#[cfg(windows)]
unsafe impl Send for InstanceLock {}
#[cfg(windows)]
unsafe impl Sync for InstanceLock {}
#[cfg(windows)]
impl Drop for InstanceLock {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(self.0);
            }
        }
    }
}

/// Cheaply cloneable handle to the whole backend, passed everywhere
/// `crate::AppHandle` used to go.
#[derive(Clone)]
pub struct AppHandle {
    inner: Arc<Inner>,
}

/// One delivered event; `payload` is the JSON text of the emitted value,
/// exactly what Tauri's `Event::payload` returned.
pub struct Event {
    payload: String,
}

impl Event {
    pub fn payload(&self) -> &str {
        &self.payload
    }
}

/// A managed-state reference. Derefs to the stored value; cloneable
/// without holding any lock because the registry stores `Arc`s.
pub struct State<'a, T: Send + Sync + 'static> {
    value: Arc<T>,
    _marker: PhantomData<&'a ()>,
}

impl<'a, T: Send + Sync + 'static> State<'a, T> {
    pub fn inner(&self) -> &T {
        &self.value
    }
}

impl<T: Send + Sync + 'static> Clone for State<'_, T> {
    fn clone(&self) -> Self {
        Self {
            value: Arc::clone(&self.value),
            _marker: PhantomData,
        }
    }
}

impl<T: Send + Sync + 'static> Deref for State<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.value
    }
}

/// The bundle identifier, kept stable because it names on-disk state.
/// Isolated QA instances get their own identity exactly as the old
/// Tauri `context()` computed it.
fn identifier() -> String {
    if std::env::var_os("VELUM_ISOLATED_TEST").is_some() {
        if let Some(directory) = crate::paths::config_dir_override() {
            use sha2::Digest;
            let tag = format!(
                "{:x}",
                sha2::Sha256::digest(directory.to_string_lossy().as_bytes())
            );
            return format!("com.velumix.musecode.qa.{}", &tag[..20]);
        }
    }
    "com.velumix.musecode".into()
}

impl Default for AppHandle {
    fn default() -> Self {
        Self::new()
    }
}

impl AppHandle {
    pub fn new() -> Self {
        let identifier = identifier();
        #[cfg(windows)]
        let instance_lock = acquire_instance_lock(&identifier);
        Self {
            inner: Arc::new(Inner {
                states: RwLock::new(HashMap::new()),
                listeners: RwLock::new(HashMap::new()),
                identifier,
                #[cfg(windows)]
                _instance_lock: instance_lock,
            }),
        }
    }

    /// Test/QA handles skip the single-instance lock so parallel test
    /// processes (and tool adapters) never exit each other.
    pub fn new_unlocked() -> Self {
        Self {
            inner: Arc::new(Inner {
                states: RwLock::new(HashMap::new()),
                listeners: RwLock::new(HashMap::new()),
                identifier: identifier(),
                #[cfg(windows)]
                _instance_lock: None,
            }),
        }
    }

    pub fn identifier(&self) -> &str {
        &self.inner.identifier
    }

    /// The handle itself. Kept from Tauri's `App::handle` shape so setup
    /// code that stored a handle clone reads the same as before.
    pub fn handle(&self) -> &AppHandle {
        self
    }

    /// Registers a managed state value. Returns `false` when a value of
    /// the same type was already managed (matching Tauri's contract).
    pub fn manage<T: Send + Sync + 'static>(&self, value: T) -> bool {
        let mut states = self
            .inner
            .states
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if states.contains_key(&TypeId::of::<T>()) {
            return false;
        }
        states.insert(TypeId::of::<T>(), Arc::new(value));
        true
    }

    /// Managed state, panicking when missing exactly like Tauri did —
    /// a missing store is a setup-order bug, not a runtime condition.
    pub fn state<T: Send + Sync + 'static>(&self) -> State<'_, T> {
        self.try_state()
            .unwrap_or_else(|| panic!("state not managed: {}", std::any::type_name::<T>()))
    }

    pub fn try_state<T: Send + Sync + 'static>(&self) -> Option<State<'_, T>> {
        let states = self
            .inner
            .states
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        states
            .get(&TypeId::of::<T>())
            .and_then(|value| Arc::clone(value).downcast::<T>().ok())
            .map(|value| State {
                value,
                _marker: PhantomData,
            })
    }

    /// Broadcasts an event to every `listen_any` subscriber. Payloads are
    /// serialized to JSON text once, matching Tauri's wire format.
    pub fn emit<S: serde::Serialize>(&self, event: &str, payload: S) -> Result<(), String> {
        let text = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
        let listeners: Vec<Listener> = self
            .inner
            .listeners
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(event)
            .cloned()
            .unwrap_or_default();
        for listener in listeners {
            listener(Event {
                payload: text.clone(),
            });
        }
        Ok(())
    }

    /// Subscribes to an event name for the life of the process.
    pub fn listen_any<F: Fn(Event) + Send + Sync + 'static>(&self, event: &str, f: F) {
        self.inner
            .listeners
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entry(event.to_owned())
            .or_default()
            .push(Arc::new(f));
    }

    pub fn path(&self) -> PathResolver {
        PathResolver {
            identifier: self.inner.identifier.clone(),
        }
    }

    /// Runs backend shutdown and ends the process, matching the old
    /// `AppHandle::exit` contract shells relied on.
    pub fn exit(&self, code: i32) -> ! {
        crate::shutdown(self);
        std::process::exit(code);
    }
}

/// Resolves the per-user application directories Tauri provided.
pub struct PathResolver {
    identifier: String,
}

impl PathResolver {
    /// `<config-dir>/<identifier>` — `%APPDATA%` on Windows,
    /// `$XDG_CONFIG_HOME`/`~/.config` on Linux, `~/Library/Application
    /// Support` on macOS, exactly where Tauri put the app's config.
    pub fn app_config_dir(&self) -> std::io::Result<PathBuf> {
        crate::paths::base_config_dir()
            .map(|base| base.join(&self.identifier))
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "no per-user configuration directory",
                )
            })
    }

    /// `<local-data-dir>/<identifier>`, where Tauri put local app data.
    pub fn app_local_data_dir(&self) -> std::io::Result<PathBuf> {
        crate::paths::base_local_data_dir()
            .map(|base| base.join(&self.identifier))
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "no per-user local data directory",
                )
            })
    }

    /// The user's Documents folder (no identifier appended).
    pub fn document_dir(&self) -> std::io::Result<PathBuf> {
        crate::paths::document_dir().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "no per-user documents directory",
            )
        })
    }

    /// `<cache-dir>/<identifier>`, where Tauri put the app cache.
    pub fn app_cache_dir(&self) -> std::io::Result<PathBuf> {
        crate::paths::base_cache_dir()
            .map(|base| base.join(&self.identifier))
            .ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::NotFound, "no per-user cache directory")
            })
    }
}

#[cfg(windows)]
fn acquire_instance_lock(identifier: &str) -> Option<InstanceLock> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    let name: Vec<u16> = format!("Local\\{identifier}")
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        match CreateMutexW(None, true, PCWSTR(name.as_ptr())) {
            Ok(handle) => {
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    eprintln!("Velum Code is already running.");
                    std::process::exit(0);
                }
                Some(InstanceLock(handle))
            }
            Err(_) => None,
        }
    }
}
