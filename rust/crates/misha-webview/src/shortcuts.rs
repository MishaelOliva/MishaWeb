//! Keyboard shortcut definitions and virtual-key mapper matching
//! `desktop/MainForm.Chrome.cs:2590-2880`.

use serde::{Deserialize, Serialize};

/// Modifier key bitmask state passed from the host window or WebView accelerator callback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct KeyModifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

impl KeyModifiers {
    pub const NONE: Self = Self {
        ctrl: false,
        alt: false,
        shift: false,
    };

    #[must_use]
    pub const fn new(ctrl: bool, alt: bool, shift: bool) -> Self {
        Self { ctrl, alt, shift }
    }

    #[must_use]
    pub const fn ctrl() -> Self {
        Self::new(true, false, false)
    }

    #[must_use]
    pub const fn alt() -> Self {
        Self::new(false, true, false)
    }

    #[must_use]
    pub const fn shift() -> Self {
        Self::new(false, false, true)
    }

    #[must_use]
    pub const fn ctrl_shift() -> Self {
        Self::new(true, false, true)
    }

    #[must_use]
    pub const fn ctrl_alt() -> Self {
        Self::new(true, true, false)
    }
}

/// High-level browser command triggered by keyboard shortcuts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BrowserShortcut {
    ShowCommandPalette,
    FocusAddressBar,
    OpenPrivateWindow,
    ShowTabListMenu,
    NewTab,
    CloseTab,
    RestoreClosedTab,
    MruSwitchForward,
    MruSwitchBackward,
    NextTab,
    PreviousTab,
    GoBack,
    GoForward,
    GoHome,
    HardReload,
    ReloadOrStop,
    ShowHistory,
    ShowSavedItems,
    ClearBrowsingData,
    ToggleMuteTab,
    FindNext,
    FindPrevious,
    PrintPage,
    CapturePage,
    ShowFindBar,
    ShowDownloads,
    ToggleReaderMode,
    ToggleBookmark,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    ToggleFullScreen,
    DismissOrStop,
    AddMultiViewPane,
    ExitMultiView,
    FocusMultiViewPane(u8),
    ToggleMultiViewPaneMaximized,
    SwapMultiViewPane,
    ActivateTab(u8),
    ActivateLastTab,
    OpenDevTools,
    TogglePictureInPicture,
}

// Win32 Virtual-Key codes (`WinUser.h`) declared locally so this crate stays free of `windows*` deps.
const VK_TAB: u32 = 0x09;
const VK_ESCAPE: u32 = 0x1B;
const VK_PRIOR: u32 = 0x21; // PageUp
const VK_NEXT: u32 = 0x22; // PageDown
const VK_HOME: u32 = 0x24;
const VK_LEFT: u32 = 0x25;
const VK_RIGHT: u32 = 0x27;
const VK_DELETE: u32 = 0x2E;

const VK_0: u32 = 0x30;
const VK_1: u32 = 0x31;
const VK_4: u32 = 0x34;
const VK_8: u32 = 0x38;
const VK_9: u32 = 0x39;

const VK_A: u32 = 0x41;
const VK_D: u32 = 0x44;
const VK_F: u32 = 0x46;
const VK_G: u32 = 0x47;
const VK_H: u32 = 0x48;
const VK_I: u32 = 0x49;
const VK_J: u32 = 0x4A;
const VK_K: u32 = 0x4B;
const VK_L: u32 = 0x4C;
const VK_M: u32 = 0x4D;
const VK_N: u32 = 0x4E;
const VK_O: u32 = 0x4F;
const VK_P: u32 = 0x50;
const VK_R: u32 = 0x52;
const VK_S: u32 = 0x53;
const VK_T: u32 = 0x54;
const VK_W: u32 = 0x57;
const VK_Z: u32 = 0x5A;

const VK_NUMPAD0: u32 = 0x60;
const VK_ADD: u32 = 0x6B;
const VK_SUBTRACT: u32 = 0x6D;

const VK_F3: u32 = 0x72;
const VK_F5: u32 = 0x74;
const VK_F6: u32 = 0x75;
const VK_F9: u32 = 0x78;
const VK_F11: u32 = 0x7A;
const VK_F12: u32 = 0x7B;

const VK_OEM_PLUS: u32 = 0xBB;
const VK_OEM_MINUS: u32 = 0xBD;
const VK_OEM_5: u32 = 0xDC; // Keys.OemPipe (`\` / `|`)

/// Maps a Win32 virtual-key code and modifier state to a `BrowserShortcut`,
/// matching `desktop/MainForm.Chrome.cs:2590-2880` plus DevTools (`F12`, `Ctrl+Shift+I`).
#[must_use]
pub const fn map_virtual_key_to_shortcut(vk: u32, mods: KeyModifiers) -> Option<BrowserShortcut> {
    match (mods.ctrl, mods.alt, mods.shift, vk) {
        // Ctrl+Shift+*
        (true, false, true, VK_P) => Some(BrowserShortcut::ShowCommandPalette),
        (true, false, true, VK_N) => Some(BrowserShortcut::OpenPrivateWindow),
        (true, false, true, VK_A) => Some(BrowserShortcut::ShowTabListMenu),
        (true, false, true, VK_T) => Some(BrowserShortcut::RestoreClosedTab),
        (true, false, true, VK_TAB) => Some(BrowserShortcut::MruSwitchBackward),
        (true, false, true, VK_R) | (true, false, true, VK_F5) => Some(BrowserShortcut::HardReload),
        (true, false, true, VK_O) => Some(BrowserShortcut::ShowSavedItems),
        (true, false, true, VK_DELETE) => Some(BrowserShortcut::ClearBrowsingData),
        (true, false, true, VK_G) => Some(BrowserShortcut::FindPrevious),
        (true, false, true, VK_S) => Some(BrowserShortcut::CapturePage),
        (true, false, true, VK_OEM_PLUS) => Some(BrowserShortcut::ZoomIn),
        (true, false, true, VK_OEM_5) => Some(BrowserShortcut::AddMultiViewPane),
        (true, false, true, VK_0) => Some(BrowserShortcut::ExitMultiView),
        (true, false, true, VK_I) => Some(BrowserShortcut::OpenDevTools),

        // Ctrl+Alt+*
        (true, true, false, VK_1..=VK_4) => {
            Some(BrowserShortcut::FocusMultiViewPane((vk - VK_1) as u8))
        }
        (true, true, false, VK_Z) => Some(BrowserShortcut::ToggleMultiViewPaneMaximized),
        (true, true, false, VK_S) => Some(BrowserShortcut::SwapMultiViewPane),

        // Ctrl+*
        (true, false, false, VK_K) | (true, false, false, VK_L) => {
            Some(BrowserShortcut::FocusAddressBar)
        }
        (true, false, false, VK_T) => Some(BrowserShortcut::NewTab),
        (true, false, false, VK_W) => Some(BrowserShortcut::CloseTab),
        (true, false, false, VK_TAB) => Some(BrowserShortcut::MruSwitchForward),
        (true, false, false, VK_NEXT) => Some(BrowserShortcut::NextTab),
        (true, false, false, VK_PRIOR) => Some(BrowserShortcut::PreviousTab),
        (true, false, false, VK_F5) => Some(BrowserShortcut::HardReload),
        (true, false, false, VK_R) => Some(BrowserShortcut::ReloadOrStop),
        (true, false, false, VK_H) => Some(BrowserShortcut::ShowHistory),
        (true, false, false, VK_M) => Some(BrowserShortcut::ToggleMuteTab),
        (true, false, false, VK_G) => Some(BrowserShortcut::FindNext),
        (true, false, false, VK_P) => Some(BrowserShortcut::PrintPage),
        (true, false, false, VK_F) => Some(BrowserShortcut::ShowFindBar),
        (true, false, false, VK_J) => Some(BrowserShortcut::ShowDownloads),
        (true, false, false, VK_D) => Some(BrowserShortcut::ToggleBookmark),
        (true, false, false, VK_OEM_PLUS) | (true, false, false, VK_ADD) => {
            Some(BrowserShortcut::ZoomIn)
        }
        (true, false, false, VK_OEM_MINUS) | (true, false, false, VK_SUBTRACT) => {
            Some(BrowserShortcut::ZoomOut)
        }
        (true, false, false, VK_0) | (true, false, false, VK_NUMPAD0) => {
            Some(BrowserShortcut::ZoomReset)
        }
        (true, false, false, VK_1..=VK_8) => Some(BrowserShortcut::ActivateTab((vk - VK_1) as u8)),
        (true, false, false, VK_9) => Some(BrowserShortcut::ActivateLastTab),

        // Alt+*
        (false, true, false, VK_LEFT) => Some(BrowserShortcut::GoBack),
        (false, true, false, VK_RIGHT) => Some(BrowserShortcut::GoForward),
        (false, true, false, VK_HOME) => Some(BrowserShortcut::GoHome),

        // Shift+*
        (false, false, true, VK_F3) => Some(BrowserShortcut::FindPrevious),

        // Unmodified function / navigation keys
        (false, false, false, VK_F6) => Some(BrowserShortcut::FocusAddressBar),
        (false, false, false, VK_F5) => Some(BrowserShortcut::ReloadOrStop),
        (false, false, false, VK_F9) => Some(BrowserShortcut::ToggleReaderMode),
        (false, false, false, VK_F3) => Some(BrowserShortcut::FindNext),
        (false, false, false, VK_F11) => Some(BrowserShortcut::ToggleFullScreen),
        (false, false, false, VK_F12) => Some(BrowserShortcut::OpenDevTools),
        (false, false, false, VK_ESCAPE) => Some(BrowserShortcut::DismissOrStop),

        _ => None,
    }
}

/// Maps `Shift+G` inside the find bar (when the find box itself does not have focus)
/// to `FindPrevious`, matching `desktop/MainForm.Chrome.cs:2710-2721`.
#[must_use]
pub const fn map_find_bar_shortcut(
    vk: u32,
    mods: KeyModifiers,
    find_bar_visible: bool,
    find_box_focused: bool,
) -> Option<BrowserShortcut> {
    if find_bar_visible && !find_box_focused && !mods.ctrl && !mods.alt && mods.shift && vk == VK_G
    {
        return Some(BrowserShortcut::FindPrevious);
    }
    map_virtual_key_to_shortcut(vk, mods)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_all_primary_chrome_shortcuts() {
        assert_eq!(
            map_virtual_key_to_shortcut(VK_P, KeyModifiers::ctrl_shift()),
            Some(BrowserShortcut::ShowCommandPalette)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_K, KeyModifiers::ctrl()),
            Some(BrowserShortcut::FocusAddressBar)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_L, KeyModifiers::ctrl()),
            Some(BrowserShortcut::FocusAddressBar)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_F6, KeyModifiers::NONE),
            Some(BrowserShortcut::FocusAddressBar)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_N, KeyModifiers::ctrl_shift()),
            Some(BrowserShortcut::OpenPrivateWindow)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_A, KeyModifiers::ctrl_shift()),
            Some(BrowserShortcut::ShowTabListMenu)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_T, KeyModifiers::ctrl()),
            Some(BrowserShortcut::NewTab)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_W, KeyModifiers::ctrl()),
            Some(BrowserShortcut::CloseTab)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_T, KeyModifiers::ctrl_shift()),
            Some(BrowserShortcut::RestoreClosedTab)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_TAB, KeyModifiers::ctrl()),
            Some(BrowserShortcut::MruSwitchForward)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_TAB, KeyModifiers::ctrl_shift()),
            Some(BrowserShortcut::MruSwitchBackward)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_NEXT, KeyModifiers::ctrl()),
            Some(BrowserShortcut::NextTab)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_PRIOR, KeyModifiers::ctrl()),
            Some(BrowserShortcut::PreviousTab)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_LEFT, KeyModifiers::alt()),
            Some(BrowserShortcut::GoBack)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_RIGHT, KeyModifiers::alt()),
            Some(BrowserShortcut::GoForward)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_HOME, KeyModifiers::alt()),
            Some(BrowserShortcut::GoHome)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_R, KeyModifiers::ctrl_shift()),
            Some(BrowserShortcut::HardReload)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_F5, KeyModifiers::ctrl()),
            Some(BrowserShortcut::HardReload)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_F5, KeyModifiers::ctrl_shift()),
            Some(BrowserShortcut::HardReload)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_R, KeyModifiers::ctrl()),
            Some(BrowserShortcut::ReloadOrStop)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_F5, KeyModifiers::NONE),
            Some(BrowserShortcut::ReloadOrStop)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_H, KeyModifiers::ctrl()),
            Some(BrowserShortcut::ShowHistory)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_O, KeyModifiers::ctrl_shift()),
            Some(BrowserShortcut::ShowSavedItems)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_DELETE, KeyModifiers::ctrl_shift()),
            Some(BrowserShortcut::ClearBrowsingData)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_M, KeyModifiers::ctrl()),
            Some(BrowserShortcut::ToggleMuteTab)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_G, KeyModifiers::ctrl()),
            Some(BrowserShortcut::FindNext)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_G, KeyModifiers::ctrl_shift()),
            Some(BrowserShortcut::FindPrevious)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_F3, KeyModifiers::NONE),
            Some(BrowserShortcut::FindNext)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_F3, KeyModifiers::shift()),
            Some(BrowserShortcut::FindPrevious)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_P, KeyModifiers::ctrl()),
            Some(BrowserShortcut::PrintPage)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_S, KeyModifiers::ctrl_shift()),
            Some(BrowserShortcut::CapturePage)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_F, KeyModifiers::ctrl()),
            Some(BrowserShortcut::ShowFindBar)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_J, KeyModifiers::ctrl()),
            Some(BrowserShortcut::ShowDownloads)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_F9, KeyModifiers::NONE),
            Some(BrowserShortcut::ToggleReaderMode)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_D, KeyModifiers::ctrl()),
            Some(BrowserShortcut::ToggleBookmark)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_OEM_PLUS, KeyModifiers::ctrl()),
            Some(BrowserShortcut::ZoomIn)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_ADD, KeyModifiers::ctrl()),
            Some(BrowserShortcut::ZoomIn)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_OEM_PLUS, KeyModifiers::ctrl_shift()),
            Some(BrowserShortcut::ZoomIn)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_OEM_MINUS, KeyModifiers::ctrl()),
            Some(BrowserShortcut::ZoomOut)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_SUBTRACT, KeyModifiers::ctrl()),
            Some(BrowserShortcut::ZoomOut)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_0, KeyModifiers::ctrl()),
            Some(BrowserShortcut::ZoomReset)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_NUMPAD0, KeyModifiers::ctrl()),
            Some(BrowserShortcut::ZoomReset)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_F11, KeyModifiers::NONE),
            Some(BrowserShortcut::ToggleFullScreen)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_ESCAPE, KeyModifiers::NONE),
            Some(BrowserShortcut::DismissOrStop)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_F12, KeyModifiers::NONE),
            Some(BrowserShortcut::OpenDevTools)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_I, KeyModifiers::ctrl_shift()),
            Some(BrowserShortcut::OpenDevTools)
        );
    }

    #[test]
    fn maps_multiview_and_tab_index_shortcuts() {
        assert_eq!(
            map_virtual_key_to_shortcut(VK_OEM_5, KeyModifiers::ctrl_shift()),
            Some(BrowserShortcut::AddMultiViewPane)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_0, KeyModifiers::ctrl_shift()),
            Some(BrowserShortcut::ExitMultiView)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_1, KeyModifiers::ctrl_alt()),
            Some(BrowserShortcut::FocusMultiViewPane(0))
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_4, KeyModifiers::ctrl_alt()),
            Some(BrowserShortcut::FocusMultiViewPane(3))
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_Z, KeyModifiers::ctrl_alt()),
            Some(BrowserShortcut::ToggleMultiViewPaneMaximized)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_S, KeyModifiers::ctrl_alt()),
            Some(BrowserShortcut::SwapMultiViewPane)
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_1, KeyModifiers::ctrl()),
            Some(BrowserShortcut::ActivateTab(0))
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_8, KeyModifiers::ctrl()),
            Some(BrowserShortcut::ActivateTab(7))
        );
        assert_eq!(
            map_virtual_key_to_shortcut(VK_9, KeyModifiers::ctrl()),
            Some(BrowserShortcut::ActivateLastTab)
        );
    }

    #[test]
    fn plain_keys_and_find_bar_context() {
        assert_eq!(
            map_virtual_key_to_shortcut(VK_G, KeyModifiers::shift()),
            None
        );
        assert_eq!(
            map_find_bar_shortcut(VK_G, KeyModifiers::shift(), true, false),
            Some(BrowserShortcut::FindPrevious)
        );
        assert_eq!(
            map_find_bar_shortcut(VK_G, KeyModifiers::shift(), true, true),
            None
        );
        assert_eq!(
            map_find_bar_shortcut(VK_G, KeyModifiers::shift(), false, false),
            None
        );
    }
}
