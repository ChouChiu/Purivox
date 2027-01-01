//! Purivox native NSH module (`purivox-native`).
//!
//! Thin FFI layer bridging `purivox-dsp` (DSP engine, audio I/O, timeline
//! matching/editing, `yt-dlp` downloader/cache, and synchronized `cpal`
//! playback) to the NSH TSX application.

mod types;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nsh_core::file_dialog::{FileFilter, OpenDialog, SaveDialog};
use nsh_core::prelude::*;
use nsh_core::time::Instant;
use purivox_dsp::error::PurivoxError;
use purivox_dsp::fetch_audio::{
    DownloadCache, MediaUserTokenStore, fetch as dsp_fetch,
    fetch_apple_music as dsp_fetch_apple_music, looks_like_url as dsp_looks_like_url,
    search_apple_music as dsp_search_apple_music, search_cancellable as dsp_search_cancellable,
    tools_available as dsp_tools_available,
};
use purivox_dsp::playback::AudioPlayer as DspAudioPlayer;
use purivox_dsp::reference_removal::{
    IsolationJob as DspIsolationJob, IsolationResult as DspIsolationResult,
    OutputTracks as DspOutputTracks, add_manual_clip as dsp_add_manual_clip,
    default_output_path as dsp_default_output_path, edit_clip as dsp_edit_clip,
    output_conflicts_with_inputs, planned_outputs as dsp_planned_outputs,
    remove_manual_clip as dsp_remove_manual_clip,
};
#[cfg(not(target_arch = "wasm32"))]
use purivox_dsp::reference_removal::{
    analyze_stage as dsp_analyze_stage, run_isolation_job as dsp_run_isolation_job,
};
#[cfg(target_arch = "wasm32")]
use purivox_dsp::reference_removal::{
    analyze_stage_async as dsp_analyze_stage_async,
    run_isolation_job_async as dsp_run_isolation_job_async,
};
use purivox_dsp::shared::{
    CancellationToken, ProgressEvent as DspProgressEvent, compute_waveform as dsp_compute_waveform,
    probe_audio as dsp_probe_audio,
};

pub use types::{
    AudioProbe, AudioStats, CachedTrack, ClipKind, CookieBrowser, CookieKeyring,
    DownloadToolsStatus, IsolationJobParams, IsolationResult, OutputTracks, PlaybackState,
    ProgressEvent, StageAnalysis, TimelineClip, TrackInfo, TrackSlot, WaveformPeaks,
    WorkerBlockRequest,
};

/// Exports Purivox native modules and classes under `purivox-native`.
#[native_module("purivox-native")]
fn native(registry: &mut Registry) {
    registry
        .module::<Purivox>()
        .module::<Downloads>()
        .class::<JobHandle>()
        .class::<AudioPlayer>();
}

const PROGRESS_THROTTLE: Duration = Duration::from_millis(60);

#[cfg(not(target_arch = "wasm32"))]
mod logging {
    use std::sync::OnceLock;

    use tracing_subscriber::EnvFilter;
    use tracing_subscriber::prelude::*;
    use tracing_subscriber::reload;

    type ReloadHandle = reload::Handle<EnvFilter, tracing_subscriber::Registry>;
    static LOG_RELOAD_HANDLE: OnceLock<Option<ReloadHandle>> = OnceLock::new();

    fn build_env_filter(level: &str) -> EnvFilter {
        let normalized = match level.trim().to_ascii_lowercase().as_str() {
            "error" => "error",
            "warn" | "warning" => "warn",
            "debug" => "debug",
            "trace" => "trace",
            _ => "info",
        };
        EnvFilter::try_new(normalized).unwrap_or_else(|_| EnvFilter::new("info"))
    }

    pub(super) fn apply_log_level(level: &str) {
        let filter = build_env_filter(level);
        let handle = LOG_RELOAD_HANDLE.get_or_init(|| {
            let (layer, handle) = reload::Layer::new(filter.clone());
            let subscriber = tracing_subscriber::registry()
                .with(layer)
                .with(tracing_subscriber::fmt::layer().with_target(false));
            if subscriber.try_init().is_ok() {
                Some(handle)
            } else {
                None
            }
        });
        if let Some(h) = handle {
            let _ = h.reload(filter);
        }
    }
}

/// Web (`wasm32`) tracing bridge forwarding events to `log` (routed by
/// `nsh-platform-web` to the browser console) without `std::time::SystemTime`
/// or `std::time::Instant`, both of which panic on `wasm32-unknown-unknown`.
#[cfg(target_arch = "wasm32")]
mod logging {
    use std::fmt::{self, Write as _};
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU8, Ordering};

    use tracing::field::{Field, Visit};
    use tracing::level_filters::LevelFilter;
    use tracing::{Event, Id, Level, Metadata, Subscriber, span};

    const LEVEL_ERROR: u8 = 0;
    const LEVEL_WARN: u8 = 1;
    const LEVEL_INFO: u8 = 2;
    const LEVEL_DEBUG: u8 = 3;
    const LEVEL_TRACE: u8 = 4;

    static MAX_LEVEL: AtomicU8 = AtomicU8::new(LEVEL_INFO);
    static INIT: OnceLock<()> = OnceLock::new();

    fn parse_level(level: &str) -> u8 {
        match level.trim().to_ascii_lowercase().as_str() {
            "error" => LEVEL_ERROR,
            "warn" | "warning" => LEVEL_WARN,
            "debug" => LEVEL_DEBUG,
            "trace" => LEVEL_TRACE,
            _ => LEVEL_INFO,
        }
    }

    fn current_level_filter() -> LevelFilter {
        match MAX_LEVEL.load(Ordering::Relaxed) {
            LEVEL_ERROR => LevelFilter::ERROR,
            LEVEL_WARN => LevelFilter::WARN,
            LEVEL_DEBUG => LevelFilter::DEBUG,
            LEVEL_TRACE => LevelFilter::TRACE,
            _ => LevelFilter::INFO,
        }
    }

    #[derive(Default)]
    struct EventVisitor {
        message: Option<String>,
        fields: String,
    }

    impl EventVisitor {
        fn push_field(&mut self, name: &str, value: fmt::Arguments<'_>) {
            if name == "message" {
                self.message = Some(value.to_string());
                return;
            }
            if !self.fields.is_empty() {
                self.fields.push(' ');
            }
            let _ = write!(&mut self.fields, "{name}={value}");
        }

        fn finish(self) -> String {
            match (self.message, self.fields.is_empty()) {
                (Some(msg), true) => msg,
                (Some(msg), false) => format!("{msg} {}", self.fields),
                (None, _) => self.fields,
            }
        }
    }

    impl Visit for EventVisitor {
        fn record_str(&mut self, field: &Field, value: &str) {
            self.push_field(field.name(), format_args!("{value}"));
        }

        fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
            self.push_field(field.name(), format_args!("{value:?}"));
        }
    }

    struct WebTracingSubscriber;

    impl Subscriber for WebTracingSubscriber {
        fn enabled(&self, metadata: &Metadata<'_>) -> bool {
            *metadata.level() <= current_level_filter()
        }

        fn max_level_hint(&self) -> Option<LevelFilter> {
            Some(current_level_filter())
        }

        fn new_span(&self, _span: &span::Attributes<'_>) -> Id {
            Id::from_u64(1)
        }

        fn record(&self, _span: &Id, _values: &span::Record<'_>) {}

        fn record_follows_from(&self, _span: &Id, _follows: &Id) {}

        fn event(&self, event: &Event<'_>) {
            if !self.enabled(event.metadata()) {
                return;
            }
            let mut visitor = EventVisitor::default();
            event.record(&mut visitor);
            let text = visitor.finish();
            match *event.metadata().level() {
                Level::ERROR => log::error!("{text}"),
                Level::WARN => log::warn!("{text}"),
                Level::INFO => log::info!("{text}"),
                // nsh-platform-web drops records below `Info`, so route opted-in
                // debug/trace logs via `info!` with an explicit level prefix.
                Level::DEBUG => log::info!("[DEBUG] {text}"),
                Level::TRACE => log::info!("[TRACE] {text}"),
            }
        }

        fn enter(&self, _span: &Id) {}

        fn exit(&self, _span: &Id) {}
    }

    pub(super) fn apply_log_level(level: &str) {
        MAX_LEVEL.store(parse_level(level), Ordering::Relaxed);
        INIT.get_or_init(|| {
            // Register only the tracing subscriber without installing `tracing-log`'s
            // `LogTracer`, keeping `nsh-platform-web`'s `log::Logger` intact and recursion-free.
            let _ = tracing::subscriber::set_global_default(WebTracingSubscriber);
        });
        tracing::callsite::rebuild_interest_cache();
    }
}

fn apply_log_level(level: &str) {
    logging::apply_log_level(level);
}

fn move_file_cross_fs(src: &Path, dst: &Path) -> std::io::Result<()> {
    if purivox_dsp::shared::rename_virtual_file(src, dst.to_path_buf()) {
        return Ok(());
    }
    if let Some(parent) = dst.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(_) => {
            std::fs::copy(src, dst)?;
            std::fs::remove_file(src)?;
            Ok(())
        }
    }
}

struct ThrottleState {
    last_sent_at: Option<Instant>,
    last_key: String,
    pending: Option<DspProgressEvent>,
}

/// Coalesces high-frequency DSP/download progress events (~60ms interval) while
/// flushing phase-key transitions, terminal (>=100%) events, and final pending
/// state on drop immediately.
struct ThrottledProgressSender {
    tx: tokio::sync::mpsc::UnboundedSender<DspProgressEvent>,
    state: Mutex<ThrottleState>,
}

impl ThrottledProgressSender {
    fn new(tx: tokio::sync::mpsc::UnboundedSender<DspProgressEvent>) -> Self {
        Self {
            tx,
            state: Mutex::new(ThrottleState {
                last_sent_at: None,
                last_key: String::new(),
                pending: None,
            }),
        }
    }

    fn send(&self, ev: DspProgressEvent) {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let now = Instant::now();
        let phase_changed = guard.last_sent_at.is_some() && guard.last_key != ev.key;
        let is_terminal = ev.value >= 100;
        let interval_elapsed = guard
            .last_sent_at
            .is_none_or(|t| now.duration_since(t) >= PROGRESS_THROTTLE);

        if phase_changed || is_terminal || interval_elapsed {
            guard.pending = None;
            guard.last_sent_at = Some(now);
            guard.last_key.clone_from(&ev.key);
            let _ = self.tx.send(ev);
        } else {
            guard.pending = Some(ev);
        }
    }
}

impl Drop for ThrottledProgressSender {
    fn drop(&mut self) {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(ev) = guard.pending.take() {
            let _ = self.tx.send(ev);
        }
    }
}

fn platform_data_root() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        for key in ["LOCALAPPDATA", "APPDATA"] {
            if let Ok(val) = std::env::var(key)
                && !val.is_empty()
            {
                return Some(PathBuf::from(val));
            }
        }
        if let Ok(profile) = std::env::var("USERPROFILE")
            && !profile.is_empty()
        {
            return Some(PathBuf::from(profile).join("AppData").join("Local"));
        }
        None
    }

    #[cfg(target_os = "macos")]
    {
        std::env::var("HOME")
            .ok()
            .filter(|v| !v.is_empty())
            .map(|h| PathBuf::from(h).join("Library").join("Application Support"))
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME")
            && !xdg.is_empty()
        {
            return Some(PathBuf::from(xdg));
        }
        std::env::var("HOME")
            .ok()
            .filter(|v| !v.is_empty())
            .map(|h| PathBuf::from(h).join(".local").join("share"))
    }
}

fn downloads_dir() -> PathBuf {
    let primary = data_dir()
        .unwrap_or_else(|| std::env::temp_dir().join("purivox"))
        .join("downloads");
    if primary.join("downloads.json").is_file() {
        return primary;
    }
    // Preserve existing download caches created by legacy Qt Purivox
    // (`QStandardPaths::AppLocalDataLocation` -> `<data_root>/Purivox/Purivox/downloads`)
    // or standalone `purivox-cli` (`<data_root>/purivox/downloads`).
    if let Some(root) = platform_data_root() {
        for rel in [
            Path::new("Purivox").join("Purivox").join("downloads"),
            Path::new("Purivox").join("downloads"),
            Path::new("purivox").join("downloads"),
        ] {
            let candidate = root.join(rel);
            if candidate.join("downloads.json").is_file() {
                return candidate;
            }
        }
    }
    primary
}

fn media_token_store() -> MediaUserTokenStore {
    let root = nsh_core::data_dir().unwrap_or_else(|| std::env::temp_dir().join("purivox"));
    MediaUserTokenStore::new(root.join("secrets"))
}

mod web_workers {
    use std::cell::RefCell;

    use nsh_core::prelude::Callback;
    use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

    use crate::types::WorkerBlockRequest;

    pub(crate) type BlockReply = (u32, Result<Vec<u8>, String>);

    #[derive(Default)]
    struct PoolState {
        concurrency: usize,
        dispatch: Option<Callback<WorkerBlockRequest>>,
        next_id: u32,
        active_tx: Option<UnboundedSender<BlockReply>>,
    }

    thread_local! {
        static POOL: RefCell<PoolState> = RefCell::new(PoolState::default());
    }

    pub(crate) fn set_pool(concurrency: u32, dispatch: Callback<WorkerBlockRequest>) {
        POOL.with(|cell| {
            let mut st = cell.borrow_mut();
            st.concurrency = (concurrency as usize).clamp(1, 32);
            st.dispatch = Some(dispatch);
        });
    }

    pub(crate) fn clear_pool() {
        POOL.with(|cell| {
            let mut st = cell.borrow_mut();
            st.concurrency = 0;
            st.dispatch = None;
            st.active_tx = None;
        });
    }

    pub(crate) fn complete_block(id: u32, result: Vec<u8>) {
        POOL.with(|cell| {
            if let Some(tx) = cell.borrow().active_tx.as_ref() {
                let _ = tx.send((id, Ok(result)));
            }
        });
    }

    pub(crate) fn fail_block(id: u32, error: String) {
        POOL.with(|cell| {
            if let Some(tx) = cell.borrow().active_tx.as_ref() {
                let _ = tx.send((id, Err(error)));
            }
        });
    }

    pub(crate) fn notify_cancelled() {
        POOL.with(|cell| {
            if let Some(tx) = cell.borrow().active_tx.as_ref() {
                let _ = tx.send((0, Err("cancelled".to_owned())));
            }
        });
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn begin_session() -> Option<(usize, UnboundedReceiver<BlockReply>)> {
        POOL.with(|cell| {
            let mut st = cell.borrow_mut();
            if st.concurrency <= 1 || st.dispatch.is_none() {
                return None;
            }
            let (tx, rx) = unbounded_channel();
            st.active_tx = Some(tx);
            Some((st.concurrency, rx))
        })
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn end_session() {
        POOL.with(|cell| {
            cell.borrow_mut().active_tx = None;
        });
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn dispatch_block(payload: Vec<u8>) -> Option<u32> {
        POOL.with(|cell| {
            let mut st = cell.borrow_mut();
            st.dispatch.as_ref()?;
            st.next_id = st.next_id.wrapping_add(1).max(1);
            let id = st.next_id;
            if let Some(cb) = st.dispatch.as_ref() {
                cb.post(WorkerBlockRequest { id, payload });
            }
            Some(id)
        })
    }
}

#[cfg(target_arch = "wasm32")]
const WEB_YIELD_SLICE: Duration = Duration::from_millis(1);

#[cfg(target_arch = "wasm32")]
const WEB_YIELD_MIN_INTERVAL: Duration = Duration::from_millis(32);

#[cfg(target_arch = "wasm32")]
struct WebProgressYield {
    queue: Arc<Mutex<Vec<DspProgressEvent>>>,
    on_progress: Callback<ProgressEvent>,
    last_yield: Instant,
    worker_concurrency: usize,
    worker_rx: Option<tokio::sync::mpsc::UnboundedReceiver<web_workers::BlockReply>>,
}

#[cfg(target_arch = "wasm32")]
impl WebProgressYield {
    fn new(
        queue: Arc<Mutex<Vec<DspProgressEvent>>>,
        on_progress: Callback<ProgressEvent>,
        use_workers: bool,
    ) -> Self {
        let (worker_concurrency, worker_rx) = if use_workers {
            match web_workers::begin_session() {
                Some((conc, rx)) => (conc, Some(rx)),
                None => (1, None),
            }
        } else {
            (1, None)
        };
        Self {
            queue,
            on_progress,
            last_yield: Instant::now(),
            worker_concurrency,
            worker_rx,
        }
    }

    fn flush(&self) -> bool {
        let events = {
            let mut guard = self.queue.lock().unwrap_or_else(|p| p.into_inner());
            std::mem::take(&mut *guard)
        };
        if let Some(last) = events.into_iter().last() {
            self.on_progress.post(last.into());
            return true;
        }
        false
    }
}

#[cfg(target_arch = "wasm32")]
impl Drop for WebProgressYield {
    fn drop(&mut self) {
        if self.worker_rx.is_some() {
            web_workers::end_session();
        }
    }
}

#[cfg(target_arch = "wasm32")]
impl purivox_dsp::shared::AsyncYield for WebProgressYield {
    async fn yield_now(&mut self) {
        let flushed = self.flush();
        if flushed || self.last_yield.elapsed() >= WEB_YIELD_MIN_INTERVAL {
            timer(WEB_YIELD_SLICE).await;
            self.last_yield = Instant::now();
        }
    }

    fn block_concurrency(&self) -> usize {
        self.worker_concurrency
    }

    fn submit_block(&mut self, payload: Vec<u8>) -> Option<u32> {
        web_workers::dispatch_block(payload)
    }

    async fn next_completed_block(&mut self) -> Option<(u32, Result<Vec<u8>, String>)> {
        let rx = self.worker_rx.as_mut()?;
        rx.recv().await
    }
}

fn apply_backing_override(
    job: &DspIsolationJob,
    backing_override: Option<PathBuf>,
    res: &mut DspIsolationResult,
) -> Result<(), String> {
    if let Some(custom_backing) = backing_override {
        let backing_idx = match job.tracks {
            DspOutputTracks::Backing => Some(0),
            DspOutputTracks::Both => Some(1),
            DspOutputTracks::Vocal => None,
        };
        if let Some(idx) = backing_idx
            && let Some(generated) = res.outputs.get(idx).cloned()
            && generated != custom_backing
        {
            move_file_cross_fs(&generated, &custom_backing)
                .map_err(|e| format!("failed to move backing track: {e}"))?;
            res.outputs[idx] = custom_backing.clone();
            if let Some(stat) = res.audio_stats.get_mut(idx) {
                stat.path = custom_backing;
            }
        }
    }
    Ok(())
}

async fn run_blocking<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        blocking(f)
            .await
            .map_err(|e| format!("background task failed: {e}"))
    }
    #[cfg(target_arch = "wasm32")]
    {
        timer(WEB_YIELD_SLICE).await;
        Ok(f())
    }
}

async fn run_blocking_result<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        blocking(f)
            .await
            .map_err(|e| format!("background task failed: {e}"))?
    }
    #[cfg(target_arch = "wasm32")]
    {
        timer(WEB_YIELD_SLICE).await;
        f()
    }
}

/// Cooperative cancellation handle passed into async DSP and download jobs.
#[class]
pub struct JobHandle {
    token: CancellationToken,
}

#[class]
impl JobHandle {
    /// Creates a new active cancellation handle.
    pub fn new() -> Self {
        Self {
            token: CancellationToken::new(),
        }
    }

    /// Requests cooperative cancellation of any job using this handle.
    pub fn cancel(&self) {
        self.token.cancel();
        web_workers::notify_cancelled();
    }

    /// Whether cancellation has been requested on this handle.
    #[getter]
    pub fn cancelled(&self) -> bool {
        self.token.is_cancelled()
    }
}

impl Default for JobHandle {
    fn default() -> Self {
        Self::new()
    }
}

/// Core Purivox audio probing, waveform, timeline, and vocal-isolation bridge.
#[module]
pub struct Purivox;

#[module]
impl Purivox {
    /// Returns the native crate version string.
    pub fn version() -> String {
        env!("CARGO_PKG_VERSION").to_owned()
    }

    /// Configures the native Rust `tracing` log level (`error`, `warn`, `info`, `debug`, `trace`).
    pub fn set_log_level(level: String) {
        apply_log_level(&level);
    }

    /// Shows the native OS file-open dialog and returns real local filesystem paths.
    pub async fn pick_files(
        title: Option<String>,
        multiple: bool,
        filter_name: Option<String>,
        extensions: Vec<String>,
    ) -> Result<Vec<String>, String> {
        let mut dialog = OpenDialog::files().multiple(multiple);
        if let Some(t) = title.filter(|s| !s.trim().is_empty()) {
            dialog = dialog.title(t);
        }
        if !extensions.is_empty() {
            let name = filter_name
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "Audio".to_owned());
            dialog = dialog.filter(FileFilter::new(name, extensions));
        }
        let picked = nsh_core::element::pick_paths(dialog).await?;
        Ok(picked
            .unwrap_or_default()
            .into_iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect())
    }

    /// Shows the native OS folder-open dialog and returns the selected local directory path.
    pub async fn pick_folder(title: Option<String>) -> Result<Option<String>, String> {
        let mut dialog = OpenDialog::folders();
        if let Some(t) = title.filter(|s| !s.trim().is_empty()) {
            dialog = dialog.title(t);
        }
        let picked = nsh_core::element::pick_paths(dialog).await?;
        Ok(picked
            .and_then(|mut list| list.drain(..).next())
            .map(|p| p.to_string_lossy().into_owned()))
    }

    /// Shows the native OS save dialog and returns the chosen local output path.
    pub async fn pick_save_path(
        title: Option<String>,
        default_name: Option<String>,
        filter_name: Option<String>,
        extensions: Vec<String>,
    ) -> Result<Option<String>, String> {
        let mut dialog = SaveDialog::new();
        if let Some(t) = title.filter(|s| !s.trim().is_empty()) {
            dialog = dialog.title(t);
        }
        if let Some(name) = default_name.filter(|s| !s.trim().is_empty()) {
            dialog = dialog.file_name(name);
        }
        if !extensions.is_empty() {
            let name = filter_name
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "WAV".to_owned());
            dialog = dialog.filter(FileFilter::new(name, extensions));
        }
        let picked = nsh_core::element::pick_save_path(dialog).await?;
        Ok(picked.map(|p| p.to_string_lossy().into_owned()))
    }

    /// Reveals a local file or folder in the system's file manager.
    pub async fn reveal_path(path: String) -> Result<(), String> {
        nsh_core::element::reveal_path(PathBuf::from(path)).await
    }

    /// Registers in-memory file bytes in the DSP virtual file store for Web targets.
    pub fn register_virtual_file(path: String, bytes: Vec<u8>) {
        purivox_dsp::shared::register_virtual_file(PathBuf::from(path), bytes);
    }

    /// Reads bytes back from the DSP virtual file store (used for Web WAV downloads).
    pub fn read_virtual_file(path: String) -> Result<Vec<u8>, String> {
        purivox_dsp::shared::read_virtual_file(Path::new(&path))
            .map(|arc| (*arc).clone())
            .ok_or_else(|| format!("virtual file not found: {path}"))
    }

    /// Returns the byte length of a registered virtual file without copying its contents.
    pub fn virtual_file_size(path: String) -> Option<u64> {
        purivox_dsp::shared::virtual_file_len(Path::new(&path))
    }

    /// Reads a slice `[offset..offset+length)` from a registered virtual file so Web
    /// callers can stream large WAVs without cloning the entire buffer in wasm32 heap.
    pub fn read_virtual_file_chunk(
        path: String,
        offset: u32,
        length: u32,
    ) -> Result<Vec<u8>, String> {
        let arc = purivox_dsp::shared::read_virtual_file(Path::new(&path))
            .ok_or_else(|| format!("virtual file not found: {path}"))?;
        let start = (offset as usize).min(arc.len());
        let end = start.saturating_add(length as usize).min(arc.len());
        Ok(arc[start..end].to_vec())
    }

    /// Removes an entry from the DSP virtual file store, returning whether it existed.
    pub fn remove_virtual_file(path: String) -> bool {
        purivox_dsp::shared::remove_virtual_file(Path::new(&path))
    }

    /// Registers a multi-threaded browser Web Worker pool for parallel DSP block execution.
    pub fn set_web_worker_pool(
        concurrency: u32,
        #[args(request)] on_dispatch: Callback<WorkerBlockRequest>,
    ) {
        web_workers::set_pool(concurrency, on_dispatch);
    }

    /// Unregisters the browser Web Worker pool, falling back to single-threaded execution.
    pub fn clear_web_worker_pool() {
        web_workers::clear_pool();
    }

    /// Delivers a completed binary cancel-block response (`PVR1`) from a browser Web Worker.
    pub fn complete_web_worker_block(id: u32, result: Vec<u8>) {
        web_workers::complete_block(id, result);
    }

    /// Reports a worker failure for a dispatched DSP block.
    pub fn fail_web_worker_block(id: u32, error: String) {
        web_workers::fail_block(id, error);
    }

    /// Validates job parameters and paths, returning `null` when valid or an i18n error key.
    pub fn validate_job(req: IsolationJobParams) -> Option<String> {
        let backing_override = req
            .backing_output_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let job = req.to_dsp_job();
        if let Err(err) = job.validate() {
            return match err {
                PurivoxError::InvalidArgument(key) => Some(key),
                other => Some(other.to_string()),
            };
        }
        if let Some(backing_path) = backing_override
            && matches!(job.tracks, DspOutputTracks::Backing | DspOutputTracks::Both)
            && output_conflicts_with_inputs(&job.stage, &job.sources, &backing_path)
        {
            return Some("warn_output_conflict".to_owned());
        }
        None
    }

    /// Computes the list of output WAV paths that will be written for `output` and `tracks`.
    pub fn planned_outputs(output: String, tracks: OutputTracks) -> Vec<String> {
        dsp_planned_outputs(PathBuf::from(output).as_path(), tracks.into())
            .into_iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect()
    }

    /// Computes the default output WAV path derived from the stage recording path and tracks mode.
    pub fn default_output_path(stage: String, tracks: OutputTracks) -> String {
        dsp_default_output_path(PathBuf::from(stage).as_path(), tracks.into())
            .to_string_lossy()
            .into_owned()
    }

    /// Probes audio header metadata without decoding the entire file.
    pub async fn probe_audio(path: String) -> Result<AudioProbe, String> {
        run_blocking(move || dsp_probe_audio(PathBuf::from(path).as_path()).into()).await
    }

    /// Computes a downsampled min/max peak envelope for UI waveform rendering.
    /// Pass an optional `JobHandle` to cancel in-flight decodes on rapid file switches.
    pub async fn compute_waveform(
        path: String,
        buckets: u32,
        handle: Option<Instance<JobHandle>>,
    ) -> Result<WaveformPeaks, String> {
        let token = handle
            .map(|h| h.with(|inner| inner.token.clone()))
            .unwrap_or_default();
        run_blocking_result(move || {
            dsp_compute_waveform(PathBuf::from(path).as_path(), buckets as usize, &token)
                .map(Into::into)
                .map_err(|e| e.to_string())
        })
        .await
    }

    /// Analyzes the stage recording against song sources to build a matched timeline.
    pub async fn analyze_stage(
        req: IsolationJobParams,
        handle: Instance<JobHandle>,
        #[args(event)] on_progress: Callback<ProgressEvent>,
    ) -> Result<StageAnalysis, String> {
        let token = handle.with(|h| h.token.clone());
        let job = req.to_dsp_job();

        #[cfg(not(target_arch = "wasm32"))]
        {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<DspProgressEvent>();

            spawn(async move {
                while let Some(ev) = rx.recv().await {
                    on_progress.post(ev.into());
                }
            });

            run_blocking_result(move || {
                let sender = ThrottledProgressSender::new(tx);
                let cb = |ev: DspProgressEvent| sender.send(ev);
                dsp_analyze_stage(&job, &token, &cb)
                    .map(Into::into)
                    .map_err(|e| e.to_string())
            })
            .await
        }

        #[cfg(target_arch = "wasm32")]
        {
            let queue = Arc::new(Mutex::new(Vec::new()));
            let cb_queue = Arc::clone(&queue);
            let cb = move |ev: DspProgressEvent| {
                cb_queue.lock().unwrap_or_else(|p| p.into_inner()).push(ev);
            };
            let mut yielder = WebProgressYield::new(queue, on_progress, false);
            let res = dsp_analyze_stage_async(&job, &token, &cb, &mut yielder)
                .await
                .map(Into::into)
                .map_err(|e| e.to_string());
            yielder.flush();
            res
        }
    }

    /// Runs the full vocal isolation pipeline (whole-file or segmented) and exports WAV tracks.
    pub async fn run_isolation(
        req: IsolationJobParams,
        handle: Instance<JobHandle>,
        #[args(event)] on_progress: Callback<ProgressEvent>,
    ) -> Result<IsolationResult, String> {
        let token = handle.with(|h| h.token.clone());
        let backing_override = req
            .backing_output_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let job = req.to_dsp_job();
        let analysis = req.analysis.map(Into::into);

        #[cfg(not(target_arch = "wasm32"))]
        {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<DspProgressEvent>();

            spawn(async move {
                while let Some(ev) = rx.recv().await {
                    on_progress.post(ev.into());
                }
            });

            run_blocking_result(move || {
                let started = Instant::now();
                let sender = ThrottledProgressSender::new(tx);
                let cb = |ev: DspProgressEvent| sender.send(ev);
                let mut res = dsp_run_isolation_job(&job, analysis, &token, &cb)
                    .map_err(|e| e.to_string())?;
                apply_backing_override(&job, backing_override, &mut res)?;
                Ok(IsolationResult::from_dsp(
                    res,
                    started.elapsed().as_secs_f64() * 1000.0,
                ))
            })
            .await
        }

        #[cfg(target_arch = "wasm32")]
        {
            let started = Instant::now();
            let queue = Arc::new(Mutex::new(Vec::new()));
            let cb_queue = Arc::clone(&queue);
            let cb = move |ev: DspProgressEvent| {
                cb_queue.lock().unwrap_or_else(|p| p.into_inner()).push(ev);
            };
            let mut yielder = WebProgressYield::new(queue, on_progress, true);
            let mut res = dsp_run_isolation_job_async(&job, analysis, &token, &cb, &mut yielder)
                .await
                .map_err(|e| e.to_string())?;
            yielder.flush();
            apply_backing_override(&job, backing_override, &mut res)?;
            Ok(IsolationResult::from_dsp(
                res,
                started.elapsed().as_secs_f64() * 1000.0,
            ))
        }
    }

    /// Inserts a user-supplied manual clip into `analysis` and rebuilds gaps.
    pub fn add_manual_clip(
        analysis: StageAnalysis,
        clip: TimelineClip,
    ) -> Result<StageAnalysis, String> {
        let dsp_analysis = analysis.into();
        dsp_add_manual_clip(&dsp_analysis, clip.into())
            .map(Into::into)
            .map_err(|e| e.to_string())
    }

    /// Removes a manually added clip at `index` from `analysis` and rebuilds gaps.
    pub fn remove_manual_clip(
        analysis: StageAnalysis,
        index: u32,
    ) -> Result<StageAnalysis, String> {
        let dsp_analysis = analysis.into();
        dsp_remove_manual_clip(&dsp_analysis, index as usize)
            .map(Into::into)
            .map_err(|e| e.to_string())
    }

    /// Edits a clip's enabled flag, stage range, or source range in `analysis`.
    pub fn edit_clip(
        analysis: StageAnalysis,
        index: u32,
        enabled: Option<bool>,
        stage_start: Option<f64>,
        stage_end: Option<f64>,
        source_start: Option<f64>,
        source_end: Option<f64>,
    ) -> Result<StageAnalysis, String> {
        let dsp_analysis = analysis.into();
        let stage_range = match (stage_start, stage_end) {
            (Some(s), Some(e)) => Some((s, e)),
            (None, None) => None,
            _ => return Err("stageStart and stageEnd must both be provided".to_owned()),
        };
        let source_range = match (source_start, source_end) {
            (Some(s), Some(e)) => Some((s, e)),
            (None, None) => None,
            _ => return Err("sourceStart and sourceEnd must both be provided".to_owned()),
        };
        dsp_edit_clip(
            &dsp_analysis,
            index as usize,
            enabled,
            stage_range,
            source_range,
        )
        .map(Into::into)
        .map_err(|e| e.to_string())
    }
}

/// Remote audio search, download, and local cache management via `yt-dlp`.
#[module]
pub struct Downloads;

#[module]
impl Downloads {
    /// Returns whether `text` looks like a URL with a scheme.
    pub fn looks_like_url(text: String) -> bool {
        dsp_looks_like_url(&text)
    }

    /// Checks whether `yt-dlp` and `ffmpeg` are installed and callable.
    pub async fn tools_available() -> Result<DownloadToolsStatus, String> {
        run_blocking(|| dsp_tools_available().into()).await
    }

    /// Lists all existing cached downloads from the app's downloads directory.
    pub async fn list_cache() -> Result<Vec<CachedTrack>, String> {
        let dir = downloads_dir();
        run_blocking(move || {
            let cache = DownloadCache::new(dir);
            cache.entries().iter().cloned().map(Into::into).collect()
        })
        .await
    }

    /// Looks up a previously downloaded track matching `url` or its video ID.
    pub async fn find_cached(url: String) -> Result<Option<CachedTrack>, String> {
        let dir = downloads_dir();
        run_blocking(move || {
            let cache = DownloadCache::new(dir);
            cache.find(&url).cloned().map(Into::into)
        })
        .await
    }

    /// Removes `path` from the download cache index and optionally deletes the file.
    pub async fn forget_cached(path: String, delete_file: bool) -> Result<(), String> {
        let dir = downloads_dir();
        run_blocking_result(move || {
            let mut cache = DownloadCache::new(dir);
            cache
                .forget(PathBuf::from(path).as_path(), delete_file)
                .map_err(|e| e.to_string())
        })
        .await
    }

    /// Searches YouTube or YouTube Music for matching audio tracks.
    /// Pass an optional `JobHandle` to cancel in-flight searches cooperatively.
    pub async fn search(
        query: String,
        limit: u32,
        youtube_music: bool,
        cookies: CookieBrowser,
        keyring: CookieKeyring,
        handle: Option<Instance<JobHandle>>,
    ) -> Result<Vec<TrackInfo>, String> {
        let token = handle
            .map(|h| h.with(|inner| inner.token.clone()))
            .unwrap_or_default();
        run_blocking_result(move || {
            dsp_search_cancellable(
                &query,
                limit as usize,
                cookies.into(),
                keyring.into(),
                youtube_music,
                &token,
            )
            .map(|tracks| tracks.into_iter().map(Into::into).collect())
            .map_err(|e| e.to_string())
        })
        .await
    }

    /// Downloads best audio for `url`, updates the cache index, and streams progress events.
    pub async fn fetch_track(
        url: String,
        cookies: CookieBrowser,
        keyring: CookieKeyring,
        handle: Instance<JobHandle>,
        #[args(event)] on_progress: Callback<ProgressEvent>,
    ) -> Result<CachedTrack, String> {
        let dir = downloads_dir();
        let token = handle.with(|h| h.token.clone());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<DspProgressEvent>();

        spawn(async move {
            while let Some(ev) = rx.recv().await {
                on_progress.post(ev.into());
            }
        });

        run_blocking_result(move || {
            let sender = ThrottledProgressSender::new(tx);
            let cb = |ev: DspProgressEvent| sender.send(ev);
            let fetched = dsp_fetch(&url, &dir, &token, &cb, cookies.into(), keyring.into())
                .map_err(|e| e.to_string())?;
            let mut cache = DownloadCache::new(dir);
            cache
                .remember(fetched)
                .map(Into::into)
                .map_err(|e| e.to_string())
        })
        .await
    }

    /// Whether an Apple Music `media-user-token` is stored in the OS credential store.
    pub async fn has_media_user_token() -> Result<bool, String> {
        let store = media_token_store();
        run_blocking_result(move || store.is_configured().map_err(|e| e.to_string())).await
    }

    /// Stores the Apple Music `media-user-token` securely and persistently.
    pub async fn set_media_user_token(token: String) -> Result<(), String> {
        let store = media_token_store();
        run_blocking_result(move || store.set(&token).map_err(|e| e.to_string())).await
    }

    /// Removes the stored Apple Music `media-user-token`.
    pub async fn clear_media_user_token() -> Result<(), String> {
        let store = media_token_store();
        run_blocking_result(move || store.clear().map_err(|e| e.to_string())).await
    }

    /// Searches Apple Music's catalog using the stored `media-user-token`.
    pub async fn search_apple_music(
        query: String,
        limit: u32,
        handle: Option<Instance<JobHandle>>,
    ) -> Result<Vec<TrackInfo>, String> {
        let token = handle
            .map(|h| h.with(|inner| inner.token.clone()))
            .unwrap_or_default();
        let store = media_token_store();
        run_blocking_result(move || {
            let media_token = store
                .get()
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "Apple Music media-user-token is not configured".to_string())?;
            dsp_search_apple_music(&query, limit as usize, &media_token, &token)
                .map(|tracks| tracks.into_iter().map(Into::into).collect())
                .map_err(|e| e.to_string())
        })
        .await
    }

    /// Downloads a lossless Apple Music track through wrapper-lite and the stored
    /// `media-user-token`, updating the download cache index.
    pub async fn fetch_apple_music_track(
        url: String,
        wrapper_url: String,
        handle: Instance<JobHandle>,
        #[args(event)] on_progress: Callback<ProgressEvent>,
    ) -> Result<CachedTrack, String> {
        let dir = downloads_dir();
        let store = media_token_store();
        let token = handle.with(|h| h.token.clone());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<DspProgressEvent>();

        spawn(async move {
            while let Some(ev) = rx.recv().await {
                on_progress.post(ev.into());
            }
        });

        run_blocking_result(move || {
            let media_token = store
                .get()
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "Apple Music media-user-token is not configured".to_string())?;
            let sender = ThrottledProgressSender::new(tx);
            let cb = |ev: DspProgressEvent| sender.send(ev);
            let fetched =
                dsp_fetch_apple_music(&url, &dir, &wrapper_url, &media_token, &token, &cb)
                    .map_err(|e| e.to_string())?;
            let mut cache = DownloadCache::new(dir);
            cache
                .remember(fetched)
                .map(Into::into)
                .map_err(|e| e.to_string())
        })
        .await
    }
}

type StateListeners = Rc<RefCell<Vec<(u64, Callback<PlaybackState>)>>>;

/// Synchronized multi-track audio preview player for instant A/B/C track comparison.
#[class]
pub struct AudioPlayer {
    inner: Arc<Mutex<DspAudioPlayer>>,
    listeners: StateListeners,
    next_listener_id: u64,
}

impl AudioPlayer {
    fn snapshot(&self) -> PlaybackState {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        guard.state().into()
    }

    fn with_player(&self, f: impl FnOnce(&DspAudioPlayer)) {
        let state = {
            let guard = self
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            f(&guard);
            guard.state().into()
        };
        self.emit_state(state);
    }

    fn with_player_mut(&self, f: impl FnOnce(&mut DspAudioPlayer)) -> PlaybackState {
        let state: PlaybackState = {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            f(&mut guard);
            guard.state().into()
        };
        self.emit_state(state.clone());
        state
    }

    fn emit_state(&self, state: PlaybackState) {
        let listeners: Vec<Callback<PlaybackState>> = self
            .listeners
            .borrow()
            .iter()
            .map(|(_, cb)| cb.clone())
            .collect();
        for cb in listeners {
            cb.post(state.clone());
        }
    }
}

#[class]
impl AudioPlayer {
    /// Creates an unloaded synchronized A/B/C preview player.
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(DspAudioPlayer::new())),
            listeners: Rc::new(RefCell::new(Vec::new())),
            next_listener_id: 1,
        }
    }

    /// Loads up to three aligned tracks (stage, live vocal, backing) for instant switching.
    /// Decoding and resampling run outside the player lock so UI transport calls never block.
    pub async fn load_tracks(
        this: Instance<Self>,
        stage: Option<String>,
        vocal: Option<String>,
        backing: Option<String>,
    ) -> Result<PlaybackState, String> {
        let inner = this.with(|player| Arc::clone(&player.inner));
        let state: PlaybackState = run_blocking_result(move || {
            let stage_path = stage.map(PathBuf::from);
            let vocal_path = vocal.map(PathBuf::from);
            let backing_path = backing.map(PathBuf::from);
            let cached_stage = {
                let guard = inner.lock().unwrap_or_else(|poison| poison.into_inner());
                guard.cached_stage_for(stage_path.as_deref())
            };
            let prepared = DspAudioPlayer::prepare_tracks_reusing_stage(
                stage_path.as_deref(),
                vocal_path.as_deref(),
                backing_path.as_deref(),
                cached_stage,
            )
            .map_err(|e| e.to_string())?;
            let mut guard = inner.lock().unwrap_or_else(|poison| poison.into_inner());
            Ok(guard.swap_tracks(prepared).into())
        })
        .await?;
        this.with(|player| player.emit_state(state.clone()));
        Ok(state)
    }

    /// Switches the audible preview slot without interrupting playback position.
    pub fn set_active_track(&self, track: TrackSlot) {
        self.with_player(|p| p.set_active_track(track.into()));
    }

    /// Starts or resumes synchronized playback.
    pub fn play(&self) {
        self.with_player_mut(DspAudioPlayer::play);
    }

    /// Pauses playback at the current frame.
    pub fn pause(&self) {
        self.with_player_mut(DspAudioPlayer::pause);
    }

    /// Toggles between playing and paused states.
    pub fn toggle(&self) {
        self.with_player_mut(DspAudioPlayer::toggle);
    }

    /// Releases all loaded track buffers and closes the hardware audio stream.
    pub fn unload(&self) -> PlaybackState {
        self.with_player_mut(|p| {
            let _ = p.unload();
        })
    }

    /// Seeks all loaded tracks to `seconds`.
    pub fn seek(&self, seconds: f64) {
        self.with_player(|p| p.seek(seconds));
    }

    /// Sets playback volume in `[0, 1]`.
    pub fn set_volume(&self, volume: f64) {
        self.with_player(|p| p.set_volume(volume as f32));
    }

    /// Mutes or unmutes playback output.
    pub fn set_muted(&self, muted: bool) {
        self.with_player(|p| p.set_muted(muted));
    }

    /// Sets a sample-accurate A/B loop range in seconds. Pass `null` for either
    /// bound to disable looping.
    pub fn set_loop_range(&self, start_sec: Option<f64>, end_sec: Option<f64>) {
        self.with_player(|p| p.set_loop_range(start_sec, end_sec));
    }

    /// Returns the current playback state snapshot.
    pub fn state(&self) -> PlaybackState {
        self.snapshot()
    }

    /// Subscribes to playback state changes and returns a stop function.
    pub fn on_state_change(&mut self, #[args(state)] listener: Callback<PlaybackState>) -> Stop {
        let id = self.next_listener_id;
        self.next_listener_id += 1;
        self.listeners.borrow_mut().push((id, listener));
        let listeners = Rc::clone(&self.listeners);
        Stop::new(move || {
            listeners
                .borrow_mut()
                .retain(|(entry_id, _)| *entry_id != id);
        })
    }
}

impl Default for AudioPlayer {
    fn default() -> Self {
        Self::new()
    }
}
