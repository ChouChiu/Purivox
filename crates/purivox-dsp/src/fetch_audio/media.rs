#[cfg(not(target_arch = "wasm32"))]
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
#[cfg(not(target_arch = "wasm32"))]
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::error::{PurivoxError, Result};
#[cfg(not(target_arch = "wasm32"))]
use crate::fetch_audio::cookies::cookies_from_browser_arg;
use crate::fetch_audio::cookies::{CookieBrowser, CookieKeyring};
use crate::shared::progress::{CancellationToken, ProgressFn};
#[cfg(not(target_arch = "wasm32"))]
use crate::shared::progress::{report_progress, report_progress_kv};

pub const SEARCH_LIMIT: usize = 10;
#[cfg(not(target_arch = "wasm32"))]
const FILENAME_TEMPLATE: &str = "%(title).80B [%(id)s].%(ext)s";
#[cfg(not(target_arch = "wasm32"))]
const TRANSFER_CEILING: u8 = 90;
#[cfg(not(target_arch = "wasm32"))]
const YTMUSIC_SEARCH_URL: &str = "https://music.youtube.com/youtubei/v1/search?prettyPrint=false";
/// Innertube filter parameter for YouTube Music "Songs" tab.
#[cfg(not(target_arch = "wasm32"))]
const YTMUSIC_SONGS_PARAMS: &str = "EgWKAQIIAWoMEAMQBBAJEAoQBRAV";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub url: String,
    pub identifier: String,
    pub title: String,
    pub uploader: String,
    pub duration: f64,
    pub artists: Vec<String>,
}

impl Track {
    pub fn credit(&self) -> String {
        if !self.artists.is_empty() {
            self.artists.join(", ")
        } else {
            self.uploader.clone()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FetchedTrack {
    pub track: Track,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolsAvailability {
    pub yt_dlp: bool,
    pub ffmpeg: bool,
}

pub fn looks_like_url(text: &str) -> bool {
    let trimmed = text.trim();
    let Some(pos) = trimmed.find("://") else {
        return false;
    };
    let scheme = &trimmed[..pos];
    !scheme.is_empty()
        && scheme.as_bytes()[0].is_ascii_alphabetic()
        && scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'))
}

#[cfg(not(target_arch = "wasm32"))]
fn command_exists(program: &str, version_arg: &str) -> bool {
    Command::new(program)
        .arg(version_arg)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

pub fn tools_available() -> ToolsAvailability {
    #[cfg(not(target_arch = "wasm32"))]
    {
        ToolsAvailability {
            yt_dlp: command_exists("yt-dlp", "--version"),
            ffmpeg: command_exists("ffmpeg", "-version"),
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        ToolsAvailability {
            yt_dlp: false,
            ffmpeg: false,
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

/// Parses `MM:SS` or `HH:MM:SS` duration strings returned by YouTube Music.
#[cfg(any(not(target_arch = "wasm32"), test))]
fn parse_duration_str(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    if trimmed.is_empty() || !trimmed.contains(':') {
        return None;
    }
    let parts: Vec<&str> = trimmed.split(':').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return None;
    }
    let mut total = 0u64;
    for part in parts {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let val: u64 = part.parse().ok()?;
        total = total.checked_mul(60)?.checked_add(val)?;
    }
    Some(total as f64)
}

#[cfg(any(not(target_arch = "wasm32"), test))]
fn run_page_type(run: &serde_json::Value) -> Option<&str> {
    run.pointer(
        "/navigationEndpoint/browseEndpoint/browseEndpointContextSupportedConfigs/browseEndpointContextMusicConfig/pageType",
    )
    .and_then(|v| v.as_str())
}

#[cfg(any(not(target_arch = "wasm32"), test))]
fn is_separator_text(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.is_empty() || matches!(trimmed, "•" | "&" | "," | "·" | "/")
}

#[cfg(any(not(target_arch = "wasm32"), test))]
fn extract_ytmusic_item(item: &serde_json::Value) -> Option<Track> {
    let video_id = item
        .pointer("/playlistItemData/videoId")
        .or_else(|| item.pointer("/overlay/musicItemThumbnailOverlayRenderer/content/musicPlayButtonRenderer/playNavigationEndpoint/watchEndpoint/videoId"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())?;

    let cols = item.get("flexColumns").and_then(|v| v.as_array())?;
    let title_runs = cols
        .first()?
        .pointer("/musicResponsiveListItemFlexColumnRenderer/text/runs")
        .and_then(|v| v.as_array())?;
    let title: String = title_runs
        .iter()
        .filter_map(|r| r.get("text").and_then(|t| t.as_str()))
        .collect::<String>()
        .trim()
        .to_string();
    if title.is_empty() {
        return None;
    }

    let mut artists: Vec<String> = Vec::new();
    let mut fallback_artists: Vec<String> = Vec::new();
    let mut seen_bullet = false;
    let mut duration = 0.0f64;

    if let Some(meta_runs) = cols
        .get(1)
        .and_then(|c| c.pointer("/musicResponsiveListItemFlexColumnRenderer/text/runs"))
        .and_then(|v| v.as_array())
    {
        for run in meta_runs {
            let Some(text) = run.get("text").and_then(|t| t.as_str()) else {
                continue;
            };
            let trimmed = text.trim();
            if let Some(secs) = parse_duration_str(trimmed) {
                duration = secs;
                continue;
            }
            if run_page_type(run) == Some("MUSIC_PAGE_TYPE_ARTIST") {
                if !trimmed.is_empty() && !artists.iter().any(|a| a == trimmed) {
                    artists.push(trimmed.to_string());
                }
                continue;
            }
            if trimmed == "•" || trimmed == "·" {
                seen_bullet = true;
                continue;
            }
            // Capture unlinked artist names appearing before the first bullet separator
            // (skipping generic type badges like "Song" / "Video").
            if !seen_bullet
                && !is_separator_text(trimmed)
                && run_page_type(run).is_none()
                && !matches!(trimmed, "Song" | "Video" | "Album" | "Single" | "EP")
                && !fallback_artists.iter().any(|a| a == trimmed)
            {
                fallback_artists.push(trimmed.to_string());
            }
        }
    }

    if artists.is_empty() {
        artists = fallback_artists;
    }
    let uploader = artists.join(", ");

    Some(Track {
        url: format!("https://music.youtube.com/watch?v={video_id}"),
        identifier: video_id.to_string(),
        title,
        uploader,
        duration,
        artists,
    })
}

#[cfg(any(not(target_arch = "wasm32"), test))]
fn collect_ytmusic_tracks(value: &serde_json::Value, limit: usize, out: &mut Vec<Track>) {
    if out.len() >= limit {
        return;
    }
    match value {
        serde_json::Value::Object(map) => {
            if let Some(item) = map.get("musicResponsiveListItemRenderer") {
                if let Some(track) = extract_ytmusic_item(item)
                    && !out.iter().any(|t| t.identifier == track.identifier)
                {
                    out.push(track);
                }
                return;
            }
            for v in map.values() {
                collect_ytmusic_tracks(v, limit, out);
                if out.len() >= limit {
                    return;
                }
            }
        }
        serde_json::Value::Array(arr) => {
            for v in arr {
                collect_ytmusic_tracks(v, limit, out);
                if out.len() >= limit {
                    return;
                }
            }
        }
        _ => {}
    }
}

#[cfg(any(not(target_arch = "wasm32"), test))]
fn parse_ytmusic_innertube_response(value: &serde_json::Value, limit: usize) -> Vec<Track> {
    let mut tracks = Vec::with_capacity(limit.min(32));
    collect_ytmusic_tracks(value, limit, &mut tracks);
    tracks
}

#[cfg(not(target_arch = "wasm32"))]
fn search_ytmusic_innertube(
    query: &str,
    limit: usize,
    token: &CancellationToken,
) -> Result<Vec<Track>> {
    token.check()?;
    let payload = serde_json::json!({
        "context": {
            "client": {
                "clientName": "WEB_REMIX",
                "clientVersion": "1.20250101.01.00",
                "hl": "en",
                "gl": "US"
            }
        },
        "query": query,
        "params": YTMUSIC_SONGS_PARAMS
    });

    let config = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(10)))
        .build();
    let agent: ureq::Agent = config.into();
    let mut resp = agent
        .post(YTMUSIC_SEARCH_URL)
        .header("User-Agent", "Mozilla/5.0")
        .header("Origin", "https://music.youtube.com")
        .send_json(&payload)
        .map_err(|e| PurivoxError::DownloadUnavailable(format!("ytmusic search failed: {e}")))?;

    token.check()?;
    let body: serde_json::Value = resp
        .body_mut()
        .read_json()
        .map_err(|e| PurivoxError::DownloadUnavailable(format!("ytmusic response invalid: {e}")))?;
    Ok(parse_ytmusic_innertube_response(&body, limit))
}

#[cfg(not(target_arch = "wasm32"))]
fn parse_track_json(v: &serde_json::Value) -> Option<Track> {
    let url = v
        .get("webpage_url")
        .or_else(|| v.get("url"))
        .and_then(|s| s.as_str())
        .unwrap_or("")
        .to_string();
    let title = v
        .get("title")
        .and_then(|s| s.as_str())
        .unwrap_or("")
        .to_string();
    if url.is_empty() || title.is_empty() {
        return None;
    }
    let identifier = v
        .get("id")
        .and_then(|s| s.as_str())
        .unwrap_or("")
        .to_string();
    let uploader = v
        .get("uploader")
        .or_else(|| v.get("channel"))
        .and_then(|s| s.as_str())
        .unwrap_or("")
        .to_string();
    let duration = v.get("duration").and_then(|d| d.as_f64()).unwrap_or(0.0);
    let artists = v
        .get("artists")
        .and_then(|a| a.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();

    Some(Track {
        url,
        identifier,
        title,
        uploader,
        duration,
        artists,
    })
}

#[cfg(any(not(target_arch = "wasm32"), test))]
fn parse_artists_field(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "NA" {
        return Vec::new();
    }
    trimmed
        .split(", ")
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "NA")
        .map(str::to_string)
        .collect()
}

#[cfg(any(not(target_arch = "wasm32"), test))]
fn parse_done_line(rest: &str, fallback_url: &str) -> Option<(PathBuf, Track)> {
    let parts: Vec<&str> = rest.splitn(7, '|').collect();
    if parts.len() != 7 {
        return None;
    }
    let path = PathBuf::from(parts[0]);
    let title = if parts[6].is_empty() || parts[6] == "NA" {
        path.file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("track")
            .to_string()
    } else {
        parts[6].to_string()
    };
    let track = Track {
        url: if parts[2].is_empty() || parts[2] == "NA" {
            fallback_url.to_string()
        } else {
            parts[2].to_string()
        },
        identifier: if parts[1] == "NA" {
            String::new()
        } else {
            parts[1].to_string()
        },
        title,
        uploader: if parts[3] == "NA" {
            String::new()
        } else {
            parts[3].to_string()
        },
        duration: parts[4].parse().unwrap_or(0.0),
        artists: parse_artists_field(parts[5]),
    };
    Some((path, track))
}

#[cfg(not(target_arch = "wasm32"))]
fn search_via_yt_dlp(
    query: &str,
    limit: usize,
    cookies: CookieBrowser,
    keyring: CookieKeyring,
    youtube_music: bool,
    token: &CancellationToken,
) -> Result<Vec<Track>> {
    token.check()?;
    let target = if youtube_music {
        format!(
            "https://music.youtube.com/search?q={}#songs",
            percent_encode(query)
        )
    } else {
        format!("ytsearch{limit}:{query}")
    };

    let mut cmd = Command::new("yt-dlp");
    cmd.args(["--quiet", "--no-warnings", "--dump-json", "--skip-download"]);
    if youtube_music {
        // yt-dlp's YoutubeMusicSearchURLIE omits artist/uploader/duration under
        // --flat-playlist; resolve track metadata without JS format extraction.
        cmd.args([
            "--ignore-errors",
            "--ignore-no-formats-error",
            "--extractor-args",
            "youtube:player_client=web;player_skip=js",
        ]);
    } else {
        cmd.arg("--flat-playlist");
    }
    cmd.args([
        "--playlist-end",
        &limit.to_string(),
        "--remote-components",
        "ejs:github",
    ]);
    if let Some(cookie_arg) = cookies_from_browser_arg(cookies, keyring) {
        cmd.args(["--cookies-from-browser", &cookie_arg]);
    }
    cmd.arg(&target);
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| PurivoxError::DownloadUnavailable(format!("failed to invoke yt-dlp: {e}")))?;

    let stdout = child.stdout.take().ok_or_else(|| {
        PurivoxError::DownloadUnavailable("failed to capture yt-dlp stdout".into())
    })?;
    let stderr = child.stderr.take();
    let stderr_handle = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(mut err) = stderr {
            let _ = std::io::Read::read_to_string(&mut err, &mut text);
        }
        text
    });

    let mut results = Vec::new();
    let reader = BufReader::new(stdout);
    for line in reader.lines() {
        if token.is_cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            let _ = stderr_handle.join();
            return Err(PurivoxError::Cancelled);
        }
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&line) {
            if youtube_music
                && let Some(ie) = val.get("ie_key").and_then(|s| s.as_str())
                && ie != "Youtube"
            {
                continue;
            }
            if let Some(track) = parse_track_json(&val) {
                results.push(track);
                if results.len() >= limit {
                    let _ = child.kill();
                    break;
                }
            }
        }
    }

    let status = child.wait()?;
    let err_text = stderr_handle.join().unwrap_or_default();

    if token.is_cancelled() {
        return Err(PurivoxError::Cancelled);
    }
    if !status.success() && results.is_empty() {
        let msg = err_text.trim();
        return Err(PurivoxError::DownloadUnavailable(if msg.is_empty() {
            format!("yt-dlp exited with {status}")
        } else {
            msg.to_string()
        }));
    }

    Ok(results)
}

/// Search YouTube or YouTube Music.
pub fn search(
    query: &str,
    limit: usize,
    cookies: CookieBrowser,
    keyring: CookieKeyring,
    youtube_music: bool,
) -> Result<Vec<Track>> {
    search_cancellable(
        query,
        limit,
        cookies,
        keyring,
        youtube_music,
        &CancellationToken::new(),
    )
}

/// Search YouTube or YouTube Music with cooperative cancellation.
pub fn search_cancellable(
    query: &str,
    limit: usize,
    cookies: CookieBrowser,
    keyring: CookieKeyring,
    youtube_music: bool,
    token: &CancellationToken,
) -> Result<Vec<Track>> {
    token.check()?;
    let query = query.trim();
    if query.is_empty() {
        return Err(PurivoxError::InvalidArgument(
            "a search needs something to search for".into(),
        ));
    }

    #[cfg(target_arch = "wasm32")]
    {
        let _ = (limit, cookies, keyring, youtube_music);
        Err(PurivoxError::DownloadUnavailable(
            "audio search is unavailable in the browser".into(),
        ))
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        let limit = limit.max(1);
        if youtube_music {
            match search_ytmusic_innertube(query, limit, token) {
                Ok(tracks) if !tracks.is_empty() => return Ok(tracks),
                Ok(_) => {
                    tracing::debug!("ytmusic innertube returned no tracks; falling back to yt-dlp");
                }
                Err(PurivoxError::Cancelled) => return Err(PurivoxError::Cancelled),
                Err(err) => {
                    tracing::debug!(
                        "ytmusic innertube search failed ({err}); falling back to yt-dlp"
                    );
                }
            }
        }
        search_via_yt_dlp(query, limit, cookies, keyring, youtube_music, token)
    }
}

/// Download best audio via `yt-dlp`, converting to WAV when `ffmpeg` is available.
pub fn fetch(
    url: &str,
    directory: &Path,
    token: &CancellationToken,
    progress: ProgressFn<'_>,
    cookies: CookieBrowser,
    keyring: CookieKeyring,
) -> Result<FetchedTrack> {
    token.check()?;

    #[cfg(target_arch = "wasm32")]
    {
        let _ = (url, directory, progress, cookies, keyring);
        Err(PurivoxError::DownloadUnavailable(
            "audio download is unavailable in the browser".into(),
        ))
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        std::fs::create_dir_all(directory)?;
        report_progress(progress, 0, "download_resolving");

        let has_ffmpeg = command_exists("ffmpeg", "-version");
        let out_template = directory.join(FILENAME_TEMPLATE);
        let out_tmpl_str = out_template.to_string_lossy().to_string();

        let mut cmd = Command::new("yt-dlp");
        cmd.args([
            "--no-warnings",
            "--no-playlist",
            "--newline",
            "--format",
            "bestaudio/best",
            "--output",
            &out_tmpl_str,
            "--remote-components",
            "ejs:github",
            "--progress-template",
            "download:PURIVOX_PROG|%(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.total_bytes_estimate)s|%(info.title)s",
            "--print",
            "after_move:PURIVOX_DONE|%(filepath)s|%(id)s|%(webpage_url)s|%(uploader)s|%(duration)s|%(artists|, )s|%(title)s",
        ]);
        if has_ffmpeg {
            cmd.args(["-x", "--audio-format", "wav"]);
        }
        if let Some(cookie_arg) = cookies_from_browser_arg(cookies, keyring) {
            cmd.args(["--cookies-from-browser", &cookie_arg]);
        }
        cmd.arg(url);
        cmd.stdin(Stdio::null());
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());

        let mut child = cmd.spawn().map_err(|e| {
            PurivoxError::DownloadUnavailable(format!("failed to start yt-dlp: {e}"))
        })?;

        let stdout = child.stdout.take().ok_or_else(|| {
            PurivoxError::DownloadUnavailable("failed to capture yt-dlp stdout".into())
        })?;
        let stderr = child.stderr.take();
        let stderr_handle = std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut err) = stderr {
                let _ = std::io::Read::read_to_string(&mut err, &mut text);
            }
            text
        });

        let mut final_path: Option<PathBuf> = None;
        let mut final_track: Option<Track> = None;

        let reader = BufReader::new(stdout);
        for line in reader.lines() {
            if token.is_cancelled() {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stderr_handle.join();
                return Err(PurivoxError::Cancelled);
            }
            let Ok(line) = line else { break };
            if let Some(rest) = line.strip_prefix("PURIVOX_PROG|") {
                let parts: Vec<&str> = rest.splitn(4, '|').collect();
                if parts.len() == 4 {
                    let done: f64 = parts[0].parse().unwrap_or(0.0);
                    let total: f64 = parts[1]
                        .parse()
                        .ok()
                        .or_else(|| parts[2].parse().ok())
                        .unwrap_or(0.0);
                    if total > 0.0 {
                        let pct = ((done / total) * TRANSFER_CEILING as f64)
                            .clamp(0.0, TRANSFER_CEILING as f64)
                            as u8;
                        let name = if parts[3].is_empty() || parts[3] == "NA" {
                            url.to_string()
                        } else {
                            parts[3].to_string()
                        };
                        report_progress_kv(progress, pct, "download_progress", &[("name", name)]);
                    }
                }
            } else if let Some(rest) = line.strip_prefix("PURIVOX_DONE|")
                && let Some((path, track)) = parse_done_line(rest, url)
            {
                final_path = Some(path);
                final_track = Some(track);
            }
        }

        let status = child.wait()?;
        let err_text = stderr_handle.join().unwrap_or_default();

        if token.is_cancelled() {
            return Err(PurivoxError::Cancelled);
        }
        if !status.success() {
            let msg = err_text.trim();
            return Err(PurivoxError::DownloadUnavailable(if msg.is_empty() {
                format!("yt-dlp exited with {status}")
            } else {
                msg.to_string()
            }));
        }

        let (path, track) = match (final_path, final_track) {
            (Some(p), Some(t)) => (p, t),
            _ => {
                return Err(PurivoxError::DownloadUnavailable(format!(
                    "nothing was downloaded from {url}"
                )));
            }
        };

        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        report_progress_kv(progress, 100, "download_saved", &[("name", name)]);

        Ok(FetchedTrack { track, path })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_duration_strings() {
        assert_eq!(parse_duration_str("2:34"), Some(154.0));
        assert_eq!(parse_duration_str("1:02:03"), Some(3723.0));
        assert_eq!(parse_duration_str("0:00"), Some(0.0));
        assert_eq!(parse_duration_str("116M plays"), None);
        assert_eq!(parse_duration_str(""), None);
    }

    #[test]
    fn parses_ytmusic_innertube_songs() {
        let payload = serde_json::json!({
            "contents": {
                "tabbedSearchResultsRenderer": {
                    "tabs": [{
                        "tabRenderer": {
                            "content": {
                                "sectionListRenderer": {
                                    "contents": [{
                                        "musicShelfRenderer": {
                                            "contents": [
                                                {
                                                    "musicResponsiveListItemRenderer": {
                                                        "playlistItemData": { "videoId": "HfVIsd1rR_E" },
                                                        "flexColumns": [
                                                            {
                                                                "musicResponsiveListItemFlexColumnRenderer": {
                                                                    "text": { "runs": [{ "text": "XOXZ" }] }
                                                                }
                                                            },
                                                            {
                                                                "musicResponsiveListItemFlexColumnRenderer": {
                                                                    "text": {
                                                                        "runs": [
                                                                            {
                                                                                "text": "IVE",
                                                                                "navigationEndpoint": {
                                                                                    "browseEndpoint": {
                                                                                        "browseEndpointContextSupportedConfigs": {
                                                                                            "browseEndpointContextMusicConfig": {
                                                                                                "pageType": "MUSIC_PAGE_TYPE_ARTIST"
                                                                                            }
                                                                                        }
                                                                                    }
                                                                                }
                                                                            },
                                                                            { "text": " • " },
                                                                            {
                                                                                "text": "IVE SECRET",
                                                                                "navigationEndpoint": {
                                                                                    "browseEndpoint": {
                                                                                        "browseEndpointContextSupportedConfigs": {
                                                                                            "browseEndpointContextMusicConfig": {
                                                                                                "pageType": "MUSIC_PAGE_TYPE_ALBUM"
                                                                                            }
                                                                                        }
                                                                                    }
                                                                                }
                                                                            },
                                                                            { "text": " • " },
                                                                            { "text": "2:34" }
                                                                        ]
                                                                    }
                                                                }
                                                            }
                                                        ]
                                                    }
                                                },
                                                {
                                                    "musicResponsiveListItemRenderer": {
                                                        "playlistItemData": { "videoId": "DiTd771WumE" },
                                                        "flexColumns": [
                                                            {
                                                                "musicResponsiveListItemFlexColumnRenderer": {
                                                                    "text": { "runs": [{ "text": "APT." }] }
                                                                }
                                                            },
                                                            {
                                                                "musicResponsiveListItemFlexColumnRenderer": {
                                                                    "text": {
                                                                        "runs": [
                                                                            {
                                                                                "text": "ROSÉ",
                                                                                "navigationEndpoint": {
                                                                                    "browseEndpoint": {
                                                                                        "browseEndpointContextSupportedConfigs": {
                                                                                            "browseEndpointContextMusicConfig": {
                                                                                                "pageType": "MUSIC_PAGE_TYPE_ARTIST"
                                                                                            }
                                                                                        }
                                                                                    }
                                                                                }
                                                                            },
                                                                            { "text": " & " },
                                                                            {
                                                                                "text": "Bruno Mars",
                                                                                "navigationEndpoint": {
                                                                                    "browseEndpoint": {
                                                                                        "browseEndpointContextSupportedConfigs": {
                                                                                            "browseEndpointContextMusicConfig": {
                                                                                                "pageType": "MUSIC_PAGE_TYPE_ARTIST"
                                                                                            }
                                                                                        }
                                                                                    }
                                                                                }
                                                                            },
                                                                            { "text": " • " },
                                                                            { "text": "2:50" }
                                                                        ]
                                                                    }
                                                                }
                                                            }
                                                        ]
                                                    }
                                                },
                                                {
                                                    "musicResponsiveListItemRenderer": {
                                                        "playlistItemData": { "videoId": "yimgG222tmE" },
                                                        "flexColumns": [
                                                            {
                                                                "musicResponsiveListItemFlexColumnRenderer": {
                                                                    "text": { "runs": [{ "text": "APT" }] }
                                                                }
                                                            },
                                                            {
                                                                "musicResponsiveListItemFlexColumnRenderer": {
                                                                    "text": {
                                                                        "runs": [
                                                                            { "text": "Laura Lee" },
                                                                            { "text": " • " },
                                                                            { "text": "2:51" }
                                                                        ]
                                                                    }
                                                                }
                                                            }
                                                        ]
                                                    }
                                                }
                                            ]
                                        }
                                    }]
                                }
                            }
                        }
                    }]
                }
            }
        });

        let tracks = parse_ytmusic_innertube_response(&payload, 10);
        assert_eq!(tracks.len(), 3);

        assert_eq!(tracks[0].identifier, "HfVIsd1rR_E");
        assert_eq!(tracks[0].title, "XOXZ");
        assert_eq!(tracks[0].artists, vec!["IVE"]);
        assert_eq!(tracks[0].credit(), "IVE");
        assert_eq!(tracks[0].duration, 154.0);
        assert_eq!(
            tracks[0].url,
            "https://music.youtube.com/watch?v=HfVIsd1rR_E"
        );

        assert_eq!(tracks[1].title, "APT.");
        assert_eq!(tracks[1].artists, vec!["ROSÉ", "Bruno Mars"]);
        assert_eq!(tracks[1].credit(), "ROSÉ, Bruno Mars");
        assert_eq!(tracks[1].duration, 170.0);

        assert_eq!(tracks[2].title, "APT");
        assert_eq!(tracks[2].artists, vec!["Laura Lee"]);
        assert_eq!(tracks[2].duration, 171.0);
    }

    #[test]
    fn parses_done_line_with_artists_and_pipes_in_title() {
        let rest = "/tmp/song.wav|HfVIsd1rR_E|https://music.youtube.com/watch?v=HfVIsd1rR_E|IVE|154|IVE, JANG WONYOUNG|XOXZ | Live Ver.";
        let (path, track) = parse_done_line(rest, "https://fallback").unwrap();
        assert_eq!(path, PathBuf::from("/tmp/song.wav"));
        assert_eq!(track.identifier, "HfVIsd1rR_E");
        assert_eq!(track.uploader, "IVE");
        assert_eq!(track.duration, 154.0);
        assert_eq!(track.artists, vec!["IVE", "JANG WONYOUNG"]);
        assert_eq!(track.title, "XOXZ | Live Ver.");
    }

    #[test]
    fn search_cancellable_honors_cancelled_token() {
        let token = CancellationToken::new();
        token.cancel();
        let err = search_cancellable(
            "IVE XOXZ",
            5,
            CookieBrowser::None,
            CookieKeyring::Auto,
            true,
            &token,
        )
        .unwrap_err();
        assert!(matches!(err, PurivoxError::Cancelled));
    }
}
