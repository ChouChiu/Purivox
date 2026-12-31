use std::path::{Path, PathBuf};
#[cfg(not(target_arch = "wasm32"))]
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::fetch_audio::media::{FetchedTrack, Track};

pub const INDEX_NAME: &str = "downloads.json";
const INDEX_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CachedTrack {
    pub track: Track,
    pub path: PathBuf,
    pub size: u64,
    pub downloaded: String,
}

impl CachedTrack {
    pub fn exists(&self) -> bool {
        self.path.is_file()
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct IndexDocument {
    version: u32,
    entries: Vec<IndexRecord>,
}

#[derive(Debug, Serialize, Deserialize)]
struct IndexRecord {
    url: String,
    #[serde(default)]
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    uploader: String,
    #[serde(default)]
    artists: Vec<String>,
    #[serde(default)]
    duration: f64,
    path: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    downloaded: String,
}

fn current_unix_secs() -> u64 {
    #[cfg(not(target_arch = "wasm32"))]
    {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }
    #[cfg(target_arch = "wasm32")]
    {
        0
    }
}

pub struct DownloadCache {
    directory: PathBuf,
    index: PathBuf,
    entries: Vec<CachedTrack>,
}

impl DownloadCache {
    pub fn new(directory: PathBuf) -> Self {
        let index = directory.join(INDEX_NAME);
        let mut cache = Self {
            directory,
            index,
            entries: Vec::new(),
        };
        cache.reload();
        cache
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn reload(&mut self) -> &[CachedTrack] {
        self.entries = self
            .read_index()
            .into_iter()
            .filter(|e| e.exists())
            .collect();
        &self.entries
    }

    pub fn entries(&self) -> &[CachedTrack] {
        &self.entries
    }

    pub fn find(&self, url: &str) -> Option<&CachedTrack> {
        let wanted = url.trim();
        self.entries.iter().find(|entry| {
            entry.track.url == wanted
                || (!entry.track.identifier.is_empty() && wanted.contains(&entry.track.identifier))
        })
    }

    pub fn remember(&mut self, fetched: FetchedTrack) -> Result<CachedTrack> {
        let size = std::fs::metadata(&fetched.path)
            .map(|m| m.len())
            .unwrap_or(0);
        let secs = current_unix_secs();
        let entry = CachedTrack {
            track: fetched.track,
            path: fetched.path,
            size,
            downloaded: format!("{secs}"),
        };
        self.entries
            .retain(|item| item.track.url != entry.track.url);
        self.entries.insert(0, entry.clone());
        self.write_index()?;
        Ok(entry)
    }

    pub fn forget(&mut self, path: &Path, delete_file: bool) -> Result<()> {
        self.entries.retain(|item| item.path != path);
        if delete_file {
            let _ = std::fs::remove_file(path);
        }
        self.write_index()
    }

    fn read_index(&self) -> Vec<CachedTrack> {
        let Ok(text) = std::fs::read_to_string(&self.index) else {
            return Vec::new();
        };
        let Ok(doc) = serde_json::from_str::<IndexDocument>(&text) else {
            return Vec::new();
        };
        doc.entries
            .into_iter()
            .filter(|r| !r.path.is_empty() && !r.url.is_empty())
            .map(|r| {
                let p = PathBuf::from(&r.path);
                let title = if r.title.is_empty() {
                    p.file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("track")
                        .to_string()
                } else {
                    r.title
                };
                CachedTrack {
                    track: Track {
                        url: r.url,
                        identifier: r.id,
                        title,
                        uploader: r.uploader,
                        duration: r.duration,
                        artists: r.artists,
                    },
                    path: p,
                    size: r.size,
                    downloaded: r.downloaded,
                }
            })
            .collect()
    }

    fn write_index(&self) -> Result<()> {
        std::fs::create_dir_all(&self.directory)?;
        let doc = IndexDocument {
            version: INDEX_VERSION,
            entries: self
                .entries
                .iter()
                .map(|e| IndexRecord {
                    url: e.track.url.clone(),
                    id: e.track.identifier.clone(),
                    title: e.track.title.clone(),
                    uploader: e.track.uploader.clone(),
                    artists: e.track.artists.clone(),
                    duration: e.track.duration,
                    path: e.path.to_string_lossy().to_string(),
                    size: e.size,
                    downloaded: e.downloaded.clone(),
                })
                .collect(),
        };
        let payload = serde_json::to_string_pretty(&doc)
            .map_err(|e| crate::error::PurivoxError::Internal(e.to_string()))?;
        #[cfg(not(target_arch = "wasm32"))]
        {
            let tmp = tempfile::Builder::new()
                .prefix(".downloads-")
                .suffix(".tmp.json")
                .tempfile_in(&self.directory)?;
            std::fs::write(tmp.path(), payload.as_bytes())?;
            tmp.persist(&self.index)
                .map_err(|e| crate::error::PurivoxError::Io(e.error))?;
        }
        #[cfg(target_arch = "wasm32")]
        {
            std::fs::write(&self.index, payload.as_bytes())?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_persists_artists_and_reads_legacy_index() {
        let dir = tempfile::tempdir().unwrap();
        let audio_path = dir.path().join("song.wav");
        std::fs::write(&audio_path, b"RIFF").unwrap();

        let mut cache = DownloadCache::new(dir.path().to_path_buf());
        let fetched = FetchedTrack {
            track: Track {
                url: "https://music.youtube.com/watch?v=HfVIsd1rR_E".into(),
                identifier: "HfVIsd1rR_E".into(),
                title: "XOXZ".into(),
                uploader: "IVE".into(),
                duration: 154.0,
                artists: vec!["IVE".into(), "JANG WONYOUNG".into()],
            },
            path: audio_path.clone(),
        };
        cache.remember(fetched).unwrap();

        let reloaded = DownloadCache::new(dir.path().to_path_buf());
        assert_eq!(reloaded.entries().len(), 1);
        assert_eq!(
            reloaded.entries()[0].track.artists,
            vec!["IVE".to_string(), "JANG WONYOUNG".to_string()]
        );
        assert_eq!(reloaded.entries()[0].track.credit(), "IVE, JANG WONYOUNG");

        // Legacy downloads.json without `artists` field still parses cleanly.
        let legacy = serde_json::json!({
            "version": 1,
            "entries": [{
                "url": "https://www.youtube.com/watch?v=abc",
                "id": "abc",
                "title": "Legacy",
                "uploader": "Channel",
                "duration": 120.0,
                "path": audio_path.to_string_lossy(),
                "size": 4,
                "downloaded": "1"
            }]
        });
        std::fs::write(dir.path().join(INDEX_NAME), legacy.to_string()).unwrap();
        let legacy_reloaded = DownloadCache::new(dir.path().to_path_buf());
        assert_eq!(legacy_reloaded.entries().len(), 1);
        assert!(legacy_reloaded.entries()[0].track.artists.is_empty());
        assert_eq!(legacy_reloaded.entries()[0].track.credit(), "Channel");
    }
}
