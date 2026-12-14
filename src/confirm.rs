//! Optional frontend confirmation bridge for tools that need user approval
//! (for example shell commands in the "always ask" safety mode).

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};

pub type ConfirmFuture = Pin<Box<dyn Future<Output = bool> + Send>>;
pub type ConfirmHandler = Arc<dyn Fn(String, String) -> ConfirmFuture + Send + Sync>;

static HANDLER: OnceLock<ConfirmHandler> = OnceLock::new();

/// Register the frontend confirmation handler once at startup. Without a
/// registered handler requests are denied, so headless runs fail closed.
pub fn set_handler(handler: ConfirmHandler) {
    let _ = HANDLER.set(handler);
}

pub async fn request(title: impl Into<String>, detail: impl Into<String>) -> bool {
    let Some(handler) = HANDLER.get() else {
        return false;
    };
    handler(title.into(), detail.into()).await
}
