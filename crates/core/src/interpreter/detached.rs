//! Where the failure of a task that nobody awaited is reported (docs/ASYNC_SYNC_DESIGN.md, AS6).
//!
//! A task started with `Task.spawn` whose handle is dropped without an `await` or a `join` has no one to
//! hand its panic or its `fail` to. The program goes on, and the failure is reported here instead of
//! being lost: to the error output, or to the function a host set with [`set_reporter`] (an engine puts
//! it in its log). A task of a scope is not reported: the end of its block raises the failure.

use std::sync::{Arc, Mutex};

type Reporter = Arc<dyn Fn(&str) + Send + Sync>;

static REPORTER: Mutex<Option<Reporter>> = Mutex::new(None);

/// Send the reports of failed tasks that nobody awaited to `reporter`, or back to the error output
/// with `None`. The setting is for the whole process.
pub fn set_reporter(reporter: Option<Reporter>) {
    *REPORTER.lock().unwrap_or_else(|e| e.into_inner()) = reporter;
}

/// Report `msg`: to the host's reporter, or to the error output when none is set.
pub(crate) fn report(msg: &str) {
    let reporter = REPORTER.lock().unwrap_or_else(|e| e.into_inner()).clone();
    match reporter {
        Some(f) => f(msg),
        None => eprintln!("{msg}"),
    }
}
