//! Shared terminal styles for the panel UI.
//!
//! The palette intentionally leans on terminal foreground colors and reversed
//! emphasis instead of saturated background blocks, so the panel stays close
//! to Rex's native look and works on both light and dark themes.

use ratatui::style::{Color, Modifier, Style};

pub fn title() -> Style {
    Style::default()
        .fg(Color::Cyan)
        .add_modifier(Modifier::BOLD)
}

pub fn text() -> Style {
    Style::default()
}

pub fn muted() -> Style {
    Style::default().fg(Color::DarkGray)
}

pub fn secondary() -> Style {
    Style::default().fg(Color::Gray)
}

pub fn accent() -> Style {
    Style::default()
        .fg(Color::Cyan)
        .add_modifier(Modifier::BOLD)
}

pub fn active_filter() -> Style {
    Style::default()
        .fg(Color::Yellow)
        .add_modifier(Modifier::BOLD)
}

pub fn favorite() -> Style {
    Style::default().fg(Color::Yellow)
}

pub fn managed_icon() -> Style {
    Style::default().fg(Color::Green)
}

pub fn external_icon() -> Style {
    Style::default().fg(Color::Magenta)
}

pub fn selected() -> Style {
    Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
}

pub fn hovered() -> Style {
    Style::default().add_modifier(Modifier::UNDERLINED)
}

pub fn border() -> Style {
    Style::default().fg(Color::DarkGray)
}

pub fn panel_border() -> Style {
    Style::default().fg(Color::DarkGray)
}

pub fn shadow() -> Style {
    Style::default().fg(Color::DarkGray)
}

pub fn form_focus() -> Style {
    Style::default().add_modifier(Modifier::REVERSED)
}

pub fn button(focused: bool, disabled: bool) -> Style {
    if disabled {
        muted()
    } else if focused {
        Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
    } else {
        Style::default().fg(Color::Cyan)
    }
}

pub fn row_action(hovered: bool) -> Style {
    if hovered {
        accent().add_modifier(Modifier::UNDERLINED)
    } else {
        secondary()
    }
}

pub fn warning() -> Style {
    Style::default().fg(Color::Yellow)
}

pub fn error() -> Style {
    Style::default().fg(Color::Red)
}

pub fn success() -> Style {
    Style::default().fg(Color::Green)
}

pub(crate) fn toast(level: crate::panel::ToastLevel) -> Style {
    use crate::panel::ToastLevel;
    let color = match level {
        ToastLevel::Info => Color::Gray,
        ToastLevel::Ok => Color::Green,
        ToastLevel::Warn => Color::Yellow,
        ToastLevel::Error => Color::Red,
    };
    Style::default().fg(color).add_modifier(Modifier::BOLD)
}
