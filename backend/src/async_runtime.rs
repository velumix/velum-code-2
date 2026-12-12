//! Process-wide tokio runtime replacing `tauri::async_runtime`.
//!
//! The backend owns its async work now (remote companion server,
//! provider auth flows, background checks), so it carries an explicit
//! runtime with the same `spawn` / `spawn_blocking` / `block_on` shapes
//! Tauri exposed. One runtime for the process: created on first use,
//! never shut down — the process exiting is the teardown, exactly as
//! it was under Tauri's runtime.
use std::{future::Future, sync::OnceLock};
use tokio::{runtime::Runtime, task::JoinHandle};

fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("velum-async")
            .build()
            .expect("build backend tokio runtime")
    })
}

pub fn spawn<F: Future + Send + 'static>(future: F) -> JoinHandle<F::Output>
where
    F::Output: Send + 'static,
{
    runtime().spawn(future)
}

pub fn spawn_blocking<F, R>(func: F) -> JoinHandle<R>
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    runtime().spawn_blocking(func)
}

/// Drives a future to completion on the backend runtime. Must not be
/// called from inside an async task (same contract as Tauri's).
pub fn block_on<F: Future>(future: F) -> F::Output {
    runtime().block_on(future)
}
