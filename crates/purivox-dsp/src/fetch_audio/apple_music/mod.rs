//! Apple Music lossless (ALAC) search and download through wrapper-lite.
//!
//! Search and song metadata come from Apple's Music API using the user's
//! `media-user-token`; the encrypted FairPlay HLS stream and its keys are
//! resolved through a local wrapper-lite service, then decrypted in-process.

pub mod fmp4;
pub mod hls;
pub mod wrapper;

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde_json::Value;
use temari::rounds::Template;

use crate::error::{PurivoxError, Result};
use crate::fetch_audio::media::{FetchedTrack, Track};
use crate::fetch_audio::secrets::normalize_media_user_token;
use crate::shared::progress::{CancellationToken, ProgressFn, report_progress, report_progress_kv};

use self::fmp4::{decrypt_fragment, patch_init_segment};
use self::hls::{
    parse_master_playlist, parse_media_playlist, resolve_url, select_lossless_variant,
};
use self::wrapper::WrapperLiteClient;

/// Default address of a locally running wrapper-lite service.
pub const DEFAULT_WRAPPER_URL: &str = "http://127.0.0.1:12340";
const AMP_API_BASE: &str = "https://amp-api.music.apple.com";
const BROWSER_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0 Safari/537.36";
const MAX_FRAGMENT_BOX_BYTES: u64 = 512 * 1024 * 1024;

static DEVELOPER_TOKEN_CACHE: OnceLock<Mutex<Option<String>>> = OnceLock::new();

fn http_agent() -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        .http_status_as_error(false)
        .build();
    config.into()
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Whether `url` is an Apple Music song link this module can fetch.
pub fn looks_like_apple_music_url(url: &str) -> bool {
    parse_apple_music_url(url).is_some()
}

/// Extracts `(storefront, adamId)` from a music.apple.com song URL.
pub fn parse_apple_music_url(url: &str) -> Option<(String, String)> {
    let trimmed = url.trim();
    let (scheme, rest) = trimmed.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let (authority, path_query) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let host = authority.split(':').next().unwrap_or(authority);
    if !host.eq_ignore_ascii_case("music.apple.com") {
        return None;
    }
    let (path, query) = path_query.split_once('?').unwrap_or((path_query, ""));
    let storefront = path
        .split('/')
        .find(|segment| !segment.is_empty())
        .filter(|segment| segment.len() == 2 && segment.bytes().all(|b| b.is_ascii_alphabetic()))
        .map(str::to_ascii_lowercase)
        .unwrap_or_else(|| "us".to_string());

    if let Some(id) = query.split('&').find_map(|pair| {
        pair.strip_prefix("i=")
            .filter(|value| !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()))
    }) {
        return Some((storefront, id.to_string()));
    }

    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let song_at = segments
        .iter()
        .position(|s| s.eq_ignore_ascii_case("song"))?;
    segments
        .iter()
        .skip(song_at + 1)
        .rev()
        .find(|segment| !segment.is_empty() && segment.bytes().all(|b| b.is_ascii_digit()))
        .map(|id| (storefront, (*id).to_string()))
}

fn extract_index_js_path(html: &str) -> Option<String> {
    let marker = "/assets/index~";
    let start = html.find(marker)?;
    let rest = &html[start..];
    let end = rest.find(".js")? + 3;
    Some(rest[..end].to_string())
}

fn extract_jwt(source: &str) -> Option<String> {
    let bytes = source.as_bytes();
    let mut i = 0;
    while i + 3 < bytes.len() {
        if &bytes[i..i + 3] == b"eyJ" {
            let start = i;
            let mut end = i + 3;
            while end < bytes.len() {
                let b = bytes[end];
                if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.') {
                    end += 1;
                } else {
                    break;
                }
            }
            let candidate = &source[start..end];
            if candidate.len() > 40 && candidate.bytes().filter(|&b| b == b'.').count() == 2 {
                return Some(candidate.to_string());
            }
            i = end.max(i + 3);
            continue;
        }
        i += 1;
    }
    None
}

fn developer_token_cache() -> &'static Mutex<Option<String>> {
    DEVELOPER_TOKEN_CACHE.get_or_init(|| Mutex::new(None))
}

fn fetch_developer_token(agent: &ureq::Agent, cancel: &CancellationToken) -> Result<String> {
    let (status, home) = http_get(
        agent,
        "https://music.apple.com/",
        &[("User-Agent", BROWSER_USER_AGENT)],
        cancel,
    )?;
    if status != 200 {
        return Err(PurivoxError::DownloadUnavailable(format!(
            "could not load the Apple Music web page (HTTP {status})"
        )));
    }
    let index_path = extract_index_js_path(&home).ok_or_else(|| {
        PurivoxError::DownloadUnavailable(
            "could not locate the Apple Music web bundle for its developer token".into(),
        )
    })?;
    let index_url = if index_path.starts_with("http://") || index_path.starts_with("https://") {
        index_path
    } else {
        format!("https://music.apple.com{index_path}")
    };
    let (status, bundle) = http_get(
        agent,
        &index_url,
        &[("User-Agent", BROWSER_USER_AGENT)],
        cancel,
    )?;
    if status != 200 {
        return Err(PurivoxError::DownloadUnavailable(format!(
            "could not load the Apple Music web bundle (HTTP {status})"
        )));
    }
    extract_jwt(&bundle).ok_or_else(|| {
        PurivoxError::DownloadUnavailable(
            "could not find the Apple Music developer token in its web bundle".into(),
        )
    })
}

fn developer_token(
    agent: &ureq::Agent,
    cancel: &CancellationToken,
    force_refresh: bool,
) -> Result<String> {
    if !force_refresh
        && let Some(token) = developer_token_cache()
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    {
        return Ok(token);
    }
    let token = fetch_developer_token(agent, cancel)?;
    *developer_token_cache()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner()) = Some(token.clone());
    Ok(token)
}

fn http_get(
    agent: &ureq::Agent,
    url: &str,
    headers: &[(&str, &str)],
    cancel: &CancellationToken,
) -> Result<(u16, String)> {
    cancel.check()?;
    let mut request = agent.get(url).header("Accept", "*/*");
    for (key, value) in headers {
        request = request.header(*key, *value);
    }
    let mut response = request.call().map_err(|err| {
        PurivoxError::DownloadUnavailable(format!("request to {url} failed: {err}"))
    })?;
    cancel.check()?;
    let status = response.status().as_u16();
    let body = response.body_mut().read_to_string().map_err(|err| {
        PurivoxError::DownloadUnavailable(format!("reading response from {url} failed: {err}"))
    })?;
    cancel.check()?;
    Ok((status, body))
}

fn amp_get_json(path: &str, media_token: &str, cancel: &CancellationToken) -> Result<Value> {
    let agent = http_agent();
    let mut force_refresh = false;
    for attempt in 0..2 {
        let dev = developer_token(&agent, cancel, force_refresh)?;
        let url = format!("{AMP_API_BASE}{path}");
        let authorization = format!("Bearer {dev}");
        let (status, body) = http_get(
            &agent,
            &url,
            &[
                ("Authorization", authorization.as_str()),
                ("Music-User-Token", media_token),
                ("Origin", "https://music.apple.com"),
                ("User-Agent", BROWSER_USER_AGENT),
                ("Accept", "application/json"),
            ],
            cancel,
        )?;
        if status == 401 || status == 403 {
            if attempt == 0 {
                force_refresh = true;
                continue;
            }
            return Err(PurivoxError::DownloadUnavailable(format!(
                "Apple Music rejected the request (HTTP {status}); check the media-user-token"
            )));
        }
        if status != 200 {
            let detail: String = body.trim().chars().take(200).collect();
            return Err(PurivoxError::DownloadUnavailable(if detail.is_empty() {
                format!("Apple Music API {path} returned HTTP {status}")
            } else {
                format!("Apple Music API {path} returned HTTP {status}: {detail}")
            }));
        }
        return serde_json::from_str::<Value>(&body).map_err(|err| {
            PurivoxError::DownloadUnavailable(format!(
                "Apple Music API returned invalid JSON: {err}"
            ))
        });
    }
    Err(PurivoxError::DownloadUnavailable(
        "Apple Music request failed".into(),
    ))
}

fn resolve_storefront(media_token: &str, cancel: &CancellationToken) -> Result<String> {
    match amp_get_json("/v1/me/storefront", media_token, cancel) {
        Ok(value) => {
            if let Some(id) = value
                .pointer("/data/0/id")
                .and_then(Value::as_str)
                .filter(|id| id.len() == 2 && id.bytes().all(|b| b.is_ascii_alphabetic()))
            {
                return Ok(id.to_ascii_lowercase());
            }
            Ok("us".to_string())
        }
        Err(PurivoxError::Cancelled) => Err(PurivoxError::Cancelled),
        Err(err) => {
            tracing::debug!("Apple Music storefront lookup failed ({err}); using us");
            Ok("us".to_string())
        }
    }
}

fn track_from_song_item(item: &Value, storefront: &str) -> Option<Track> {
    let id = item
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())?;
    let attrs = item.get("attributes")?;
    let title = attrs
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())?;
    let artist = attrs
        .get("artistName")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let duration_ms = attrs
        .get("durationInMillis")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let url = attrs
        .get("url")
        .and_then(Value::as_str)
        .filter(|url| !url.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("https://music.apple.com/{storefront}/song/{id}"));
    let artists = if artist.is_empty() {
        Vec::new()
    } else {
        vec![artist.clone()]
    };
    Some(Track {
        url,
        identifier: id.to_string(),
        title: title.to_string(),
        uploader: artist,
        duration: duration_ms / 1000.0,
        artists,
    })
}

/// Searches Apple Music's catalog for songs using the user's media-user-token.
pub fn search_apple_music(
    query: &str,
    limit: usize,
    media_user_token: &str,
    cancel: &CancellationToken,
) -> Result<Vec<Track>> {
    cancel.check()?;
    let query = query.trim();
    if query.is_empty() {
        return Err(PurivoxError::InvalidArgument(
            "a search needs something to search for".into(),
        ));
    }
    let media_token = normalize_media_user_token(media_user_token)?;
    let limit = limit.clamp(1, 25);
    let storefront = resolve_storefront(&media_token, cancel)?;
    let path = format!(
        "/v1/catalog/{storefront}/search?term={}&types=songs&limit={limit}",
        percent_encode(query)
    );
    let value = amp_get_json(&path, &media_token, cancel)?;
    let mut tracks = Vec::new();
    if let Some(items) = value
        .pointer("/results/songs/data")
        .and_then(Value::as_array)
    {
        for item in items {
            if let Some(track) = track_from_song_item(item, &storefront)
                && !tracks
                    .iter()
                    .any(|existing: &Track| existing.identifier == track.identifier)
            {
                tracks.push(track);
                if tracks.len() >= limit {
                    break;
                }
            }
        }
    }
    Ok(tracks)
}

fn fetch_song_metadata(
    storefront: &str,
    adam_id: &str,
    media_token: &str,
    cancel: &CancellationToken,
) -> Result<Track> {
    let path = format!("/v1/catalog/{storefront}/songs/{adam_id}?l=en-US");
    let value = amp_get_json(&path, media_token, cancel)?;
    let item = value.pointer("/data/0").ok_or_else(|| {
        PurivoxError::DownloadUnavailable("Apple Music song metadata was empty".into())
    })?;
    track_from_song_item(item, storefront).ok_or_else(|| {
        PurivoxError::DownloadUnavailable("Apple Music song metadata was incomplete".into())
    })
}

fn download_url_to_file(
    agent: &ureq::Agent,
    url: &str,
    file: &mut File,
    cancel: &CancellationToken,
    progress: ProgressFn<'_>,
    name: &str,
    pct_start: u8,
    pct_end: u8,
) -> Result<()> {
    cancel.check()?;
    let mut response = agent
        .get(url)
        .header("Accept", "*/*")
        .call()
        .map_err(|err| {
            PurivoxError::DownloadUnavailable(format!("stream request failed: {err}"))
        })?;
    let status = response.status().as_u16();
    if status != 200 {
        let body = response.body_mut().read_to_string().unwrap_or_default();
        let detail: String = body.trim().chars().take(160).collect();
        return Err(PurivoxError::DownloadUnavailable(if detail.is_empty() {
            format!("Apple Music stream returned HTTP {status}")
        } else {
            format!("Apple Music stream returned HTTP {status}: {detail}")
        }));
    }
    let total = response.body().content_length();
    let mut reader = response.body_mut().as_reader();
    let mut buffer = vec![0u8; 64 * 1024];
    let mut downloaded: u64 = 0;
    let mut last_report: u64 = 0;
    loop {
        cancel.check()?;
        let read = reader.read(&mut buffer).map_err(|err| {
            PurivoxError::DownloadUnavailable(format!("reading stream failed: {err}"))
        })?;
        if read == 0 {
            break;
        }
        file.write_all(&buffer[..read])?;
        downloaded += read as u64;
        if downloaded.saturating_sub(last_report) >= 512 * 1024 {
            last_report = downloaded;
            let pct = match total {
                Some(total) if total > 0 => {
                    pct_start
                        + ((downloaded.min(total) as f64 / total as f64)
                            * (pct_end.saturating_sub(pct_start)) as f64)
                            .floor() as u8
                }
                _ => pct_start,
            };
            report_progress_kv(
                progress,
                pct.min(pct_end),
                "download_progress",
                &[("name", name.to_string())],
            );
        }
    }
    file.flush()?;
    cancel.check()?;
    report_progress_kv(
        progress,
        pct_end,
        "download_progress",
        &[("name", name.to_string())],
    );
    Ok(())
}

struct RawBox {
    typ: [u8; 4],
    bytes: Vec<u8>,
}

struct BoxStream {
    file: File,
    pos: u64,
    len: u64,
}

impl BoxStream {
    fn open(path: &Path) -> Result<Self> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        Ok(Self { file, pos: 0, len })
    }

    fn next_box(&mut self) -> Result<Option<RawBox>> {
        if self.pos >= self.len {
            return Ok(None);
        }
        let mut header8 = [0u8; 8];
        self.file.read_exact(&mut header8)?;
        let size32 = u32::from_be_bytes(header8[0..4].try_into().unwrap()) as u64;
        let typ: [u8; 4] = header8[4..8].try_into().unwrap();
        let mut header = header8.to_vec();
        let size = match size32 {
            0 => self.len - self.pos,
            1 => {
                let mut extended = [0u8; 8];
                self.file.read_exact(&mut extended)?;
                header.extend_from_slice(&extended);
                u64::from_be_bytes(extended)
            }
            other => other,
        };
        let header_len = header.len() as u64;
        if size < header_len || self.pos.saturating_add(size) > self.len {
            return Err(PurivoxError::DownloadUnavailable(
                "downloaded MP4 fragment is malformed".into(),
            ));
        }
        let body_len = size - header_len;
        if body_len > MAX_FRAGMENT_BOX_BYTES {
            return Err(PurivoxError::DownloadUnavailable(
                "downloaded MP4 box is unreasonably large".into(),
            ));
        }
        let mut bytes = Vec::with_capacity(size as usize);
        bytes.extend_from_slice(&header);
        bytes.resize(size as usize, 0);
        self.file.read_exact(&mut bytes[header.len()..])?;
        self.pos += size;
        Ok(Some(RawBox { typ, bytes }))
    }
}

fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].trim_end().to_string()
}

fn sanitize_file_part(input: &str) -> String {
    let cleaned: String = input
        .chars()
        .map(|c| match c {
            '/' | '\\' | '\0' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.').trim().to_string();
    if trimmed.is_empty() {
        "track".to_string()
    } else {
        trimmed
    }
}

/// Downloads one Apple Music track as lossless ALAC through wrapper-lite.
pub fn fetch_apple_music(
    url: &str,
    directory: &Path,
    wrapper_url: &str,
    media_user_token: &str,
    cancel: &CancellationToken,
    progress: ProgressFn<'_>,
) -> Result<FetchedTrack> {
    cancel.check()?;
    let (storefront, adam_id) = parse_apple_music_url(url).ok_or_else(|| {
        PurivoxError::InvalidArgument(format!("not an Apple Music song link: {url}"))
    })?;
    let media_token = normalize_media_user_token(media_user_token)?;
    let wrapper = WrapperLiteClient::new(wrapper_url)?;
    std::fs::create_dir_all(directory)?;
    report_progress(progress, 0, "download_resolving");

    let track = fetch_song_metadata(&storefront, &adam_id, &media_token, cancel)?;
    cancel.check()?;

    let agent = http_agent();
    let master_url = wrapper.get_m3u8(&adam_id, cancel)?;
    report_progress(progress, 3, "download_resolving");

    let (status, master_text) = http_get(&agent, &master_url, &[], cancel)?;
    if status != 200 {
        return Err(PurivoxError::DownloadUnavailable(format!(
            "Apple Music master playlist returned HTTP {status}"
        )));
    }
    let variants = parse_master_playlist(&master_text);
    let variant = select_lossless_variant(&variants).cloned().ok_or_else(|| {
        PurivoxError::DownloadUnavailable(
            "this Apple Music track has no ALAC lossless variant in its master playlist".into(),
        )
    })?;
    let media_url = resolve_url(&master_url, &variant.uri);
    let (status, media_text) = http_get(&agent, &media_url, &[], cancel)?;
    if status != 200 {
        return Err(PurivoxError::DownloadUnavailable(format!(
            "Apple Music media playlist returned HTTP {status}"
        )));
    }
    let playlist = parse_media_playlist(&media_text);
    if playlist.segments.is_empty() {
        return Err(PurivoxError::DownloadUnavailable(
            "Apple Music media playlist contained no segments".into(),
        ));
    }

    let raw_temp = tempfile::Builder::new()
        .prefix(".apple-music-raw-")
        .suffix(".mp4")
        .tempfile_in(directory)?;
    let raw_path = raw_temp.path().to_path_buf();
    let mut raw_file = raw_temp.reopen()?;

    if let Some(map_uri) = playlist.map_uri.as_deref() {
        let map_url = resolve_url(&media_url, map_uri);
        download_url_to_file(
            &agent,
            &map_url,
            &mut raw_file,
            cancel,
            progress,
            &track.title,
            5,
            12,
        )?;
    }
    let mut seen = HashSet::new();
    for segment in &playlist.segments {
        let segment_url = resolve_url(&media_url, &segment.uri);
        if !seen.insert(segment_url.clone()) {
            continue;
        }
        cancel.check()?;
        download_url_to_file(
            &agent,
            &segment_url,
            &mut raw_file,
            cancel,
            progress,
            &track.title,
            12,
            74,
        )?;
    }
    raw_file.flush()?;
    drop(raw_file);

    let raw_len = std::fs::metadata(&raw_path).map(|m| m.len()).unwrap_or(0);
    if raw_len == 0 {
        return Err(PurivoxError::DownloadUnavailable(
            "Apple Music returned an empty stream".into(),
        ));
    }

    let mut stream = BoxStream::open(&raw_path)?;
    let mut init = Vec::new();
    let mut pending_moof: Option<Vec<u8>> = None;
    while let Some(top) = stream.next_box()? {
        if &top.typ == b"moof" {
            pending_moof = Some(top.bytes);
            break;
        }
        init.extend_from_slice(&top.bytes);
    }
    if init.is_empty() || pending_moof.is_none() {
        return Err(PurivoxError::DownloadUnavailable(
            "Apple Music stream contained no readable MP4 fragments".into(),
        ));
    }
    let patched_init = patch_init_segment(&init);
    let alac_config = fmp4::alac_config_from_init(&patched_init);

    let out_temp = tempfile::Builder::new()
        .prefix(".apple-music-decrypted-")
        .suffix(".m4a")
        .tempfile_in(directory)?;
    out_temp.as_file().write_all(&patched_init)?;

    let mut templates: HashMap<String, Template> = HashMap::new();
    let mut processed: u64 = 0;
    let mut fragment_index: usize = 0;
    let last_key_uri = playlist
        .segments
        .last()
        .and_then(|segment| segment.key_uri.clone());

    loop {
        cancel.check()?;
        let moof_bytes = match pending_moof.take() {
            Some(bytes) => bytes,
            None => match stream.next_box()? {
                Some(top) if &top.typ == b"moof" => top.bytes,
                Some(_) => continue,
                None => break,
            },
        };
        let mut fragment = moof_bytes;
        loop {
            match stream.next_box()? {
                Some(top) => {
                    let is_mdat = &top.typ == b"mdat";
                    fragment.extend_from_slice(&top.bytes);
                    if is_mdat {
                        break;
                    }
                }
                None => {
                    return Err(PurivoxError::DownloadUnavailable(
                        "Apple Music stream ended in the middle of an MP4 fragment".into(),
                    ));
                }
            }
        }

        let key_uri = playlist
            .segments
            .get(fragment_index)
            .and_then(|segment| segment.key_uri.clone())
            .or_else(|| last_key_uri.clone());
        let mut decrypted = if let Some(uri) = key_uri {
            let template = if let Some(template) = templates.get(&uri) {
                template.clone()
            } else {
                let fetched = wrapper.get_key_template(&adam_id, &uri, cancel)?;
                templates.insert(uri, fetched.clone());
                fetched
            };
            decrypt_fragment(&fragment, &template).map_err(|err| {
                PurivoxError::DownloadUnavailable(format!(
                    "Apple Music fragment decryption failed: {err}"
                ))
            })?
        } else {
            fragment
        };
        if let Some(config) = &alac_config {
            let _ = fmp4::repair_alac_samples(&mut decrypted, config);
        }
        out_temp.as_file().write_all(&decrypted)?;
        processed = processed.saturating_add(decrypted.len() as u64);
        fragment_index += 1;
        let pct = 74 + ((processed.min(raw_len) as f64 / raw_len as f64) * 25.0).floor() as u8;
        report_progress_kv(
            progress,
            pct.min(99),
            "download_progress",
            &[("name", track.title.clone())],
        );
    }

    if fragment_index == 0 {
        return Err(PurivoxError::DownloadUnavailable(
            "Apple Music stream contained no media fragments".into(),
        ));
    }
    out_temp.as_file().flush()?;

    let title = truncate_utf8(&sanitize_file_part(&track.title), 80);
    let file_name = format!("{title} [{adam_id}].m4a");
    let final_path: PathBuf = directory.join(&file_name);
    if final_path.exists() {
        let _ = std::fs::remove_file(&final_path);
    }
    out_temp
        .persist(&final_path)
        .map_err(|err| PurivoxError::Io(err.error))?;
    report_progress_kv(progress, 100, "download_saved", &[("name", file_name)]);
    Ok(FetchedTrack {
        track,
        path: final_path,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_apple_music_song_urls() {
        assert_eq!(
            parse_apple_music_url("https://music.apple.com/us/album/name/123456?i=789012"),
            Some(("us".into(), "789012".into()))
        );
        assert_eq!(
            parse_apple_music_url("https://music.apple.com/jp/song/title/555666"),
            Some(("jp".into(), "555666".into()))
        );
        assert_eq!(
            parse_apple_music_url("https://music.apple.com/us/album/name/123456"),
            None
        );
        assert!(looks_like_apple_music_url(
            "https://music.apple.com/us/song/x/42"
        ));
        assert!(!looks_like_apple_music_url("https://youtu.be/abc"));
    }

    #[test]
    fn extracts_developer_token_from_bundle_pieces() {
        let html = r#"<script src="/assets/index~abc123.js"></script>"#;
        assert_eq!(
            extract_index_js_path(html).as_deref(),
            Some("/assets/index~abc123.js")
        );
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJpc3MiOiJ0ZXN0In0.c2lnbmF0dXJl";
        let bundle = format!(r#"var token = "{jwt}";"#);
        assert_eq!(extract_jwt(&bundle).as_deref(), Some(jwt));
        assert!(extract_jwt("no token here").is_none());
    }

    #[test]
    fn sanitizes_output_filenames() {
        assert_eq!(sanitize_file_part(" A/B:C "), "A_B_C");
        assert_eq!(truncate_utf8("abcdef", 3), "abc");
        // Does not split a multi-byte character.
        assert_eq!(truncate_utf8("你好世界", 6), "你好");
        assert_eq!(truncate_utf8("你好世界", 4), "你");
    }
}
