//! The backend's Tokio runtime: what `tauri::async_runtime` was to it.
//!
//! One multi-threaded runtime for the process. The Tauri app hands this same runtime to Tauri
//! (`tauri::async_runtime::set`), so commands and the backend's own tasks share it, as before.

use std::future::Future;
use std::sync::OnceLock;

use tokio::runtime::{Handle, Runtime};
use tokio::task::JoinHandle;

static RUNTIME: OnceLock<Runtime> = OnceLock::new();

fn runtime() -> &'static Runtime {
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("desktop-core")
            .build()
            .expect("the backend's Tokio runtime could not start")
    })
}

pub fn handle() -> &'static Handle {
    runtime().handle()
}

pub fn spawn<F>(future: F) -> JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    runtime().spawn(future)
}

pub fn spawn_blocking<F, R>(work: F) -> JoinHandle<R>
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    runtime().spawn_blocking(work)
}

/// Runs `future` to completion on the calling thread. Like Tauri's, it must not be called from inside the runtime.
pub fn block_on<F: Future>(future: F) -> F::Output {
    runtime().block_on(future)
}
