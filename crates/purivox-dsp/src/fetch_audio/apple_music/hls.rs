//! Minimal HLS playlist parsing for Apple Music's FairPlay fMP4 streams.
//!
//! Apple Music master playlists list variants by codec/quality and the media
//! playlists use byte-range segments with a per-segment `skd://` key URI.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variant {
    pub uri: String,
    pub bandwidth: u64,
    pub codecs: String,
    pub audio: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub uri: String,
    pub key_uri: Option<String>,
    pub byte_range: Option<(u64, Option<u64>)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MediaPlaylist {
    pub segments: Vec<Segment>,
    pub map_uri: Option<String>,
}

/// Parses `KEY=VALUE,KEY="quoted, value"` attribute lists used by HLS tags.
pub fn parse_attributes(input: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i] == b',' || bytes[i].is_ascii_whitespace()) {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let key_start = i;
        while i < bytes.len() && bytes[i] != b'=' && bytes[i] != b',' {
            i += 1;
        }
        let key = input[key_start..i].trim().to_string();
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1; // '='
        let value = if i < bytes.len() && bytes[i] == b'"' {
            i += 1;
            let start = i;
            while i < bytes.len() && bytes[i] != b'"' {
                i += 1;
            }
            let value = input[start..i].to_string();
            if i < bytes.len() {
                i += 1; // closing quote
            }
            value
        } else {
            let start = i;
            while i < bytes.len() && bytes[i] != b',' {
                i += 1;
            }
            input[start..i].trim().to_string()
        };
        if !key.is_empty() {
            out.push((key, value));
        }
    }
    out
}

fn attr<'a>(attrs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(key))
        .map(|(_, value)| value.as_str())
}

/// Parses a master playlist into its variants, resolving relative URIs later.
pub fn parse_master_playlist(text: &str) -> Vec<Variant> {
    let mut variants = Vec::new();
    let mut pending: Option<Vec<(String, String)>> = None;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(attrs) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            pending = Some(parse_attributes(attrs));
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if let Some(attrs) = pending.take() {
            let bandwidth = attr(&attrs, "AVERAGE-BANDWIDTH")
                .or_else(|| attr(&attrs, "BANDWIDTH"))
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0);
            variants.push(Variant {
                uri: line.to_string(),
                bandwidth,
                codecs: attr(&attrs, "CODECS").unwrap_or("").to_string(),
                audio: attr(&attrs, "AUDIO").unwrap_or("").to_string(),
            });
        }
    }
    variants
}

fn alac_quality_score(variant: &Variant) -> (u64, u64, u64) {
    // Audio group names look like `audio-alac-stereo-96000-24`: the trailing
    // sample rate and bit depth let us prefer hi-res lossless over CD lossless.
    let mut sample_rate: u64 = variant.bandwidth;
    let mut bit_depth = 0u64;
    if let Some((rate, depth)) = variant.audio.rsplit_once('-')
        && let Ok(d) = depth.parse::<u64>()
        && let Some((_, r)) = rate.rsplit_once('-')
        && let Ok(r) = r.parse::<u64>()
    {
        sample_rate = r;
        bit_depth = d;
    }
    let is_alac = variant.codecs.eq_ignore_ascii_case("alac")
        || variant.codecs.to_ascii_lowercase().contains("alac")
        || variant.audio.to_ascii_lowercase().contains("alac");
    if is_alac {
        (sample_rate, bit_depth, variant.bandwidth)
    } else {
        (0, 0, 0)
    }
}

/// Picks the highest-quality ALAC (lossless) variant, if the stream has one.
pub fn select_lossless_variant(variants: &[Variant]) -> Option<&Variant> {
    variants
        .iter()
        .filter(|variant| alac_quality_score(variant).0 > 0)
        .max_by_key(|variant| alac_quality_score(variant))
}

/// Parses a media playlist: segment URIs, their key URIs, and the init map URI.
pub fn parse_media_playlist(text: &str) -> MediaPlaylist {
    let mut playlist = MediaPlaylist::default();
    let mut current_key: Option<String> = None;
    let mut pending_range: Option<(u64, Option<u64>)> = None;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(attrs) = line.strip_prefix("#EXT-X-KEY:") {
            let parsed = parse_attributes(attrs);
            let method = attr(&parsed, "METHOD").unwrap_or("NONE");
            if method.eq_ignore_ascii_case("NONE") {
                current_key = None;
            } else {
                current_key = attr(&parsed, "URI").map(str::to_string);
            }
            continue;
        }
        if let Some(attrs) = line.strip_prefix("#EXT-X-MAP:") {
            playlist.map_uri = attr(&parse_attributes(attrs), "URI").map(str::to_string);
            continue;
        }
        if let Some(range) = line.strip_prefix("#EXT-X-BYTERANGE:") {
            let (length, offset) = match range.split_once('@') {
                Some((len, off)) => (
                    len.trim().parse::<u64>().ok(),
                    off.trim().parse::<u64>().ok(),
                ),
                None => (range.trim().parse::<u64>().ok(), None),
            };
            if let Some(length) = length {
                pending_range = Some((length, offset));
            }
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        playlist.segments.push(Segment {
            uri: line.to_string(),
            key_uri: current_key.clone(),
            byte_range: pending_range.take(),
        });
    }
    playlist
}

/// Resolves `reference` against an absolute HTTP(S) `base` URL.
pub fn resolve_url(base: &str, reference: &str) -> String {
    let reference = reference.trim();
    if reference.starts_with("http://") || reference.starts_with("https://") {
        return reference.to_string();
    }
    let (scheme, rest) = base.split_once("://").unwrap_or(("https", base));
    if let Some(stripped) = reference.strip_prefix("//") {
        return format!("{scheme}://{stripped}");
    }
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    if let Some(stripped) = reference.strip_prefix('/') {
        return format!("{scheme}://{authority}/{stripped}");
    }
    let path_only = path.split(['?', '#']).next().unwrap_or("/");
    let dir = match path_only.rfind('/') {
        Some(idx) => &path_only[..=idx],
        None => "/",
    };
    format!("{scheme}://{authority}{dir}{reference}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_variants_and_prefers_hi_res_alac() {
        let master = r#"#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=256000,AVERAGE-BANDWIDTH=250000,CODECS="mp4a.40.2",AUDIO="audio-stereo-256"
audio-aac.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=2000000,AVERAGE-BANDWIDTH=1900000,CODECS="alac",AUDIO="audio-alac-stereo-44100-16"
audio-cd.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=9000000,AVERAGE-BANDWIDTH=8500000,CODECS="alac",AUDIO="audio-alac-stereo-96000-24"
audio-hires.m3u8
"#;
        let variants = parse_master_playlist(master);
        assert_eq!(variants.len(), 3);
        let best = select_lossless_variant(&variants).unwrap();
        assert_eq!(best.uri, "audio-hires.m3u8");
        assert_eq!(best.bandwidth, 8_500_000);
    }

    #[test]
    fn rejects_stream_without_alac() {
        let variants = vec![Variant {
            uri: "aac.m3u8".into(),
            bandwidth: 256_000,
            codecs: "mp4a.40.2".into(),
            audio: "audio-stereo-256".into(),
        }];
        assert!(select_lossless_variant(&variants).is_none());
    }

    #[test]
    fn parses_media_playlist_keys_ranges_and_map() {
        let media = r#"#EXTM3U
#EXT-X-VERSION:7
#EXT-X-MAP:URI="init.mp4"
#EXT-X-KEY:METHOD=SAMPLE-AES,URI="skd://itunes.apple.com/P000000000/s1/e1",KEYFORMAT="com.apple.streamingkeydelivery"
#EXTINF:5.0,
#EXT-X-BYTERANGE:1000@0
media.m4s
#EXT-X-KEY:METHOD=SAMPLE-AES,URI="skd://itunes.apple.com/123/s1/e1",KEYFORMAT="com.apple.streamingkeydelivery"
#EXTINF:5.0,
#EXT-X-BYTERANGE:2000@1000
media.m4s
#EXT-X-KEY:METHOD=NONE
#EXTINF:5.0,
media-plain.m4s
"#;
        let playlist = parse_media_playlist(media);
        assert_eq!(playlist.map_uri.as_deref(), Some("init.mp4"));
        assert_eq!(playlist.segments.len(), 3);
        assert_eq!(playlist.segments[0].byte_range, Some((1000, Some(0))));
        assert_eq!(
            playlist.segments[0].key_uri.as_deref(),
            Some("skd://itunes.apple.com/P000000000/s1/e1")
        );
        assert_eq!(
            playlist.segments[1].key_uri.as_deref(),
            Some("skd://itunes.apple.com/123/s1/e1")
        );
        assert_eq!(playlist.segments[2].key_uri, None);
    }

    #[test]
    fn resolves_relative_urls() {
        let base = "https://audio-ssl.itunes.apple.com/path/master.m3u8?token=x";
        assert_eq!(
            resolve_url(base, "variant.m3u8"),
            "https://audio-ssl.itunes.apple.com/path/variant.m3u8"
        );
        assert_eq!(
            resolve_url(base, "/other/v.m3u8"),
            "https://audio-ssl.itunes.apple.com/other/v.m3u8"
        );
        assert_eq!(
            resolve_url(base, "https://cdn.example/abs.m3u8"),
            "https://cdn.example/abs.m3u8"
        );
    }

    #[test]
    fn attribute_parser_handles_quoted_commas() {
        let attrs = parse_attributes(
            r#"METHOD=SAMPLE-AES,URI="skd://x?a=1,2",KEYFORMAT="com.apple.streamingkeydelivery""#,
        );
        assert_eq!(attr(&attrs, "METHOD"), Some("SAMPLE-AES"));
        assert_eq!(attr(&attrs, "URI"), Some("skd://x?a=1,2"));
    }
}
