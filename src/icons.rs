//! Semantic terminal glyphs used by the panel UI.
//!
//! Keep icons here so a future preset (ASCII / Nerd Font) can be swapped in
//! one place without pulling in a font or icon dependency.

pub const SELECTED: &str = "❯";
pub const HOST: &str = "🖥\u{fe0e}";
pub const HOST_SCREEN: &str = "🖵\u{fe0e}";

pub fn host_glyph(icon: &crate::model::HostIcon) -> &'static str {
    match icon {
        crate::model::HostIcon::Monitor => HOST,
        crate::model::HostIcon::Screen => HOST_SCREEN,
    }
}
pub const BULLET: &str = "●";
pub const NEW: &str = "+";
pub const LAYOUT: &str = "▤";
pub const SETTINGS: &str = "⚙";
pub const HELP: &str = "?";
pub const CLOSE: &str = "×";
pub const SEARCH: &str = "⌕";
pub const CURSOR: &str = "▏";
pub const OK: &str = "✓";
pub const FAIL: &str = "✗";
