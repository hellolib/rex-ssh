use crate::paths::Paths;
use crate::platform::current;
use rust_i18n::t;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExternalHost {
    pub alias: String,
    pub hostname: String,
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub identity_file: Option<String>,
    #[serde(default)]
    pub proxy_jump: Option<String>,
    #[serde(default)]
    pub source_file: String,
}

impl ExternalHost {
    pub fn display_target(&self) -> String {
        let user = self.user.as_deref().filter(|s| !s.is_empty());
        let port = self.port.filter(|p| *p != 22);
        let host = self.hostname_or_alias();
        match (user, port) {
            (Some(u), Some(p)) => format!("{}@{}:{}", u, host, p),
            (Some(u), None) => format!("{}@{}", u, host),
            (None, Some(p)) => format!("{}:{}", host, p),
            (None, None) => host.to_string(),
        }
    }

    pub fn hostname_or_alias(&self) -> &str {
        if self.hostname.is_empty() {
            &self.alias
        } else {
            &self.hostname
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ExternalHosts {
    pub hosts: BTreeMap<String, ExternalHost>,
    pub warnings: Vec<String>,
}

fn expand_home(raw: &str, home: &Path) -> PathBuf {
    if raw == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        return home.join(rest);
    }
    if let Some(rest) = raw.strip_prefix("~\\") {
        return home.join(rest);
    }
    PathBuf::from(raw)
}

fn tokenize(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_quote: Option<char> = None;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if let Some(q) = in_quote {
            if ch == q {
                in_quote = None;
            } else if ch == '\\' && q == '"' {
                if let Some(next) = chars.next() {
                    cur.push(next);
                }
            } else {
                cur.push(ch);
            }
            continue;
        }
        match ch {
            '#' => break,
            '"' | '\'' => in_quote = Some(ch),
            '\\' => {
                if let Some(next) = chars.next() {
                    cur.push(next);
                }
            }
            c if c.is_whitespace() => {
                if !cur.is_empty() {
                    tokens.push(std::mem::take(&mut cur));
                }
            }
            '=' if cur.ends_with(|c: char| c.is_ascii_alphabetic()) && tokens.is_empty() => {
                // KEY=VALUE form: keep key and start value
                tokens.push(std::mem::take(&mut cur));
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut mark) = (None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn expand_include_patterns(raw: &str, home: &Path, base_dir: &Path) -> Vec<PathBuf> {
    let expanded = expand_home(raw, home);
    let path = if expanded.is_absolute() {
        expanded
    } else {
        // OpenSSH resolves relative Include paths against ~/.ssh for user configs;
        // fall back to the including file's directory for nested files.
        let home_ssh = home.join(".ssh").join(&expanded);
        if base_dir.join(&expanded).exists() {
            base_dir.join(&expanded)
        } else {
            home_ssh
        }
    };
    let text = path.to_string_lossy();
    if text.contains('*') || text.contains('?') || text.contains('[') {
        let parent = path.parent().unwrap_or_else(|| Path::new("/"));
        let pattern = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let mut out = Vec::new();
        if let Ok(paths) = current().fs().read_dir_paths(parent) {
            let mut names: Vec<String> = paths
                .iter()
                .filter_map(|e| e.file_name().and_then(|n| n.to_str()))
                .filter(|n| glob_match(pattern, n))
                .map(|n| n.to_string())
                .collect();
            names.sort();
            for name in names {
                out.push(parent.join(name));
            }
        }
        out
    } else {
        vec![path]
    }
}

fn canonical_id(path: &Path) -> PathBuf {
    current()
        .fs()
        .canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
}

struct ParserCtx<'a> {
    home: &'a Path,
    excluded: HashSet<PathBuf>,
    visited: HashSet<PathBuf>,
    result: ExternalHosts,
    depth_limit: usize,
}

impl<'a> ParserCtx<'a> {
    fn parse_file(&mut self, path: &Path) {
        if self.visited.len() > 64 {
            return;
        }
        let canon = canonical_id(path);
        if self.excluded.contains(&canon) {
            return;
        }
        if !self.visited.insert(canon.clone()) {
            return;
        }
        let content = match current().fs().read_to_string(&canon) {
            Ok(c) => c,
            Err(_) => return,
        };
        self.parse_content(&content, &canon, 0);
    }

    fn parse_content(&mut self, content: &str, source: &Path, depth: usize) {
        if depth > self.depth_limit {
            self.result.warnings.push(
                t!(
                    "external.include_depth_exceeded",
                    limit = self.depth_limit,
                    source = source.display().to_string()
                )
                .to_string(),
            );
            return;
        }
        let mut current: Option<ExternalHost> = None;
        let mut current_is_candidate = false;
        let mut in_match = false;
        let mut pending_duplicate: HashSet<String> = HashSet::new();
        let flush = |ctx: &mut Self, current: &mut Option<ExternalHost>, candidate: &mut bool| {
            if let Some(h) = current.take() {
                if *candidate && !h.alias.is_empty() && !h.hostname.is_empty() {
                    if !ctx.result.hosts.contains_key(&h.alias) {
                        ctx.result.hosts.insert(h.alias.clone(), h);
                    } else {
                        // OpenSSH first-value-wins: earlier Host definition wins.
                    }
                }
            }
            *candidate = false;
        };

        // Include directives on a single line can be global; parse lines sequentially.
        let mut include_after: Vec<(String, usize)> = Vec::new();
        for raw_line in content.lines() {
            let trimmed = raw_line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            // OpenSSH keyword can be separated by whitespace or '='.
            let (keyword, rest) = split_keyword(trimmed);
            let kw_lower = keyword.to_ascii_lowercase();
            if kw_lower == "include" {
                let tokens = tokenize(rest);
                for tok in tokens {
                    include_after.push((tok, depth + 1));
                }
                continue;
            }
            if kw_lower == "match" {
                flush(self, &mut current, &mut current_is_candidate);
                in_match = true;
                continue;
            }
            if kw_lower == "host" {
                if in_match {
                    // Host lines after Match remain conditional; skip for safety.
                    flush(self, &mut current, &mut current_is_candidate);
                    continue;
                }
                flush(self, &mut current, &mut current_is_candidate);
                let patterns = tokenize(rest);
                if patterns.len() == 1 {
                    let alias = patterns[0].clone();
                    let has_wildcard = alias.contains('*')
                        || alias.contains('?')
                        || alias.contains('!')
                        || alias.contains('[');
                    if !has_wildcard && !alias.starts_with('-') {
                        let mut h = ExternalHost {
                            alias: alias.clone(),
                            hostname: String::new(),
                            user: None,
                            port: None,
                            identity_file: None,
                            proxy_jump: None,
                            source_file: source.to_string_lossy().into_owned(),
                        };
                        // Default HostName is the alias itself (OpenSSH semantics).
                        h.hostname = alias;
                        current = Some(h);
                        current_is_candidate = true;
                    } else {
                        current = None;
                        current_is_candidate = false;
                    }
                } else {
                    current = None;
                    current_is_candidate = false;
                }
                continue;
            }
            if kw_lower == "match" {
                flush(self, &mut current, &mut current_is_candidate);
                current = None;
                current_is_candidate = false;
                continue;
            }
            if !current_is_candidate {
                continue;
            }
            let Some(h) = current.as_mut() else { continue };
            match kw_lower.as_str() {
                "hostname" => {
                    let toks = tokenize(rest);
                    if let Some(v) = toks.first() {
                        h.hostname = v.clone();
                    }
                }
                "user" => {
                    let toks = tokenize(rest);
                    if let Some(v) = toks.first() {
                        h.user = Some(v.clone());
                    }
                }
                "port" => {
                    let toks = tokenize(rest);
                    if let Some(v) = toks.first().and_then(|s| s.parse::<u16>().ok()) {
                        h.port = Some(v);
                    }
                }
                "identityfile" => {
                    let toks = tokenize(rest);
                    if let Some(v) = toks.first() {
                        h.identity_file = Some(expand_identity(v, self.home));
                    }
                }
                "proxyjump" => {
                    let toks = tokenize(rest);
                    if let Some(v) = toks.first() {
                        h.proxy_jump = Some(v.clone());
                    }
                }
                _ => {}
            }
        }
        flush(self, &mut current, &mut current_is_candidate);
        let _ = &mut pending_duplicate;
        for (pattern, d) in include_after {
            for target in expand_include_patterns(
                &pattern,
                self.home,
                source.parent().unwrap_or_else(|| Path::new("/")),
            ) {
                let canon = canonical_id(&target);
                if self.excluded.contains(&canon) || self.visited.contains(&canon) {
                    continue;
                }
                let platform = crate::platform::current();
                let fs = platform.fs();
                if !fs.exists(&canon) {
                    continue;
                }
                // Parse included content with explicit depth limit
                if let Ok(text) = fs.read_to_string(&canon) {
                    self.visited.insert(canon.clone());
                    self.parse_content(&text, &canon, d);
                }
            }
        }
    }
}

fn expand_identity(raw: &str, home: &Path) -> String {
    if let Some(rest) = raw.strip_prefix("~/") {
        home.join(rest).to_string_lossy().into_owned()
    } else {
        raw.to_string()
    }
}

fn split_keyword(line: &str) -> (&str, &str) {
    let idx = line
        .find(|c: char| c.is_whitespace() || c == '=')
        .unwrap_or(line.len());
    let keyword = &line[..idx];
    let rest = line[idx..]
        .trim_start_matches(|c: char| c.is_whitespace() || c == '=')
        .trim();
    (keyword, rest)
}

pub fn scan_external_hosts(paths: &Paths) -> ExternalHosts {
    let mut ctx = ParserCtx {
        home: &paths.home,
        excluded: HashSet::from([canonical_id(&paths.managed_ssh_config)]),
        visited: HashSet::new(),
        result: ExternalHosts::default(),
        depth_limit: 8,
    };
    if paths.ssh_config.exists() || paths.ssh_config.symlink_metadata().is_ok() {
        ctx.parse_file(&paths.ssh_config);
    }
    ctx.result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_merges_hosts_and_include() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let ssh = root.join(".ssh");
        std::fs::create_dir_all(ssh.join("conf.d")).unwrap();
        let managed = root.join("data/ssh_config");
        std::fs::create_dir_all(managed.parent().unwrap()).unwrap();
        std::fs::write(&managed, "Host managed\n  HostName 10.0.0.9\n").unwrap();
        std::fs::write(
            ssh.join("conf.d/extra.conf"),
            "Host ext2\n  HostName ext2.example.com\n  User bob\n",
        )
        .unwrap();
        std::fs::write(
            ssh.join("config"),
            format!(
                "Include {managed}\nInclude conf.d/*.conf\nHost personal\n  HostName personal.example.com\n  Port 2222\nHost wild-*\n  HostName 1.2.3.4\nHost personal\n  HostName ignored.example.com\nMatch user root\n  HostName nope\nHost after-match\n  HostName after.example.com\n"
            , managed = managed.display()),
        )
        .unwrap();
        let vars = vec![
            ("HOME".into(), root.to_string_lossy().into_owned()),
            (
                "REX_SSH_DATA_DIR".into(),
                root.join("data").to_string_lossy().into_owned(),
            ),
        ];
        let paths = Paths::resolve(&vars);
        let ext = scan_external_hosts(&paths);
        assert!(!ext.hosts.contains_key("managed"));
        assert!(!ext.hosts.contains_key("wild-*"));
        assert!(!ext.hosts.contains_key("after-match"));
        let personal = ext.hosts.get("personal").unwrap();
        assert_eq!(personal.hostname, "personal.example.com");
        assert_eq!(personal.port, Some(2222));
        let ext2 = ext.hosts.get("ext2").unwrap();
        assert_eq!(ext2.user.as_deref(), Some("bob"));
    }
}
