//! How Core calls `ottam-git`: off the dispatcher, with its errors in Core's
//! terms.

use crate::core_error::CoreError;

/// Run blocking git work on the blocking pool.
///
/// Every `ottam-git` call spawns a subprocess and waits on it with a sleeping
/// poll loop. The server dispatches requests from one serial task, so calling
/// any of them directly from a handler stalls *every* other in-flight request —
/// a snapshot of a repository with many untracked files spawns one subprocess
/// per file and holds the dispatcher for seconds.
pub async fn run_blocking<T, F>(operation: &'static str, action: F) -> Result<T, CoreError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, CoreError> + Send + 'static,
{
    match tokio::task::spawn_blocking(action).await {
        Ok(result) => result,
        Err(error) => Err(CoreError::new(
            "gitTaskFailed",
            format!("git {operation} task failed: {error}"),
        )),
    }
}
