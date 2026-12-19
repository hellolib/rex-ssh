//! Semantic terminal glyphs used by the panel UI.
//!
//! Icons are text-only and never depend on emoji fonts, Nerd Font glyphs, or
//! operating-system branches. The default set uses conservative Unicode text
//! symbols; the ASCII set is a complete fallback for terminals where glyph
//! coverage or cell width differs.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconStyle {
    UnicodeText,
    Ascii,
}

impl IconStyle {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "unicode" | "unicode-text" | "unicodetext" => Some(Self::UnicodeText),
            "ascii" => Some(Self::Ascii),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnicodeText => "unicode",
            Self::Ascii => "ascii",
        }
    }

    pub fn icons(self) -> &'static IconSet {
        match self {
            Self::UnicodeText => &UNICODE_TEXT,
            Self::Ascii => &ASCII,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Selected,
    Host,
    HostActive,
    Edit,
    Copy,
    Delete,
    Close,
    New,
    Overlay,
    Sidecar,
    Settings,
    Help,
    Search,
    Expand,
    Collapse,
    Success,
    Failure,
    Progress,
    Separator,
    Cursor,
}

pub struct IconSet {
    pub selected: &'static str,
    pub host: &'static str,
    pub host_active: &'static str,
    pub edit: &'static str,
    pub copy: &'static str,
    pub delete: &'static str,
    pub close: &'static str,
    pub new: &'static str,
    pub overlay: &'static str,
    pub sidecar: &'static str,
    pub settings: &'static str,
    pub help: &'static str,
    pub search: &'static str,
    pub expand: &'static str,
    pub collapse: &'static str,
    pub success: &'static str,
    pub failure: &'static str,
    pub progress: &'static str,
    pub separator: &'static str,
    pub cursor: &'static str,
}

impl IconSet {
    pub fn get(&self, icon: Icon) -> &'static str {
        match icon {
            Icon::Selected => self.selected,
            Icon::Host => self.host,
            Icon::HostActive => self.host_active,
            Icon::Edit => self.edit,
            Icon::Copy => self.copy,
            Icon::Delete => self.delete,
            Icon::Close => self.close,
            Icon::New => self.new,
            Icon::Overlay => self.overlay,
            Icon::Sidecar => self.sidecar,
            Icon::Settings => self.settings,
            Icon::Help => self.help,
            Icon::Search => self.search,
            Icon::Expand => self.expand,
            Icon::Collapse => self.collapse,
            Icon::Success => self.success,
            Icon::Failure => self.failure,
            Icon::Progress => self.progress,
            Icon::Separator => self.separator,
            Icon::Cursor => self.cursor,
        }
    }
}

pub static UNICODE_TEXT: IconSet = IconSet {
    selected: "›",
    host: "○",
    host_active: "●",
    edit: "✎",
    copy: "⧉",
    delete: "×",
    close: "×",
    new: "+",
    overlay: "▣",
    sidecar: "▤",
    settings: "⚙",
    help: "ⓘ",
    search: "⌕",
    expand: "▾",
    collapse: "▴",
    success: "✓",
    failure: "✗",
    progress: "●",
    separator: "─",
    cursor: "▏",
};

pub static ASCII: IconSet = IconSet {
    selected: ">",
    host: "o",
    host_active: "*",
    edit: "E",
    copy: "C",
    delete: "x",
    close: "x",
    new: "+",
    overlay: "O",
    sidecar: "S",
    settings: "G",
    help: "i",
    search: "/",
    expand: "v",
    collapse: "^",
    success: "+",
    failure: "!",
    progress: ".",
    separator: "-",
    cursor: "|",
};

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_width::UnicodeWidthStr;

    fn all_icons() -> Vec<(&'static str, Icon)> {
        vec![
            ("selected", Icon::Selected),
            ("host", Icon::Host),
            ("host_active", Icon::HostActive),
            ("edit", Icon::Edit),
            ("copy", Icon::Copy),
            ("delete", Icon::Delete),
            ("close", Icon::Close),
            ("new", Icon::New),
            ("overlay", Icon::Overlay),
            ("sidecar", Icon::Sidecar),
            ("settings", Icon::Settings),
            ("help", Icon::Help),
            ("search", Icon::Search),
            ("expand", Icon::Expand),
            ("collapse", Icon::Collapse),
            ("success", Icon::Success),
            ("failure", Icon::Failure),
            ("progress", Icon::Progress),
            ("separator", Icon::Separator),
            ("cursor", Icon::Cursor),
        ]
    }

    #[test]
    fn ascii_set_is_pure_ascii_and_single_width() {
        for (name, icon) in all_icons() {
            let glyph = ASCII.get(icon);
            assert!(
                glyph.is_ascii(),
                "ascii icon {name} must be ASCII, got {glyph:?}"
            );
            assert_eq!(UnicodeWidthStr::width(glyph), 1, "ascii icon {name}");
        }
    }

    #[test]
    fn unicode_set_is_single_width_without_emoji_variants() {
        for (name, icon) in all_icons() {
            let glyph = UNICODE_TEXT.get(icon);
            assert_eq!(UnicodeWidthStr::width(glyph), 1, "unicode icon {name}");
            assert!(
                !glyph.chars().any(|c| c == '\u{fe0e}' || c == '\u{fe0f}'),
                "unicode icon {name} must not use variation selectors"
            );
            assert!(
                !glyph
                    .chars()
                    .any(|c| ('\u{1f000}'..='\u{1faff}').contains(&c)),
                "unicode icon {name} must not use emoji codepoints"
            );
        }
    }

    #[test]
    fn header_icons_are_distinct() {
        for style in [IconStyle::UnicodeText, IconStyle::Ascii] {
            let icons = style.icons();
            let header = [
                Icon::New,
                Icon::Search,
                Icon::Overlay,
                Icon::Sidecar,
                Icon::Settings,
                Icon::Close,
            ]
            .map(|icon| icons.get(icon));
            for (i, a) in header.iter().enumerate() {
                for b in header.iter().skip(i + 1) {
                    assert_ne!(a, b, "header icons collide in {style:?}");
                }
            }
        }
    }

    #[test]
    fn icon_style_parses_stable_values() {
        assert_eq!(IconStyle::parse("unicode"), Some(IconStyle::UnicodeText));
        assert_eq!(IconStyle::parse("ASCII"), Some(IconStyle::Ascii));
        assert_eq!(IconStyle::parse("unknown"), None);
        assert_eq!(IconStyle::UnicodeText.as_str(), "unicode");
        assert_eq!(IconStyle::Ascii.as_str(), "ascii");
    }
}
