//! Semantic terminal glyphs used by the panel UI.
//!
//! Icons are text-only and never depend on emoji fonts, Nerd Font glyphs, or
//! operating-system branches. The set uses conservative Unicode text symbols.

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
    Help,
    Layout,
    LayoutOverlay,
    Settings,
    Search,
    Expand,
    Collapse,
    CollapsedRight,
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
    pub help: &'static str,
    pub layout: &'static str,
    pub layout_overlay: &'static str,
    pub settings: &'static str,
    pub search: &'static str,
    pub expand: &'static str,
    pub collapse: &'static str,
    pub collapsed_right: &'static str,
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
            Icon::Help => self.help,
            Icon::Layout => self.layout,
            Icon::LayoutOverlay => self.layout_overlay,
            Icon::Settings => self.settings,
            Icon::Search => self.search,
            Icon::Expand => self.expand,
            Icon::Collapse => self.collapse,
            Icon::CollapsedRight => self.collapsed_right,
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
    copy: "⎘",
    delete: "×",
    close: "×",
    new: "+",
    help: "i",
    layout: "⊞",
    layout_overlay: "⊡",
    settings: "⚙",
    search: "⌕",
    expand: "▾",
    collapse: "▴",
    collapsed_right: "▸",
    success: "✓",
    failure: "✗",
    progress: "●",
    separator: "─",
    cursor: "▏",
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
            ("help", Icon::Help),
            ("layout", Icon::Layout),
            ("layout_overlay", Icon::LayoutOverlay),
            ("settings", Icon::Settings),
            ("search", Icon::Search),
            ("expand", Icon::Expand),
            ("collapse", Icon::Collapse),
            ("collapsed_right", Icon::CollapsedRight),
            ("success", Icon::Success),
            ("failure", Icon::Failure),
            ("progress", Icon::Progress),
            ("separator", Icon::Separator),
            ("cursor", Icon::Cursor),
        ]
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
    fn core_icons_are_distinct() {
        let core = [
            Icon::Selected,
            Icon::Host,
            Icon::HostActive,
            Icon::Copy,
            Icon::New,
            Icon::Help,
            Icon::Layout,
            Icon::LayoutOverlay,
            Icon::Settings,
            Icon::Search,
            Icon::Close,
        ]
        .map(|icon| UNICODE_TEXT.get(icon));
        for (i, a) in core.iter().enumerate() {
            for b in core.iter().skip(i + 1) {
                assert_ne!(a, b, "core icons collide");
            }
        }
    }
}
