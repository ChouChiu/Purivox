use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CookieBrowser {
    #[default]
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

impl CookieBrowser {
    pub fn as_yt_dlp_arg(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Brave => Some("brave"),
            Self::Chrome => Some("chrome"),
            Self::Chromium => Some("chromium"),
            Self::Edge => Some("edge"),
            Self::Firefox => Some("firefox"),
            Self::Opera => Some("opera"),
            Self::Safari => Some("safari"),
            Self::Vivaldi => Some("vivaldi"),
            Self::Whale => Some("whale"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CookieKeyring {
    #[default]
    Auto,
    GnomeKeyring,
    Kwallet6,
    Kwallet5,
    Kwallet,
    BasicText,
}

impl CookieKeyring {
    pub fn as_yt_dlp_arg(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::GnomeKeyring => Some("GNOMEKEYRING"),
            Self::Kwallet6 => Some("KWALLET6"),
            Self::Kwallet5 => Some("KWALLET5"),
            Self::Kwallet => Some("KWALLET"),
            Self::BasicText => Some("BASICTEXT"),
        }
    }
}

/// Build the `--cookies-from-browser` value for yt-dlp CLI (`BROWSER[+KEYRING]`).
pub fn cookies_from_browser_arg(browser: CookieBrowser, keyring: CookieKeyring) -> Option<String> {
    let b = browser.as_yt_dlp_arg()?;
    match keyring.as_yt_dlp_arg() {
        Some(k) => Some(format!("{b}+{k}")),
        None => Some(b.to_string()),
    }
}
