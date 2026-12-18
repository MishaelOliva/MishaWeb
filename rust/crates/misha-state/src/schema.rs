//! JSON schema types matching `BrowserStateJsonContext` (`desktop/BrowserState.cs`).

use std::fmt;
use std::io;
use std::str::FromStr;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use misha_policy::{
    AudioInputPolicy, AudioOutputPolicy, DEFAULT_SEARCH_PROVIDER_ID, SiteZoomEntry,
};
use serde::de::{self, Deserializer, SeqAccess, Visitor};
use serde::ser::Serializer;
use serde::{Deserialize, Serialize};
use serde_json::ser::{CharEscape, CompactFormatter, Formatter};

/// Epoch-equivalent sentinel used for C# `default(DateTime)` / `default(DateTimeOffset)` (`0001-01-01T00:00:00Z`).
pub(crate) const CSHARP_MIN_TIMESTAMP: Timestamp = Timestamp::constant(-62_135_596_800, 0);

/// Browser operating mode (Normal vs Private/Incognito).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BrowserMode {
    #[default]
    Normal,
    Private,
}

/// Window presentation state persisted in `WindowPlacement.Presentation`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(i32)]
pub enum SavedWindowPresentation {
    #[default]
    Normal = 0,
    Maximized = 1,
    FullScreen = 2,
}

impl SavedWindowPresentation {
    /// Converts a serialized integer into `SavedWindowPresentation`, falling back to `Normal`.
    pub const fn from_i32(value: i32) -> Self {
        match value {
            1 => Self::Maximized,
            2 => Self::FullScreen,
            _ => Self::Normal,
        }
    }

    /// Returns the integer representation used in `settings.json`.
    pub const fn as_i32(self) -> i32 {
        self as i32
    }
}

impl Serialize for SavedWindowPresentation {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_i32(self.as_i32())
    }
}

impl<'de> Deserialize<'de> for SavedWindowPresentation {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Option::<i64>::deserialize(deserializer)?;
        let code = value.and_then(|v| i32::try_from(v).ok()).unwrap_or(0);
        Ok(Self::from_i32(code))
    }
}

/// Persisted bookmark entry.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BookmarkEntry {
    #[serde(rename = "Title", deserialize_with = "de_null_default_string")]
    pub title: String,
    #[serde(rename = "Url", deserialize_with = "de_null_default_string")]
    pub url: String,
}

impl BookmarkEntry {
    pub fn new(title: impl Into<String>, url: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            url: url.into(),
        }
    }
}

/// Persisted browsing history entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HistoryEntry {
    #[serde(rename = "Title", deserialize_with = "de_null_default_string")]
    pub title: String,
    #[serde(rename = "Url", deserialize_with = "de_null_default_string")]
    pub url: String,
    #[serde(rename = "VisitedUtc", with = "datetime_utc_serde")]
    pub visited_utc: Timestamp,
}

impl Default for HistoryEntry {
    fn default() -> Self {
        Self {
            title: String::new(),
            url: String::new(),
            visited_utc: CSHARP_MIN_TIMESTAMP,
        }
    }
}

impl HistoryEntry {
    pub fn new(title: impl Into<String>, url: impl Into<String>, visited_utc: Timestamp) -> Self {
        Self {
            title: title.into(),
            url: url.into(),
            visited_utc,
        }
    }
}

/// Persisted address bar suggestion acceptance stats.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AddressSuggestionUsage {
    #[serde(rename = "Url", deserialize_with = "de_null_default_string")]
    pub url: String,
    #[serde(rename = "AcceptedCount", deserialize_with = "de_null_default_i32")]
    pub accepted_count: i32,
    #[serde(rename = "LastAcceptedUtc", with = "datetime_offset_utc_serde")]
    pub last_accepted_utc: Timestamp,
}

impl Default for AddressSuggestionUsage {
    fn default() -> Self {
        Self {
            url: String::new(),
            accepted_count: 0,
            last_accepted_utc: CSHARP_MIN_TIMESTAMP,
        }
    }
}

impl AddressSuggestionUsage {
    pub fn new(url: impl Into<String>, accepted_count: i32, last_accepted_utc: Timestamp) -> Self {
        Self {
            url: url.into(),
            accepted_count,
            last_accepted_utc,
        }
    }
}

/// Persisted pinned start-page quick link.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PinnedStartPageLink {
    #[serde(rename = "Title", deserialize_with = "de_null_default_string")]
    pub title: String,
    #[serde(rename = "Url", deserialize_with = "de_null_default_string")]
    pub url: String,
}

impl PinnedStartPageLink {
    pub fn new(title: impl Into<String>, url: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            url: url.into(),
        }
    }
}

/// Single tab entry inside a [`SavedSessionEntry`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedSessionTab {
    #[serde(rename = "Url", deserialize_with = "de_null_default_string")]
    pub url: String,
    #[serde(rename = "IsPinned", deserialize_with = "de_null_default_bool")]
    pub is_pinned: bool,
}

impl SavedSessionTab {
    pub fn new(url: impl Into<String>, is_pinned: bool) -> Self {
        Self {
            url: url.into(),
            is_pinned,
        }
    }
}

/// Named workspace session containing ordered tabs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedSessionEntry {
    #[serde(rename = "Name", deserialize_with = "de_null_default_string")]
    pub name: String,
    #[serde(rename = "UpdatedUtc", with = "datetime_offset_utc_serde")]
    pub updated_utc: Timestamp,
    #[serde(rename = "Tabs", deserialize_with = "de_skip_null_vec")]
    pub tabs: Vec<SavedSessionTab>,
    #[serde(rename = "ActiveTabIndex")]
    pub active_tab_index: Option<i32>,
}

impl Default for SavedSessionEntry {
    fn default() -> Self {
        Self {
            name: String::new(),
            updated_utc: CSHARP_MIN_TIMESTAMP,
            tabs: Vec::new(),
            active_tab_index: None,
        }
    }
}

impl SavedSessionEntry {
    pub fn new(
        name: impl Into<String>,
        updated_utc: Timestamp,
        tabs: Vec<SavedSessionTab>,
        active_tab_index: Option<i32>,
    ) -> Self {
        Self {
            name: name.into(),
            updated_utc,
            tabs,
            active_tab_index,
        }
    }
}

/// Recently closed tab entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClosedTabEntry {
    #[serde(rename = "Title", deserialize_with = "de_null_default_string")]
    pub title: String,
    #[serde(rename = "Url", deserialize_with = "de_null_default_string")]
    pub url: String,
    #[serde(rename = "ClosedUtc", with = "datetime_offset_utc_serde")]
    pub closed_utc: Timestamp,
}

impl Default for ClosedTabEntry {
    fn default() -> Self {
        Self {
            title: String::new(),
            url: String::new(),
            closed_utc: CSHARP_MIN_TIMESTAMP,
        }
    }
}

impl ClosedTabEntry {
    pub fn new(title: impl Into<String>, url: impl Into<String>, closed_utc: Timestamp) -> Self {
        Self {
            title: title.into(),
            url: url.into(),
            closed_utc,
        }
    }
}

/// Persisted download history entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecentDownloadEntry {
    #[serde(rename = "FileName", deserialize_with = "de_null_default_string")]
    pub file_name: String,
    #[serde(rename = "SourceUrl", deserialize_with = "de_null_default_string")]
    pub source_url: String,
    #[serde(rename = "TargetPath", deserialize_with = "de_null_default_string")]
    pub target_path: String,
    #[serde(rename = "State", deserialize_with = "de_null_default_string")]
    pub state: String,
    #[serde(rename = "CompletedAtUtc", with = "datetime_offset_utc_serde")]
    pub completed_at_utc: Timestamp,
}

impl Default for RecentDownloadEntry {
    fn default() -> Self {
        Self {
            file_name: String::new(),
            source_url: String::new(),
            target_path: String::new(),
            state: String::new(),
            completed_at_utc: CSHARP_MIN_TIMESTAMP,
        }
    }
}

impl RecentDownloadEntry {
    pub fn new(
        file_name: impl Into<String>,
        source_url: impl Into<String>,
        target_path: impl Into<String>,
        state: impl Into<String>,
        completed_at_utc: Timestamp,
    ) -> Self {
        Self {
            file_name: file_name.into(),
            source_url: source_url.into(),
            target_path: target_path.into(),
            state: state.into(),
            completed_at_utc,
        }
    }
}

/// Persisted desktop window coordinates, size, and presentation state.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedWindowPlacement {
    #[serde(rename = "X", deserialize_with = "de_null_default_i32")]
    pub x: i32,
    #[serde(rename = "Y", deserialize_with = "de_null_default_i32")]
    pub y: i32,
    #[serde(rename = "Width", deserialize_with = "de_null_default_i32")]
    pub width: i32,
    #[serde(rename = "Height", deserialize_with = "de_null_default_i32")]
    pub height: i32,
    #[serde(rename = "Presentation")]
    pub presentation: SavedWindowPresentation,
    #[serde(
        rename = "RestoreMaximizedAfterFullScreen",
        deserialize_with = "de_null_default_bool"
    )]
    pub restore_maximized_after_full_screen: bool,
}

impl SavedWindowPlacement {
    pub fn new(
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        presentation: SavedWindowPresentation,
        restore_maximized_after_full_screen: bool,
    ) -> Self {
        Self {
            x,
            y,
            width,
            height,
            presentation,
            restore_maximized_after_full_screen,
        }
    }
}

/// Persisted Multi-View split configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedMultiViewLayout {
    #[serde(rename = "Preset", deserialize_with = "de_null_default_string")]
    pub preset: String,
    #[serde(rename = "PaneTabIndices", deserialize_with = "de_null_default_vec")]
    pub pane_tab_indices: Vec<i32>,
    #[serde(rename = "FocusedPaneIndex", deserialize_with = "de_null_default_i32")]
    pub focused_pane_index: i32,
    #[serde(rename = "HorizontalRatio", default = "default_ratio")]
    pub horizontal_ratio: f32,
    #[serde(rename = "VerticalRatio", default = "default_ratio")]
    pub vertical_ratio: f32,
}

const fn default_ratio() -> f32 {
    0.5
}

impl Default for SavedMultiViewLayout {
    fn default() -> Self {
        Self {
            preset: String::new(),
            pane_tab_indices: Vec::new(),
            focused_pane_index: 0,
            horizontal_ratio: 0.5,
            vertical_ratio: 0.5,
        }
    }
}

impl SavedMultiViewLayout {
    pub fn new(
        preset: impl Into<String>,
        pane_tab_indices: Vec<i32>,
        focused_pane_index: i32,
        horizontal_ratio: f32,
        vertical_ratio: f32,
    ) -> Self {
        Self {
            preset: preset.into(),
            pane_tab_indices,
            focused_pane_index,
            horizontal_ratio,
            vertical_ratio,
        }
    }
}

/// Complete persisted browser state matching C# `BrowserState` (`settings.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BrowserState {
    #[serde(
        rename = "SearchProviderId",
        deserialize_with = "de_search_provider_default"
    )]
    pub search_provider_id: String,
    #[serde(
        rename = "ReduceWebsiteMotionEnabled",
        deserialize_with = "de_null_default_bool"
    )]
    pub reduce_website_motion_enabled: bool,
    #[serde(rename = "MemorySaverEnabled", deserialize_with = "de_null_true")]
    pub memory_saver_enabled: bool,
    #[serde(rename = "UltraLightModeEnabled")]
    pub ultra_light_mode_enabled: Option<bool>,
    #[serde(rename = "ResourceModeDefaultsVersion")]
    pub resource_mode_defaults_version: Option<i32>,
    #[serde(rename = "DarkModeEnabled", deserialize_with = "de_null_true")]
    pub dark_mode_enabled: bool,
    #[serde(rename = "AdBlockEnabled", deserialize_with = "de_null_true")]
    pub ad_block_enabled: bool,
    #[serde(
        rename = "EnableLiveSearchSuggestions",
        deserialize_with = "de_null_true"
    )]
    pub enable_live_search_suggestions: bool,
    #[serde(rename = "OpenTabs", deserialize_with = "de_skip_null_vec")]
    pub open_tabs: Vec<String>,
    #[serde(rename = "ActiveTabIndex")]
    pub active_tab_index: Option<i32>,
    #[serde(
        rename = "PinnedOpenTabCount",
        deserialize_with = "de_null_default_i32"
    )]
    pub pinned_open_tab_count: i32,
    #[serde(rename = "Bookmarks", deserialize_with = "de_skip_null_vec")]
    pub bookmarks: Vec<BookmarkEntry>,
    #[serde(rename = "History", deserialize_with = "de_skip_null_vec")]
    pub history: Vec<HistoryEntry>,
    #[serde(rename = "PinnedStartPageLinks", deserialize_with = "de_skip_null_vec")]
    pub pinned_start_page_links: Vec<PinnedStartPageLink>,
    #[serde(rename = "NamedSessions", deserialize_with = "de_skip_null_vec")]
    pub named_sessions: Vec<SavedSessionEntry>,
    #[serde(rename = "RecentlyClosed", deserialize_with = "de_skip_null_vec")]
    pub recently_closed: Vec<ClosedTabEntry>,
    #[serde(rename = "SiteZoom", with = "site_zoom_vec_serde")]
    pub site_zoom: Vec<SiteZoomEntry>,
    #[serde(rename = "MutedHosts", deserialize_with = "de_skip_null_vec")]
    pub muted_hosts: Vec<String>,
    #[serde(rename = "AudioOutputPolicy", with = "audio_output_policy_serde")]
    pub audio_output_policy: AudioOutputPolicy,
    #[serde(rename = "AllowedAudioHosts", deserialize_with = "de_skip_null_vec")]
    pub allowed_audio_hosts: Vec<String>,
    #[serde(rename = "AudioInputPolicy", with = "audio_input_policy_serde")]
    pub audio_input_policy: AudioInputPolicy,
    #[serde(
        rename = "AllowedMicrophoneHosts",
        deserialize_with = "de_skip_null_vec"
    )]
    pub allowed_microphone_hosts: Vec<String>,
    #[serde(
        rename = "BlockedMicrophoneHosts",
        deserialize_with = "de_skip_null_vec"
    )]
    pub blocked_microphone_hosts: Vec<String>,
    #[serde(
        rename = "AllowedCameraHosts",
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "de_skip_null_vec"
    )]
    pub allowed_camera_hosts: Vec<String>,
    #[serde(
        rename = "AllowedNotificationHosts",
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "de_skip_null_vec"
    )]
    pub allowed_notification_hosts: Vec<String>,
    #[serde(
        rename = "AdBlockExceptionHosts",
        deserialize_with = "de_skip_null_vec"
    )]
    pub ad_block_exception_hosts: Vec<String>,
    #[serde(
        rename = "DismissedSuggestionUrls",
        deserialize_with = "de_skip_null_vec"
    )]
    pub dismissed_suggestion_urls: Vec<String>,
    #[serde(rename = "SuggestionUsage", deserialize_with = "de_skip_null_vec")]
    pub suggestion_usage: Vec<AddressSuggestionUsage>,
    #[serde(rename = "KeepAwakeHosts", deserialize_with = "de_skip_null_vec")]
    pub keep_awake_hosts: Vec<String>,
    #[serde(rename = "RecentDownloads", deserialize_with = "de_skip_null_vec")]
    pub recent_downloads: Vec<RecentDownloadEntry>,
    #[serde(
        rename = "DarkModeExcludedHosts",
        deserialize_with = "de_skip_null_vec"
    )]
    pub dark_mode_excluded_hosts: Vec<String>,
    #[serde(rename = "CleanShutdown", deserialize_with = "de_null_true")]
    pub clean_shutdown: bool,
    #[serde(rename = "WindowPlacement")]
    pub window_placement: Option<SavedWindowPlacement>,
    #[serde(rename = "MultiViewLayout")]
    pub multi_view_layout: Option<SavedMultiViewLayout>,
}

impl Default for BrowserState {
    fn default() -> Self {
        Self {
            search_provider_id: DEFAULT_SEARCH_PROVIDER_ID.to_owned(),
            reduce_website_motion_enabled: false,
            memory_saver_enabled: true,
            ultra_light_mode_enabled: Some(false),
            resource_mode_defaults_version: None,
            dark_mode_enabled: true,
            ad_block_enabled: true,
            enable_live_search_suggestions: true,
            open_tabs: Vec::new(),
            active_tab_index: None,
            pinned_open_tab_count: 0,
            bookmarks: Vec::new(),
            history: Vec::new(),
            pinned_start_page_links: Vec::new(),
            named_sessions: Vec::new(),
            recently_closed: Vec::new(),
            site_zoom: Vec::new(),
            muted_hosts: Vec::new(),
            audio_output_policy: AudioOutputPolicy::AllowAll,
            allowed_audio_hosts: Vec::new(),
            audio_input_policy: AudioInputPolicy::AskEveryTime,
            allowed_microphone_hosts: Vec::new(),
            blocked_microphone_hosts: Vec::new(),
            allowed_camera_hosts: Vec::new(),
            allowed_notification_hosts: Vec::new(),
            ad_block_exception_hosts: Vec::new(),
            dismissed_suggestion_urls: Vec::new(),
            suggestion_usage: Vec::new(),
            keep_awake_hosts: Vec::new(),
            recent_downloads: Vec::new(),
            dark_mode_excluded_hosts: Vec::new(),
            clean_shutdown: true,
            window_placement: None,
            multi_view_layout: None,
        }
    }
}

/// JSON formatter matching C# `System.Text.Json` (`JavaScriptEncoder.Default`, compact numbers).
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct CSharpJsonFormatter;

std::thread_local! {
    static SUPPRESS_PLUS_ESCAPE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

struct SuppressPlusEscapeGuard(bool);

impl SuppressPlusEscapeGuard {
    fn enter() -> Self {
        let prev = SUPPRESS_PLUS_ESCAPE.with(|flag| flag.replace(true));
        Self(prev)
    }
}

impl Drop for SuppressPlusEscapeGuard {
    fn drop(&mut self) {
        SUPPRESS_PLUS_ESCAPE.with(|flag| flag.set(self.0));
    }
}

impl Formatter for CSharpJsonFormatter {
    #[inline]
    fn write_f32<W: io::Write + ?Sized>(&mut self, writer: &mut W, value: f32) -> io::Result<()> {
        if value.is_finite() && value.fract() == 0.0 && value.abs() < 16_777_216.0 {
            let int_val = value as i32;
            return write!(writer, "{int_val}");
        }
        CompactFormatter.write_f32(writer, value)
    }

    #[inline]
    fn write_f64<W: io::Write + ?Sized>(&mut self, writer: &mut W, value: f64) -> io::Result<()> {
        if value.is_finite() && value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
            let int_val = value as i64;
            return write!(writer, "{int_val}");
        }
        CompactFormatter.write_f64(writer, value)
    }

    #[inline]
    fn write_char_escape<W: io::Write + ?Sized>(
        &mut self,
        writer: &mut W,
        char_escape: CharEscape,
    ) -> io::Result<()> {
        match char_escape {
            CharEscape::Quote => writer.write_all(b"\\u0022"),
            other => CompactFormatter.write_char_escape(writer, other),
        }
    }

    #[inline]
    fn write_string_fragment<W: io::Write + ?Sized>(
        &mut self,
        writer: &mut W,
        fragment: &str,
    ) -> io::Result<()> {
        let suppress_plus = SUPPRESS_PLUS_ESCAPE.with(std::cell::Cell::get);
        let bytes = fragment.as_bytes();
        let mut start = 0usize;
        for (idx, &b) in bytes.iter().enumerate() {
            let escape = match b {
                b'&' => b"\\u0026".as_slice(),
                b'<' => b"\\u003C".as_slice(),
                b'>' => b"\\u003E".as_slice(),
                b'\'' => b"\\u0027".as_slice(),
                b'+' if !suppress_plus => b"\\u002B".as_slice(),
                _ => continue,
            };
            if start < idx {
                writer.write_all(&bytes[start..idx])?;
            }
            writer.write_all(escape)?;
            start = idx + 1;
        }
        if start < bytes.len() {
            writer.write_all(&bytes[start..])?;
        }
        Ok(())
    }
}

fn de_null_default_string<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_default())
}

fn de_search_provider_default<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?
        .unwrap_or_else(|| DEFAULT_SEARCH_PROVIDER_ID.to_owned()))
}

fn de_null_default_bool<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    Ok(Option::<bool>::deserialize(deserializer)?.unwrap_or(false))
}

fn de_null_true<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    Ok(Option::<bool>::deserialize(deserializer)?.unwrap_or(true))
}

fn de_null_default_i32<'de, D: Deserializer<'de>>(deserializer: D) -> Result<i32, D::Error> {
    Ok(Option::<i32>::deserialize(deserializer)?.unwrap_or(0))
}

fn de_null_default_vec<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Vec<T>, D::Error> {
    Ok(Option::<Vec<T>>::deserialize(deserializer)?.unwrap_or_default())
}

fn de_skip_null_vec<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Vec<T>, D::Error> {
    struct SkipNullVecVisitor<T>(std::marker::PhantomData<T>);

    impl<'de, T: Deserialize<'de>> Visitor<'de> for SkipNullVecVisitor<T> {
        type Value = Vec<T>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a JSON array or null")
        }

        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }

        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }

        fn visit_some<D2: Deserializer<'de>>(
            self,
            deserializer: D2,
        ) -> Result<Self::Value, D2::Error> {
            deserializer.deserialize_any(self)
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut items = Vec::with_capacity(seq.size_hint().unwrap_or(0));
            while let Some(item) = seq.next_element::<Option<T>>()? {
                if let Some(value) = item {
                    items.push(value);
                }
            }
            Ok(items)
        }
    }

    deserializer.deserialize_option(SkipNullVecVisitor(std::marker::PhantomData))
}

fn parse_csharp_timestamp(raw: &str) -> Result<Timestamp, String> {
    if let Ok(ts) = Timestamp::from_str(raw) {
        return Ok(ts);
    }
    if let Ok(dt) = jiff::civil::DateTime::from_str(raw) {
        return dt
            .to_zoned(TimeZone::UTC)
            .map(|z| z.timestamp())
            .map_err(|err| err.to_string());
    }
    Err(format!("invalid ISO-8601 timestamp: {raw}"))
}

mod datetime_utc_serde {
    use super::*;

    pub fn serialize<S: Serializer>(ts: &Timestamp, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&ts.to_string())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Timestamp, D::Error> {
        let Some(raw) = Option::<String>::deserialize(deserializer)? else {
            return Ok(CSHARP_MIN_TIMESTAMP);
        };
        parse_csharp_timestamp(&raw).map_err(de::Error::custom)
    }
}

mod datetime_offset_utc_serde {
    use super::*;

    pub fn serialize<S: Serializer>(ts: &Timestamp, serializer: S) -> Result<S::Ok, S::Error> {
        let dt = ts.to_zoned(TimeZone::UTC).datetime();
        let _guard = SuppressPlusEscapeGuard::enter();
        serializer.serialize_str(&format!("{dt}+00:00"))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Timestamp, D::Error> {
        let Some(raw) = Option::<String>::deserialize(deserializer)? else {
            return Ok(CSHARP_MIN_TIMESTAMP);
        };
        parse_csharp_timestamp(&raw).map_err(de::Error::custom)
    }
}

mod audio_output_policy_serde {
    use super::*;

    pub fn serialize<S: Serializer>(
        policy: &AudioOutputPolicy,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(policy.as_u8())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<AudioOutputPolicy, D::Error> {
        let value = Option::<i64>::deserialize(deserializer)?;
        Ok(value
            .and_then(|v| u8::try_from(v).ok())
            .and_then(AudioOutputPolicy::from_u8)
            .unwrap_or_default())
    }
}

mod audio_input_policy_serde {
    use super::*;

    pub fn serialize<S: Serializer>(
        policy: &AudioInputPolicy,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(policy.as_u8())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<AudioInputPolicy, D::Error> {
        let value = Option::<i64>::deserialize(deserializer)?;
        Ok(value
            .and_then(|v| u8::try_from(v).ok())
            .and_then(AudioInputPolicy::from_u8)
            .unwrap_or_default())
    }
}

mod site_zoom_vec_serde {
    use super::*;

    #[derive(Serialize, Deserialize)]
    #[serde(default)]
    struct WireSiteZoomEntry {
        #[serde(rename = "Host", deserialize_with = "de_null_default_string")]
        host: String,
        #[serde(rename = "ZoomFactor")]
        zoom_factor: f64,
    }

    impl Default for WireSiteZoomEntry {
        fn default() -> Self {
            Self {
                host: String::new(),
                zoom_factor: 1.0,
            }
        }
    }

    pub fn serialize<S: Serializer>(
        entries: &[SiteZoomEntry],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let mut seq = serializer.serialize_seq(Some(entries.len()))?;
        for entry in entries {
            seq.serialize_element(&WireSiteZoomEntry {
                host: entry.host.clone(),
                zoom_factor: entry.zoom_factor,
            })?;
        }
        seq.end()
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<SiteZoomEntry>, D::Error> {
        let raw_entries: Vec<WireSiteZoomEntry> = de_skip_null_vec(deserializer)?;
        Ok(raw_entries
            .into_iter()
            .map(|entry| SiteZoomEntry {
                host: entry.host,
                zoom_factor: entry.zoom_factor,
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csharp_min_timestamp_matches_year_one() {
        let parsed: Timestamp = "0001-01-01T00:00:00Z".parse().expect("valid min timestamp");
        assert_eq!(parsed, CSHARP_MIN_TIMESTAMP);
    }

    #[test]
    fn csharp_datetime_without_offset_parses_as_utc() {
        let parsed = parse_csharp_timestamp("2026-12-01T11:50:00").expect("civil datetime");
        assert_eq!(parsed.to_string(), "2026-12-01T11:50:00Z");
    }

    #[test]
    fn saved_window_placement_roundtrips_all_presentations() {
        let cases = [
            SavedWindowPlacement::new(960, 0, 960, 540, SavedWindowPresentation::Normal, false),
            SavedWindowPlacement::new(100, 80, 1280, 820, SavedWindowPresentation::Maximized, false),
            SavedWindowPlacement::new(80, 60, 1280, 820, SavedWindowPresentation::FullScreen, true),
            SavedWindowPlacement::new(80, 60, 1280, 820, SavedWindowPresentation::FullScreen, false),
        ];

        for expected in cases {
            let json = serde_json::to_string(&expected).expect("serialize placement");
            let decoded: SavedWindowPlacement =
                serde_json::from_str(&json).expect("deserialize placement");
            assert_eq!(decoded, expected);
        }
    }
}
