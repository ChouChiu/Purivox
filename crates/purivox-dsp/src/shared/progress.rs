use std::collections::BTreeMap;
use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Waker};

use serde::{Deserialize, Serialize};

use crate::error::{PurivoxError, Result};

/// Cooperative cancellation token shared across Rayon workers, I/O loops, and subprocesses.
#[derive(Debug, Clone, Default)]
pub struct CancellationToken {
    cancelled: Arc<AtomicBool>,
}

impl CancellationToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    pub fn check(&self) -> Result<()> {
        if self.is_cancelled() {
            Err(PurivoxError::Cancelled)
        } else {
            Ok(())
        }
    }
}

/// Progress update emitted during analysis, rendering, export, and download.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProgressEvent {
    pub value: u8,
    pub key: String,
    pub values: BTreeMap<String, String>,
}

impl ProgressEvent {
    pub fn new(value: u8, key: impl Into<String>) -> Self {
        Self {
            value: value.min(100),
            key: key.into(),
            values: BTreeMap::new(),
        }
    }

    pub fn with_value(mut self, k: impl Into<String>, v: impl Into<String>) -> Self {
        self.values.insert(k.into(), v.into());
        self
    }
}

pub type ProgressFn<'a> = &'a (dyn Fn(ProgressEvent) + Send + Sync);

pub fn report_progress(cb: ProgressFn<'_>, value: u8, key: &str) {
    cb(ProgressEvent::new(value, key));
}

pub fn report_progress_kv(cb: ProgressFn<'_>, value: u8, key: &str, pairs: &[(&str, String)]) {
    let mut ev = ProgressEvent::new(value, key);
    for (k, v) in pairs {
        ev.values.insert((*k).to_string(), v.clone());
    }
    cb(ev);
}

/// Cooperative yield point for single-threaded hosts (such as Web/`wasm32`) so
/// long-running DSP pipelines return control to the UI event loop between steps
/// and optionally offload independent DSP blocks to an external Web Worker pool.
pub trait AsyncYield {
    fn yield_now(&mut self) -> impl Future<Output = ()> + '_;

    /// Maximum number of DSP blocks that can run concurrently in an external worker pool.
    /// Returns `1` by default (in-process sequential execution).
    #[inline]
    fn block_concurrency(&self) -> usize {
        1
    }

    /// Submits a serialized cancel-block request to an external worker pool, returning
    /// its correlation id, or `None` if offloading is unavailable.
    #[inline]
    fn submit_block(&mut self, _payload: Vec<u8>) -> Option<u32> {
        None
    }

    /// Awaits the next completed offloaded block `(id, result)`.
    #[inline]
    fn next_completed_block(
        &mut self,
    ) -> impl Future<Output = Option<(u32, std::result::Result<Vec<u8>, String>)>> + '_ {
        std::future::ready(None)
    }
}

/// Zero-cost no-op yielder used by synchronous callers (desktop worker threads and CLI).
#[derive(Debug, Default, Clone, Copy)]
pub struct SyncYield;

impl AsyncYield for SyncYield {
    #[inline]
    fn yield_now(&mut self) -> impl Future<Output = ()> + '_ {
        std::future::ready(())
    }
}

/// Drives a cooperative `Future` paired with [`SyncYield`] synchronously to completion.
pub(crate) fn block_on_ready<F: Future>(fut: F) -> F::Output {
    let mut fut = pin!(fut);
    let mut cx = Context::from_waker(Waker::noop());
    match fut.as_mut().poll(&mut cx) {
        Poll::Ready(val) => val,
        Poll::Pending => unreachable!("SyncYield future must always resolve immediately"),
    }
}
