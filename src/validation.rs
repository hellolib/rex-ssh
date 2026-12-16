use crate::model::HostRecord;

pub const MAX_ALIAS_LEN: usize = 128;

pub fn validate_alias(alias: &str) -> Result<(), String> {
    if alias.is_empty() {
        return Err("alias 不能为空".to_string());
    }
    if alias.len() > MAX_ALIAS_LEN {
        return Err(format!("alias 过长（最多 {MAX_ALIAS_LEN} 字符）"));
    }
    if alias.starts_with('-') {
        return Err("alias 不能以 - 开头".to_string());
    }
    if let Some(ch) = alias
        .chars()
        .find(|c| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '@' | '-')))
    {
        return Err(format!("alias 包含非法字符: {ch:?}"));
    }
    Ok(())
}

pub fn validate_hostname(hostname: &str) -> Result<(), String> {
    if hostname.is_empty() {
        return Err("hostname 不能为空".to_string());
    }
    if hostname.len() > 255 {
        return Err("hostname 过长".to_string());
    }
    if hostname.starts_with('-') {
        return Err("hostname 不能以 - 开头".to_string());
    }
    for ch in hostname.chars() {
        if ch.is_whitespace() || ch.is_control() || matches!(ch, '"' | '\'' | '\\' | ';' | '#') {
            return Err(format!("hostname 包含非法字符: {ch:?}"));
        }
    }
    Ok(())
}

pub fn validate_user(user: &str) -> Result<(), String> {
    if user.is_empty() {
        return Err("user 不能为空".to_string());
    }
    if let Some(ch) = user
        .chars()
        .find(|c| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')))
    {
        return Err(format!("user 包含非法字符: {ch:?}"));
    }
    Ok(())
}

pub fn validate_port(port: u16) -> Result<(), String> {
    if port == 0 {
        return Err("port 必须在 1–65535 之间".to_string());
    }
    Ok(())
}

pub fn validate_identity_file(path: &str) -> Result<(), String> {
    if path.is_empty() {
        return Err("identity_file 不能为空".to_string());
    }
    if path
        .chars()
        .any(|c| c.is_control() || c == '\n' || c == '\r' || c == '\0')
    {
        return Err("identity_file 不能包含控制字符或换行".to_string());
    }
    Ok(())
}

pub fn validate_proxy_jump(value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Err("proxy_jump 不能为空".to_string());
    }
    if value.len() > 512 {
        return Err("proxy_jump 过长".to_string());
    }
    for part in value.split(',') {
        if part.is_empty() {
            return Err("proxy_jump 格式无效".to_string());
        }
        if let Some(ch) = part.chars().find(|c| {
            !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '@' | ':' | '[' | ']'))
        }) {
            return Err(format!("proxy_jump 包含非法字符: {ch:?}"));
        }
        if part.starts_with('-') {
            return Err("proxy_jump 不能以 - 开头".to_string());
        }
        // At least one host character after optional user@
        let host_part = part.rsplit('@').next().unwrap_or(part);
        let host_only = host_part.split(':').next().unwrap_or("");
        if host_only.trim_matches(&['[', ']'][..]).is_empty() {
            return Err("proxy_jump 缺少主机名".to_string());
        }
    }
    Ok(())
}

fn forbidden_extra_keyword(kw: &str) -> bool {
    matches!(
        kw.to_ascii_lowercase().as_str(),
        "host"
            | "match"
            | "include"
            | "macro"
            | "hostname"
            | "user"
            | "port"
            | "identityfile"
            | "proxyjump"
            | "proxycommand"
            | "localcommand"
            | "permitlocalcommand"
            | "controlmaster"
            | "controlpath"
            | "controlpersist"
            | "globalknownhostsfile"
            | "userknownhostsfile"
            | "stricthostkeychecking"
            | "batchmode"
            | "knownhostscommand"
    )
}

pub fn validate_extra_option_line(line: &str) -> Result<(String, String), String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Err("extra_options 不能包含空行".to_string());
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || c == '\n' || c == '\r' || c == '\0')
    {
        return Err("extra_options 不能包含控制字符或换行".to_string());
    }
    if trimmed.starts_with('#') {
        return Err("extra_options 不支持注释行".to_string());
    }
    let keyword_end = trimmed
        .find(|c: char| c.is_whitespace() || c == '=')
        .unwrap_or(trimmed.len());
    let keyword = &trimmed[..keyword_end];
    if keyword.is_empty()
        || !keyword
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic())
        || !keyword
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Err(format!("extra_options 行格式无效: {trimmed:?}"));
    }
    if forbidden_extra_keyword(keyword) {
        return Err(format!("extra_options 不允许结构/覆盖指令: {keyword}"));
    }
    let rest = trimmed[keyword_end..].trim_start_matches(|c: char| c.is_whitespace() || c == '=');
    if rest.is_empty() {
        return Err(format!("extra_options 缺少值: {keyword}"));
    }
    Ok((keyword.to_string(), rest.trim().to_string()))
}

pub fn validate_extra_options(lines: &[String]) -> Result<(), String> {
    for line in lines {
        validate_extra_option_line(line)?;
    }
    Ok(())
}

pub fn validate_host(host: &HostRecord) -> Result<(), String> {
    validate_alias(&host.alias)?;
    validate_hostname(&host.hostname)?;
    if let Some(user) = host.user.as_deref().filter(|s| !s.is_empty()) {
        validate_user(user)?;
    }
    if let Some(port) = host.port {
        validate_port(port)?;
    }
    if let Some(identity) = host.identity_file.as_deref().filter(|s| !s.is_empty()) {
        validate_identity_file(identity)?;
    }
    if let Some(proxy) = host.proxy_jump.as_deref().filter(|s| !s.is_empty()) {
        validate_proxy_jump(proxy)?;
    }
    validate_extra_options(&host.extra_options)?;
    if host.notes.len() > 4096 {
        return Err("notes 过长".to_string());
    }
    if let Some(group) = host.group.as_deref() {
        if group.chars().any(|c| c.is_control()) || group.len() > 128 {
            return Err("分组名称无效".to_string());
        }
    }
    for tag in &host.tags {
        if tag.is_empty()
            || tag.len() > 64
            || tag.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(format!("标签无效: {tag:?}"));
        }
    }
    Ok(())
}

/// Quote a value for OpenSSH config syntax.
pub fn quote_ssh_value(value: &str) -> String {
    let safe = !value.is_empty()
        && value.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(
                    c,
                    '.' | '_' | '-' | '/' | '@' | ':' | '%' | '+' | ',' | '=' | '[' | ']'
                )
        });
    if safe {
        return value.to_string();
    }
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        if ch == '\\' || ch == '"' {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('"');
    out
}

pub fn normalize_identity_path(path: &str, home: &std::path::Path) -> String {
    let expanded = if let Some(rest) = path.strip_prefix("~/") {
        home.join(rest).to_string_lossy().into_owned()
    } else if path == "~" {
        home.to_string_lossy().into_owned()
    } else if std::path::Path::new(path).is_absolute() {
        path.to_string()
    } else {
        home.join(path).to_string_lossy().into_owned()
    };
    if let Ok(canon) = std::fs::canonicalize(&expanded) {
        canon.to_string_lossy().into_owned()
    } else {
        expanded
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alias_rules() {
        assert!(validate_alias("prod-api-01").is_ok());
        assert!(validate_alias("user@host").is_ok());
        assert!(validate_alias("-bad").is_err());
        assert!(validate_alias("bad host").is_err());
        assert!(validate_alias("bad*host").is_err());
        assert!(validate_alias(&"a".repeat(129)).is_err());
    }

    #[test]
    fn extra_option_rejects_injection() {
        assert!(validate_extra_option_line("ServerAliveInterval 30").is_ok());
        assert!(validate_extra_option_line("Host evil").is_err());
        assert!(validate_extra_option_line("Include /tmp/x").is_err());
        assert!(validate_extra_option_line("ProxyCommand ssh x").is_err());
        assert!(validate_extra_option_line("HostName evil").is_err());
        assert!(validate_extra_option_line("ForwardAgent yes\nHost evil").is_err());
        assert!(validate_extra_option_line("BadLine").is_err());
    }

    #[test]
    fn host_validation() {
        let mut h = HostRecord::new("prod", "10.0.0.1");
        h.user = Some("deploy".into());
        h.port = Some(22);
        assert!(validate_host(&h).is_ok());
        h.extra_options = vec!["LocalCommand id".into()];
        assert!(validate_host(&h).is_err());
    }

    #[test]
    fn quote_value() {
        assert_eq!(quote_ssh_value("10.0.0.1"), "10.0.0.1");
        assert_eq!(quote_ssh_value("a b"), "\"a b\"");
        assert_eq!(quote_ssh_value("a\"b"), "\"a\\\"b\"");
    }
}
