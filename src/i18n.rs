/// Supported locale identifiers used by rust-i18n locale files.
pub const ZH_CN: &str = "zh-CN";
pub const EN_US: &str = "en-US";

/// Initialize the global rust-i18n locale from the environment.
pub fn init_locale() {
    apply_configured_language("auto");
}

/// Apply the persisted language setting. `auto` falls back to environment
/// detection; explicit `zh-CN` / `en-US` values pin the locale.
pub fn apply_configured_language(language: &str) {
    let locale = resolve_configured_locale(language, |key| std::env::var(key).ok());
    rust_i18n::set_locale(locale);
}

/// Resolve the locale id a language setting maps to without touching global state.
pub fn resolve_configured_locale<F>(language: &str, get: F) -> &'static str
where
    F: FnMut(&str) -> Option<String>,
{
    match language.trim().to_ascii_lowercase().replace('_', "-") {
        v if v == "zh-cn" || v == "zh" => ZH_CN,
        v if v == "en-us" || v == "en" => EN_US,
        _ => detect_locale_from(get),
    }
}

/// Resolve the locale from environment variables.
///
/// Precedence: REX_SSH_LANG > LC_ALL > LC_MESSAGES > LANG.
/// Chinese variants (`zh_CN*`, `zh-CN*`, `zh*`) map to `zh-CN`; everything
/// else falls back to `en-US`.
pub fn detect_locale_from<F>(mut get: F) -> &'static str
where
    F: FnMut(&str) -> Option<String>,
{
    for key in ["REX_SSH_LANG", "LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Some(value) = get(key) {
            let value = value.trim();
            if value.is_empty() {
                continue;
            }
            if is_chinese_locale(value) {
                return ZH_CN;
            }
            return EN_US;
        }
    }
    EN_US
}

fn is_chinese_locale(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    let normalized = lower.replace('_', "-");
    normalized == "zh"
        || normalized == "zh-cn"
        || normalized.starts_with("zh-cn.")
        || normalized.starts_with("zh-cn@")
        || normalized.starts_with("zh-hans")
        || normalized == "zh-tw"
        || normalized == "zh-hk"
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::collections::HashMap;

    fn detect(env: &[(&str, &str)]) -> &'static str {
        let map: HashMap<&str, &str> = env.iter().copied().collect();
        detect_locale_from(|key| map.get(key).map(|v| (*v).to_string()))
    }

    #[test]
    fn locale_precedence_and_normalization() {
        assert_eq!(detect(&[]), EN_US);
        assert_eq!(detect(&[("LANG", "zh_CN.UTF-8")]), ZH_CN);
        assert_eq!(detect(&[("LANG", "zh-CN")]), ZH_CN);
        assert_eq!(detect(&[("LANG", "zh_CN.UTF-8")]), ZH_CN);
        assert_eq!(detect(&[("LANG", "en_US.UTF-8")]), EN_US);
        assert_eq!(
            detect(&[("LANG", "zh_CN.UTF-8"), ("LC_MESSAGES", "en_US.UTF-8")]),
            EN_US
        );
        assert_eq!(
            detect(&[("LANG", "zh_CN.UTF-8"), ("LC_ALL", "en_US.UTF-8")]),
            EN_US
        );
        assert_eq!(
            detect(&[
                ("LANG", "en_US.UTF-8"),
                ("LC_ALL", "en_US.UTF-8"),
                ("REX_SSH_LANG", "zh_CN")
            ]),
            ZH_CN
        );
        assert_eq!(
            detect(&[("LANG", "zh_CN.UTF-8"), ("REX_SSH_LANG", "en-US")]),
            EN_US
        );
        assert_eq!(
            detect(&[
                ("LANG", "zh_CN.UTF-8"),
                ("LC_ALL", ""),
                ("REX_SSH_LANG", "  ")
            ]),
            ZH_CN
        );
    }

    #[test]
    fn locale_files_have_matching_keys() {
        let en = include_str!("../locales/en-US.yml");
        let zh = include_str!("../locales/zh-CN.yml");
        let en_keys = collect_yaml_keys(en);
        let zh_keys = collect_yaml_keys(zh);
        assert!(!en_keys.is_empty(), "en-US locale should not be empty");
        assert_eq!(
            en_keys, zh_keys,
            "en-US and zh-CN locale files must contain the same keys"
        );
    }

    #[test]
    fn configured_language_overrides_environment() {
        assert_eq!(
            resolve_configured_locale("zh_CN", |_| Some("en_US.UTF-8".into())),
            ZH_CN
        );
        assert_eq!(
            resolve_configured_locale("en-US", |_| Some("zh_CN.UTF-8".into())),
            EN_US
        );
        assert_eq!(
            resolve_configured_locale("auto", |key| (key == "LANG").then(|| "zh_CN.UTF-8".into())),
            ZH_CN
        );
    }

    #[test]
    fn translations_render_in_both_locales() {
        let en = rust_i18n::t!("panel.list.title", locale = EN_US, count = 3);
        let zh = rust_i18n::t!("panel.list.title", locale = ZH_CN, count = 3);
        assert_eq!(en, " Hosts (3) ");
        assert_eq!(zh, " 主机 (3) ");
        let en = rust_i18n::t!("panel.toast.copied_managed", locale = EN_US, alias = "prod");
        let zh = rust_i18n::t!("panel.toast.copied_managed", locale = ZH_CN, alias = "prod");
        assert_eq!(en, "Imported as managed host: prod");
        assert_eq!(zh, "已导入为受管主机：prod");
    }

    fn collect_yaml_keys(content: &str) -> BTreeSet<String> {
        let mut stack: Vec<(usize, String)> = Vec::new();
        let mut keys = BTreeSet::new();
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let indent = line.len() - line.trim_start().len();
            let Some((key, rest)) = trimmed.split_once(':') else {
                continue;
            };
            let key = key.trim().trim_matches('"');
            while let Some((top_indent, _)) = stack.last() {
                if *top_indent >= indent {
                    stack.pop();
                } else {
                    break;
                }
            }
            let full = if let Some((_, parent)) = stack.last() {
                format!("{parent}.{key}")
            } else {
                key.to_string()
            };
            if rest.trim().is_empty() {
                stack.push((indent, full));
            } else {
                keys.insert(full);
            }
        }
        keys
    }
}
