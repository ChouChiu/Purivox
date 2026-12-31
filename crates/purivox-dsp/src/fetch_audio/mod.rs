#[cfg(not(target_arch = "wasm32"))]
pub mod apple_music;
pub mod cache;
pub mod cookies;
pub mod media;
#[cfg(not(target_arch = "wasm32"))]
pub mod secrets;

#[cfg(target_arch = "wasm32")]
pub mod apple_music {
    use std::path::Path;

    use crate::error::{PurivoxError, Result};
    use crate::fetch_audio::media::{FetchedTrack, Track};
    use crate::shared::progress::{CancellationToken, ProgressFn};

    pub const DEFAULT_WRAPPER_URL: &str = "http://127.0.0.1:12340";

    pub fn looks_like_apple_music_url(_url: &str) -> bool {
        false
    }

    pub fn search_apple_music(
        _query: &str,
        _limit: usize,
        _media_user_token: &str,
        _cancel: &CancellationToken,
    ) -> Result<Vec<Track>> {
        Err(PurivoxError::DownloadUnavailable(
            "Apple Music search is unavailable in the browser".into(),
        ))
    }

    pub fn fetch_apple_music(
        _url: &str,
        _directory: &Path,
        _wrapper_url: &str,
        _media_user_token: &str,
        _cancel: &CancellationToken,
        _progress: ProgressFn<'_>,
    ) -> Result<FetchedTrack> {
        Err(PurivoxError::DownloadUnavailable(
            "Apple Music download is unavailable in the browser".into(),
        ))
    }
}

#[cfg(target_arch = "wasm32")]
pub mod secrets {
    use std::path::PathBuf;

    use crate::error::{PurivoxError, Result};

    pub fn normalize_media_user_token(raw: &str) -> Result<String> {
        let token = raw.trim();
        if token.is_empty() {
            return Err(PurivoxError::InvalidArgument(
                "media-user-token is empty".into(),
            ));
        }
        Ok(token.to_owned())
    }

    #[derive(Debug, Clone)]
    pub struct MediaUserTokenStore {
        _dir: PathBuf,
    }

    impl MediaUserTokenStore {
        pub fn new(fallback_dir: PathBuf) -> Self {
            Self { _dir: fallback_dir }
        }

        pub fn file_only(fallback_dir: PathBuf) -> Self {
            Self { _dir: fallback_dir }
        }

        pub fn get(&self) -> Result<Option<String>> {
            Err(PurivoxError::DownloadUnavailable(
                "secure credential storage is unavailable in the browser".into(),
            ))
        }

        pub fn set(&self, _raw: &str) -> Result<()> {
            Err(PurivoxError::DownloadUnavailable(
                "secure credential storage is unavailable in the browser".into(),
            ))
        }

        pub fn clear(&self) -> Result<()> {
            Ok(())
        }

        pub fn is_configured(&self) -> Result<bool> {
            Ok(false)
        }
    }
}

pub use apple_music::{
    DEFAULT_WRAPPER_URL, fetch_apple_music, looks_like_apple_music_url, search_apple_music,
};
pub use cache::{CachedTrack, DownloadCache};
pub use cookies::{CookieBrowser, CookieKeyring};
pub use media::{
    FetchedTrack, SEARCH_LIMIT, ToolsAvailability, Track, fetch, looks_like_url, search,
    search_cancellable, tools_available,
};
pub use secrets::{MediaUserTokenStore, normalize_media_user_token};
