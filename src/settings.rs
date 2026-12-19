use crate::model::{EffectiveSettings, SettingsPatch};
use crate::paths::Paths;
use crate::storage::load_settings_patch;
use rust_i18n::t;

#[derive(Debug, Clone)]
pub struct ResolvedSettings {
    pub setup: SettingsPatch,
    pub file: SettingsPatch,
    pub effective: EffectiveSettings,
}

impl ResolvedSettings {
    pub fn load(paths: &Paths, setup: SettingsPatch) -> Result<Self, String> {
        let file = load_settings_patch(paths)?;
        let mut effective = EffectiveSettings::default();
        effective.apply(&setup)?;
        effective.apply(&file)?;
        Ok(Self {
            setup,
            file,
            effective,
        })
    }

    pub fn source_label(&self, field: &str) -> &'static str {
        let file_set = match field {
            "panel_layout" => self.file.panel_layout.is_some(),
            "panel_ratio" => self.file.panel_ratio.is_some(),
            "open_mode" => self.file.open_mode.is_some(),
            "auto_import_external" => self.file.auto_import_external.is_some(),
            "jump_on_open" => self.file.jump_on_open.is_some(),
            "language" => self.file.language.is_some(),
            "icon_style" => self.file.icon_style.is_some(),
            _ => false,
        };
        if file_set {
            return "settings.json";
        }
        let setup_set = match field {
            "panel_layout" => self.setup.panel_layout.is_some(),
            "panel_ratio" => self.setup.panel_ratio.is_some(),
            "open_mode" => self.setup.open_mode.is_some(),
            "auto_import_external" => self.setup.auto_import_external.is_some(),
            "jump_on_open" => self.setup.jump_on_open.is_some(),
            "language" => self.setup.language.is_some(),
            "icon_style" => self.setup.icon_style.is_some(),
            _ => false,
        };
        if setup_set {
            return "setup";
        }
        "default"
    }
}

pub fn setup_patch_from_env() -> SettingsPatch {
    std::env::var("REX_SSH_SETUP")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .and_then(|s| serde_json::from_str::<SettingsPatch>(&s).ok())
        .unwrap_or_default()
}

pub fn parse_setup_json(raw: Option<&str>) -> Result<SettingsPatch, String> {
    match raw {
        None => Ok(SettingsPatch::default()),
        Some(s) if s.trim().is_empty() => Ok(SettingsPatch::default()),
        Some(s) => serde_json::from_str(s)
            .map_err(|e| t!("settings.invalid_setup_json", error = e).to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn precedence_default_setup_file() {
        let dir = tempfile::tempdir().unwrap();
        let vars = vec![
            ("HOME".into(), dir.path().to_string_lossy().into_owned()),
            (
                "REX_SSH_DATA_DIR".into(),
                dir.path().join("data").to_string_lossy().into_owned(),
            ),
        ];
        let paths = Paths::resolve(&vars);
        let setup = SettingsPatch {
            panel_layout: Some("overlay".into()),
            panel_ratio: Some(0.3),
            ..Default::default()
        };
        let resolved = ResolvedSettings::load(&paths, setup).unwrap();
        assert_eq!(resolved.effective.panel_layout, "overlay");
        assert_eq!(resolved.source_label("panel_layout"), "setup");
        assert_eq!(resolved.source_label("open_mode"), "default");

        crate::storage::save_settings_patch(
            &paths,
            &SettingsPatch {
                open_mode: Some("session".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let resolved = ResolvedSettings::load(&paths, SettingsPatch::default()).unwrap();
        assert_eq!(resolved.effective.open_mode, "session");
        assert_eq!(resolved.source_label("open_mode"), "settings.json");
        assert_eq!(resolved.effective.panel_layout, "overlay");
        assert_eq!(resolved.effective.panel_ratio, 0.30);
        assert!(!resolved.effective.auto_import_external);
        assert!(resolved.effective.jump_on_open);
        assert_eq!(resolved.source_label("auto_import_external"), "default");
        assert_eq!(resolved.source_label("jump_on_open"), "default");
    }

    #[test]
    fn boolean_settings_precedence_and_validation() {
        let dir = tempfile::tempdir().unwrap();
        let vars = vec![
            ("HOME".into(), dir.path().to_string_lossy().into_owned()),
            (
                "REX_SSH_DATA_DIR".into(),
                dir.path().join("data").to_string_lossy().into_owned(),
            ),
        ];
        let paths = Paths::resolve(&vars);
        let setup = SettingsPatch {
            auto_import_external: Some(true),
            jump_on_open: Some(false),
            ..Default::default()
        };
        let resolved = ResolvedSettings::load(&paths, setup).unwrap();
        assert!(resolved.effective.auto_import_external);
        assert!(!resolved.effective.jump_on_open);
        assert_eq!(resolved.source_label("auto_import_external"), "setup");
        assert_eq!(resolved.source_label("jump_on_open"), "setup");

        crate::storage::save_settings_patch(
            &paths,
            &SettingsPatch {
                auto_import_external: Some(false),
                ..Default::default()
            },
        )
        .unwrap();
        let resolved = ResolvedSettings::load(&paths, SettingsPatch::default()).unwrap();
        assert!(!resolved.effective.auto_import_external);
        assert_eq!(
            resolved.source_label("auto_import_external"),
            "settings.json"
        );
        assert_eq!(resolved.source_label("jump_on_open"), "default");
    }

    #[test]
    fn invalid_settings_rejected() {
        let mut e = EffectiveSettings::default();
        assert!(e
            .apply(&SettingsPatch {
                panel_ratio: Some(1.5),
                ..Default::default()
            })
            .is_err());
    }

    #[test]
    fn language_persists_through_save_settings() {
        let dir = tempfile::tempdir().unwrap();
        let vars = vec![
            ("HOME".into(), dir.path().to_string_lossy().into_owned()),
            (
                "REX_SSH_DATA_DIR".into(),
                dir.path().join("data").to_string_lossy().into_owned(),
            ),
        ];
        let paths = Paths::resolve(&vars);
        crate::service::save_settings(
            &paths,
            &SettingsPatch {
                language: Some("en-US".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let resolved = ResolvedSettings::load(&paths, SettingsPatch::default()).unwrap();
        assert_eq!(resolved.effective.language, "en-US");
        assert_eq!(resolved.source_label("language"), "settings.json");
    }

    #[test]
    fn language_setting_normalizes_and_validates() {
        let mut e = EffectiveSettings::default();
        assert_eq!(e.language, "auto");
        e.apply(&SettingsPatch {
            language: Some("zh_CN".into()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(e.language, "zh-CN");
        e.apply(&SettingsPatch {
            language: Some("en".into()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(e.language, "en-US");
        assert!(e
            .apply(&SettingsPatch {
                language: Some("fr".into()),
                ..Default::default()
            })
            .is_err());
    }

    #[test]
    fn icon_style_setting_validates_and_applies() {
        let mut e = EffectiveSettings::default();
        assert_eq!(e.icon_style, "unicode");
        e.apply(&SettingsPatch {
            icon_style: Some("ASCII".into()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(e.icon_style, "ascii");
        e.apply(&SettingsPatch {
            icon_style: Some("unicode-text".into()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(e.icon_style, "unicode");
        assert!(e
            .apply(&SettingsPatch {
                icon_style: Some("nerd".into()),
                ..Default::default()
            })
            .is_err());
        assert_eq!(e.icon_style, "unicode");
    }

    #[test]
    fn icon_style_precedence_default_setup_file() {
        let dir = tempfile::tempdir().unwrap();
        let vars = vec![
            ("HOME".into(), dir.path().to_string_lossy().into_owned()),
            (
                "REX_SSH_DATA_DIR".into(),
                dir.path().join("data").to_string_lossy().into_owned(),
            ),
        ];
        let paths = Paths::resolve(&vars);
        let resolved = ResolvedSettings::load(&paths, SettingsPatch::default()).unwrap();
        assert_eq!(resolved.effective.icon_style, "unicode");
        assert_eq!(resolved.source_label("icon_style"), "default");

        let setup = SettingsPatch {
            icon_style: Some("ascii".into()),
            ..Default::default()
        };
        let resolved = ResolvedSettings::load(&paths, setup).unwrap();
        assert_eq!(resolved.effective.icon_style, "ascii");
        assert_eq!(resolved.source_label("icon_style"), "setup");

        crate::storage::save_settings_patch(
            &paths,
            &SettingsPatch {
                icon_style: Some("unicode".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let resolved = ResolvedSettings::load(&paths, SettingsPatch::default()).unwrap();
        assert_eq!(resolved.effective.icon_style, "unicode");
        assert_eq!(resolved.source_label("icon_style"), "settings.json");
    }
}
