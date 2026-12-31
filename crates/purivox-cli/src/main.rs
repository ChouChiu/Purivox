mod bench;
mod eval;
mod i18n;
mod rng;

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;

use clap::{Args, Parser, Subcommand, ValueEnum};
use purivox_dsp::error::PurivoxError;
use purivox_dsp::fetch_audio::{
    CookieBrowser, CookieKeyring, DEFAULT_WRAPPER_URL, DownloadCache, MediaUserTokenStore,
    SEARCH_LIMIT, fetch, fetch_apple_music, looks_like_apple_music_url, looks_like_url, search,
    tools_available,
};
use purivox_dsp::reference_removal::{
    DEFAULT_SIGMA, DEFAULT_STRENGTH, IsolationJob, OutputTracks, run_isolation_job,
};
use purivox_dsp::shared::{
    CancellationToken, ProgressEvent, compute_waveform, create_pcm_audio, probe_audio,
    write_wav_atomic,
};

use crate::i18n::{Lang, format_error, format_progress};

#[derive(Debug, Parser)]
#[command(
    name = "purivox",
    version,
    about = "Reference-guided vocal isolation for stage and live recordings"
)]
struct Cli {
    /// Run a self-test verifying DSP, audio I/O, and pipeline integrity.
    #[arg(long, hide = true)]
    selftest: bool,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Reference-guided vocal isolation (one or more song sources).
    Mr(MrArgs),
    /// Search or download audio via yt-dlp.
    Fetch(FetchArgs),
    /// Run the synthetic DSP cancellation & alignment evaluation suite.
    Eval(EvalArgs),
    /// Run the phase-by-phase timing & peak RSS benchmark.
    Bench(BenchArgs),
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum TracksArg {
    Vocal,
    Backing,
    Both,
}

impl From<TracksArg> for OutputTracks {
    fn from(v: TracksArg) -> Self {
        match v {
            TracksArg::Vocal => OutputTracks::Vocal,
            TracksArg::Backing => OutputTracks::Backing,
            TracksArg::Both => OutputTracks::Both,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CookieBrowserArg {
    None,
    Brave,
    Chrome,
    Chromium,
    Edge,
    Firefox,
    Opera,
    Safari,
    Vivaldi,
    Whale,
}

impl From<CookieBrowserArg> for CookieBrowser {
    fn from(v: CookieBrowserArg) -> Self {
        match v {
            CookieBrowserArg::None => CookieBrowser::None,
            CookieBrowserArg::Brave => CookieBrowser::Brave,
            CookieBrowserArg::Chrome => CookieBrowser::Chrome,
            CookieBrowserArg::Chromium => CookieBrowser::Chromium,
            CookieBrowserArg::Edge => CookieBrowser::Edge,
            CookieBrowserArg::Firefox => CookieBrowser::Firefox,
            CookieBrowserArg::Opera => CookieBrowser::Opera,
            CookieBrowserArg::Safari => CookieBrowser::Safari,
            CookieBrowserArg::Vivaldi => CookieBrowser::Vivaldi,
            CookieBrowserArg::Whale => CookieBrowser::Whale,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CookieKeyringArg {
    Auto,
    #[value(name = "GNOMEKEYRING", alias = "gnomeKeyring")]
    GnomeKeyring,
    #[value(name = "KWALLET6", alias = "kwallet6")]
    Kwallet6,
    #[value(name = "KWALLET5", alias = "kwallet5")]
    Kwallet5,
    #[value(name = "KWALLET", alias = "kwallet")]
    Kwallet,
    #[value(name = "BASICTEXT", alias = "basicText")]
    BasicText,
}

impl From<CookieKeyringArg> for CookieKeyring {
    fn from(v: CookieKeyringArg) -> Self {
        match v {
            CookieKeyringArg::Auto => CookieKeyring::Auto,
            CookieKeyringArg::GnomeKeyring => CookieKeyring::GnomeKeyring,
            CookieKeyringArg::Kwallet6 => CookieKeyring::Kwallet6,
            CookieKeyringArg::Kwallet5 => CookieKeyring::Kwallet5,
            CookieKeyringArg::Kwallet => CookieKeyring::Kwallet,
            CookieKeyringArg::BasicText => CookieKeyring::BasicText,
        }
    }
}

fn parse_sigma(raw: &str) -> std::result::Result<u32, String> {
    if raw.eq_ignore_ascii_case("auto") {
        Ok(0)
    } else {
        raw.parse::<u32>()
            .map_err(|_| format!("invalid sigma '{raw}': expected auto, 1, 3, 8, or 16"))
    }
}

#[derive(Debug, Args)]
struct MrArgs {
    /// Stage / live recording path.
    stage: PathBuf,
    /// One or more song sources followed by the output WAV path.
    #[arg(required = true, num_args = 2.., value_name = "SOURCE... OUTPUT")]
    sources_and_output: Vec<PathBuf>,
    /// Cancellation strength (0..100).
    #[arg(long, default_value_t = DEFAULT_STRENGTH)]
    strength: u32,
    /// Adaptive smoothing context window in seconds (auto, 1, 3, 8, or 16).
    #[arg(long, default_value = "auto", value_parser = parse_sigma)]
    sigma: u32,
    /// Enable automatic time/drift alignment.
    #[arg(long, default_value_t = true, action = clap::ArgAction::Set, num_args = 0..=1, default_missing_value = "true")]
    align: bool,
    /// Disable automatic alignment.
    #[arg(long = "no-align", conflicts_with = "align")]
    no_align: bool,
    /// Compatibility flag (multi-source stacking is now enabled automatically).
    #[arg(long, default_value_t = false, hide = true)]
    stack: bool,
    /// Output tracks to export.
    #[arg(long, value_enum, default_value_t = TracksArg::Vocal)]
    tracks: TracksArg,
    /// Optional explicit output path for the backing track.
    #[arg(long)]
    backing: Option<PathBuf>,
    /// Interface language for progress and diagnostics.
    #[arg(long, value_enum, default_value_t = Lang::ZhCn)]
    lang: Lang,
}

#[derive(Debug, Args)]
struct FetchArgs {
    /// A URL to download, or keywords to search for.
    query: Option<String>,
    /// Save directory (defaults to Purivox data downloads folder).
    #[arg(long)]
    out: Option<PathBuf>,
    /// Number of search results to list.
    #[arg(long)]
    limit: Option<usize>,
    /// Download the N-th search result (1-based).
    #[arg(long)]
    pick: Option<usize>,
    /// Search YouTube Music songs instead of YouTube videos.
    #[arg(long)]
    music: bool,
    /// List cached downloads.
    #[arg(long)]
    list: bool,
    /// Read cookies from this browser.
    #[arg(long = "cookies", alias = "cookies-browser", value_enum, default_value_t = CookieBrowserArg::None)]
    cookies: CookieBrowserArg,
    /// Keyring backend for decrypting browser cookies.
    #[arg(long = "keyring", alias = "cookies-keyring", value_enum, default_value_t = CookieKeyringArg::Auto)]
    keyring: CookieKeyringArg,
    /// wrapper-lite service URL used for lossless Apple Music downloads.
    #[arg(long = "wrapper-url", default_value = DEFAULT_WRAPPER_URL)]
    wrapper_url: String,
    /// Interface language for progress output.
    #[arg(long, value_enum, default_value_t = Lang::ZhCn)]
    lang: Lang,
}

#[derive(Debug, Args)]
struct EvalArgs {
    #[arg(long, default_value_t = 100)]
    strength: u32,
    #[arg(long, default_value = "auto", value_parser = parse_sigma)]
    sigma: u32,
}

#[derive(Debug, Args)]
struct BenchArgs {
    #[arg(long, default_value_t = 180)]
    seconds: usize,
    #[arg(long, default_value = "auto", value_parser = parse_sigma)]
    sigma: u32,
    #[arg(long, default_value_t = DEFAULT_STRENGTH)]
    strength: u32,
    #[arg(long = "no-align")]
    no_align: bool,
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

fn default_download_dir() -> PathBuf {
    if let Some(root) = platform_data_root() {
        let primary = root.join("purivox").join("downloads");
        if primary.join("downloads.json").is_file() {
            return primary;
        }
        // Reuse existing download cache from Purivox desktop (Qt legacy or NSH app).
        for rel in [
            Path::new("Purivox").join("Purivox").join("downloads"),
            Path::new("Purivox").join("downloads"),
            Path::new("top.wwchun.purivox").join("downloads"),
        ] {
            let candidate = root.join(rel);
            if candidate.join("downloads.json").is_file() {
                return candidate;
            }
        }
        return primary;
    }

    PathBuf::from("downloads")
}

fn secrets_dir() -> PathBuf {
    if let Some(root) = platform_data_root() {
        for rel in [
            Path::new("Purivox").join("Purivox").join("secrets"),
            Path::new("Purivox").join("secrets"),
            Path::new("top.wwchun.purivox").join("secrets"),
        ] {
            let candidate = root.join(rel);
            if candidate.join("media-user-token").is_file() {
                return candidate;
            }
        }
        return root.join("purivox").join("secrets");
    }
    PathBuf::from("secrets")
}

fn move_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    match std::fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(_) => {
            std::fs::copy(src, dst)?;
            std::fs::remove_file(src)?;
            Ok(())
        }
    }
}

struct ProgressPrinter {
    is_tty: bool,
    last_line: String,
    last_width: usize,
}

impl ProgressPrinter {
    fn new() -> Self {
        Self {
            is_tty: std::io::stderr().is_terminal(),
            last_line: String::new(),
            last_width: 0,
        }
    }

    fn print(&mut self, line: &str) {
        if self.last_line == line {
            return;
        }
        let mut err = std::io::stderr().lock();
        if self.is_tty {
            let cur_width = line.chars().count();
            let pad = self.last_width.saturating_sub(cur_width);
            let _ = write!(err, "\r{line}{}", " ".repeat(pad));
            let _ = err.flush();
            self.last_width = cur_width;
        } else {
            let _ = writeln!(err, "{line}");
        }
        self.last_line.clear();
        self.last_line.push_str(line);
    }

    fn finish(&mut self) {
        if self.is_tty && self.last_width > 0 {
            let mut err = std::io::stderr().lock();
            let _ = writeln!(err);
            self.last_width = 0;
        }
    }
}

pub(crate) fn exit_code_for_error(err: &PurivoxError) -> u8 {
    match err {
        PurivoxError::Cancelled => 130,
        PurivoxError::NotFound(_)
        | PurivoxError::InvalidArgument(_)
        | PurivoxError::DownloadUnavailable(_) => 2,
        _ => 1,
    }
}

fn run_selftest() -> i32 {
    let Ok(dir) = tempfile::tempdir() else {
        eprintln!("selftest: failed to create temp dir");
        return 1;
    };
    let sr = 16_000u32;
    let frames = sr as usize * 2;
    let Ok(mut stage) = create_pcm_audio(2, frames, sr, 16) else {
        return 1;
    };
    let Ok(mut source) = create_pcm_audio(2, frames, sr, 16) else {
        return 1;
    };
    for i in 0..frames {
        let t = i as f32 / sr as f32;
        let acc = 0.25 * (2.0 * std::f32::consts::PI * 220.0 * t).sin();
        let voc = 0.20 * (2.0 * std::f32::consts::PI * 440.0 * t).sin();
        stage.channel_mut(0)[i] = acc + voc;
        stage.channel_mut(1)[i] = 0.9 * acc + voc;
        source.channel_mut(0)[i] = acc;
        source.channel_mut(1)[i] = 0.9 * acc;
    }
    let token = CancellationToken::new();
    let stage_path = dir.path().join("stage.wav");
    let source_path = dir.path().join("source.wav");
    let out_path = dir.path().join("vocal.wav");
    if let Err(e) = write_wav_atomic(&stage_path, &stage, &token) {
        eprintln!("selftest write stage failed: {e}");
        return 1;
    }
    if let Err(e) = write_wav_atomic(&source_path, &source, &token) {
        eprintln!("selftest write source failed: {e}");
        return 1;
    }
    let probe = probe_audio(&stage_path);
    if !probe.supported || probe.sample_rate != sr {
        eprintln!("selftest probe failed");
        return 1;
    }
    if compute_waveform(&stage_path, 64, &token).is_err() {
        eprintln!("selftest waveform failed");
        return 1;
    }
    let job = IsolationJob {
        stage: stage_path,
        sources: vec![source_path],
        output: out_path.clone(),
        strength: DEFAULT_STRENGTH,
        sigma: DEFAULT_SIGMA,
        auto_align: false,
        tracks: OutputTracks::Both,
        stack: false,
    };
    match run_isolation_job(&job, None, &token, &|_| {}) {
        Ok(res) if res.outputs.len() == 2 && res.outputs.iter().all(|p| p.is_file()) => {
            println!("selftest ok (purivox {})", env!("CARGO_PKG_VERSION"));
            0
        }
        Ok(_) => {
            eprintln!("selftest: unexpected outputs");
            1
        }
        Err(e) => {
            eprintln!("selftest failed: {e}");
            1
        }
    }
}

fn run_mr(args: MrArgs, token: &CancellationToken) -> u8 {
    let mut items = args.sources_and_output;
    let Some(output) = items.pop() else {
        eprintln!("error: missing output path");
        return 2;
    };
    let sources = items;
    let tracks: OutputTracks = args.tracks.into();
    if args.backing.is_some() && matches!(tracks, OutputTracks::Vocal) {
        eprintln!("warning: --backing is ignored when --tracks is vocal");
    }
    let auto_align = if args.no_align { false } else { args.align };
    let job = IsolationJob {
        stage: args.stage,
        sources,
        output,
        strength: args.strength,
        sigma: args.sigma,
        auto_align,
        tracks,
        stack: args.stack,
    };
    let lang = args.lang;
    let printer = Mutex::new(ProgressPrinter::new());
    let run_res = run_isolation_job(&job, None, token, &|ev| {
        let line = format!("[{:3}%] {}", ev.value, format_progress(lang, &ev));
        if let Ok(mut p) = printer.lock() {
            p.print(&line);
        }
    });
    if let Ok(mut p) = printer.lock() {
        p.finish();
    }
    match run_res {
        Ok(mut res) => {
            if let Some(custom_backing) = args.backing {
                let backing_idx = match tracks {
                    OutputTracks::Backing => Some(0),
                    OutputTracks::Both => Some(1),
                    OutputTracks::Vocal => None,
                };
                if let Some(idx) = backing_idx
                    && let Some(generated) = res.outputs.get(idx).cloned()
                    && generated != custom_backing
                {
                    if let Some(parent) = custom_backing.parent()
                        && !parent.as_os_str().is_empty()
                        && let Err(e) = std::fs::create_dir_all(parent)
                    {
                        eprintln!("error creating backing output directory: {e}");
                        return 1;
                    }
                    if let Err(e) = move_file(&generated, &custom_backing) {
                        eprintln!("error moving backing track: {e}");
                        return 1;
                    }
                    res.outputs[idx] = custom_backing;
                }
            }
            for out in &res.outputs {
                println!("{}", out.display());
            }
            0
        }
        Err(e) => {
            eprintln!("error: {}", format_error(lang, &e));
            exit_code_for_error(&e)
        }
    }
}

fn run_fetch(args: FetchArgs, token: &CancellationToken) -> u8 {
    let cache_dir = default_download_dir();
    let mut cache = DownloadCache::new(cache_dir);
    if args.list {
        for entry in cache.entries() {
            println!("{}\t{}", entry.track.title, entry.path.display());
        }
        return 0;
    }
    let query = args.query.unwrap_or_default().trim().to_string();
    if query.is_empty() {
        eprintln!("error: fetch needs a link, keywords, or --list");
        return 2;
    }
    let cookies: CookieBrowser = args.cookies.into();
    let keyring: CookieKeyring = args.keyring.into();

    let url = if looks_like_url(&query) {
        query
    } else {
        let limit = args.limit.unwrap_or(SEARCH_LIMIT);
        let results = match search(&query, limit, cookies, keyring, args.music) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("error: {e}");
                return exit_code_for_error(&e);
            }
        };
        if results.is_empty() {
            eprintln!("error: nothing was found for {query}");
            return 2;
        }
        let Some(pick) = args.pick else {
            for (idx, track) in results.iter().enumerate() {
                println!(
                    "{}\t{}\t{}\t{}",
                    idx + 1,
                    track.title,
                    track.credit(),
                    track.url
                );
            }
            return 0;
        };
        if pick == 0 || pick > results.len() {
            eprintln!("error: --pick must be between 1 and {}", results.len());
            return 2;
        }
        results[pick - 1].url.clone()
    };

    if let Some(cached) = cache.find(&url) {
        println!("{}", cached.path.display());
        return 0;
    }

    let dir = args.out.unwrap_or_else(|| cache.directory().to_path_buf());
    let lang = args.lang;
    let printer = Mutex::new(ProgressPrinter::new());
    let progress = |ev: ProgressEvent| {
        let line = format!("[{:3}%] {}", ev.value, format_progress(lang, &ev));
        if let Ok(mut p) = printer.lock() {
            p.print(&line);
        }
    };
    let fetch_res = if looks_like_apple_music_url(&url) {
        let store = MediaUserTokenStore::new(secrets_dir());
        match store.get() {
            Ok(Some(media_token)) => fetch_apple_music(
                &url,
                &dir,
                &args.wrapper_url,
                &media_token,
                token,
                &progress,
            ),
            Ok(None) => {
                eprintln!(
                    "error: Apple Music media-user-token is not configured; save it in Purivox settings first"
                );
                return 2;
            }
            Err(err) => {
                eprintln!("error: {err}");
                return 1;
            }
        }
    } else {
        let tools = tools_available();
        if !tools.ffmpeg {
            eprintln!("warning: ffmpeg not found; keeping downloaded container as-is");
        }
        fetch(&url, &dir, token, &progress, cookies, keyring)
    };
    if let Ok(mut p) = printer.lock() {
        p.finish();
    }
    match fetch_res {
        Ok(fetched) => {
            let path = fetched.path.clone();
            let _ = cache.remember(fetched);
            println!("{}", path.display());
            0
        }
        Err(e) => {
            eprintln!("error: {}", format_error(lang, &e));
            exit_code_for_error(&e)
        }
    }
}

fn main() -> ExitCode {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_target(false)
        .try_init();

    let cli = Cli::parse();
    if cli.selftest {
        return ExitCode::from(run_selftest() as u8);
    }

    let token = CancellationToken::new();
    let ctrlc_token = token.clone();
    let _ = ctrlc::set_handler(move || {
        ctrlc_token.cancel();
    });

    let code = match cli.command {
        Some(Commands::Mr(args)) => run_mr(args, &token),
        Some(Commands::Fetch(args)) => run_fetch(args, &token),
        Some(Commands::Eval(args)) => eval::run_eval(args.strength, args.sigma, &token) as u8,
        Some(Commands::Bench(args)) => bench::run_bench(
            args.seconds,
            args.sigma,
            args.strength,
            !args.no_align,
            &token,
        ) as u8,
        None => {
            println!(
                "purivox {} (run with --help for usage)",
                env!("CARGO_PKG_VERSION")
            );
            0
        }
    };
    ExitCode::from(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mr_defaults_match_dsp_constants() {
        let cli = Cli::try_parse_from(["purivox", "mr", "stage.wav", "src.wav", "out.wav"])
            .expect("parse mr");
        let Some(Commands::Mr(mr)) = cli.command else {
            panic!("expected Mr subcommand");
        };
        assert_eq!(mr.strength, 100);
        assert_eq!(mr.sigma, DEFAULT_SIGMA);
        assert!(mr.align);
        assert!(!mr.no_align);
        assert!(!mr.stack);
        assert_eq!(mr.stage, PathBuf::from("stage.wav"));
        assert_eq!(
            mr.sources_and_output,
            vec![PathBuf::from("src.wav"), PathBuf::from("out.wav")]
        );
    }

    #[test]
    fn mr_flags_and_multi_source_parse() {
        let cli = Cli::try_parse_from([
            "purivox",
            "mr",
            "stage.wav",
            "s1.wav",
            "s2.wav",
            "out.wav",
            "--strength",
            "85",
            "--sigma",
            "8",
            "--no-align",
            "--stack",
            "--tracks",
            "both",
            "--backing",
            "custom_backing.wav",
            "--lang",
            "en_us",
        ])
        .expect("parse mr with flags");
        let Some(Commands::Mr(mr)) = cli.command else {
            panic!("expected Mr subcommand");
        };
        assert_eq!(mr.strength, 85);
        assert_eq!(mr.sigma, 8);
        assert!(mr.no_align);
        assert!(mr.stack);
        assert_eq!(mr.backing, Some(PathBuf::from("custom_backing.wav")));
        assert_eq!(mr.lang, Lang::EnUs);
        assert_eq!(mr.sources_and_output.len(), 3);
    }

    #[test]
    fn exit_codes_match_contract() {
        assert_eq!(exit_code_for_error(&PurivoxError::Cancelled), 130);
        assert_eq!(
            exit_code_for_error(&PurivoxError::NotFound(PathBuf::from("missing.wav"))),
            2
        );
        assert_eq!(
            exit_code_for_error(&PurivoxError::InvalidArgument("warn_same_inputs".into())),
            2
        );
        assert_eq!(
            exit_code_for_error(&PurivoxError::DownloadUnavailable("yt-dlp".into())),
            2
        );
        assert_eq!(
            exit_code_for_error(&PurivoxError::Decode("corrupt".into())),
            1
        );
        assert_eq!(
            exit_code_for_error(&PurivoxError::Encode("disk full".into())),
            1
        );
        assert_eq!(
            exit_code_for_error(&PurivoxError::Internal("bug".into())),
            1
        );
    }

    #[test]
    fn move_file_relocates_contents() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.wav");
        let dst = dir.path().join("b.wav");
        std::fs::write(&src, b"RIFFtest").unwrap();
        move_file(&src, &dst).unwrap();
        assert!(!src.exists());
        assert_eq!(std::fs::read(&dst).unwrap(), b"RIFFtest");
    }
}
