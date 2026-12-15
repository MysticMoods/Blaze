//! Minimal TOML reader/writer for `blaze.toml` and `registry/index.toml`.
//!
//! Keeps zero external crate dependencies while supporting `[section]`,
//! `[section.sub]` headers, string/list/inline-table values, and comments.

use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencySpec {
    pub source: String,
    pub version: Option<String>,
    pub path: Option<String>,
    pub entry: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlazeToml {
    pub name: String,
    pub version: String,
    pub entry: String,
    pub description: Option<String>,
    pub dependencies: BTreeMap<String, DependencySpec>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryEntry {
    pub name: String,
    pub version: String,
    pub description: String,
    pub source: String,
    pub entry: Option<String>,
    pub subdir: Option<String>,
}

fn strip_comment(line: &str) -> &str {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_double => escaped = true,
            '"' if !in_single => in_double = !in_double,
            '\'' if !in_double => in_single = !in_single,
            '#' if !in_double && !in_single => return &line[..idx],
            _ => {}
        }
    }
    line
}

fn split_key_value(line: &str) -> Option<(&str, &str)> {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_double => escaped = true,
            '"' if !in_single => in_double = !in_double,
            '\'' if !in_double => in_single = !in_single,
            '=' if !in_double && !in_single => {
                return Some((line[..idx].trim(), line[idx + 1..].trim()));
            }
            _ => {}
        }
    }
    None
}

fn split_top_level_commas(raw: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    let mut brace_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut start = 0usize;
    for (idx, ch) in raw.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_double => escaped = true,
            '"' if !in_single => in_double = !in_double,
            '\'' if !in_double => in_single = !in_single,
            '{' if !in_double && !in_single => brace_depth += 1,
            '}' if !in_double && !in_single => brace_depth = brace_depth.saturating_sub(1),
            '[' if !in_double && !in_single => bracket_depth += 1,
            ']' if !in_double && !in_single => bracket_depth = bracket_depth.saturating_sub(1),
            ',' if !in_double && !in_single && brace_depth == 0 && bracket_depth == 0 => {
                let part = raw[start..idx].trim();
                if !part.is_empty() {
                    out.push(part);
                }
                start = idx + 1;
            }
            _ => {}
        }
    }
    let tail = raw[start..].trim();
    if !tail.is_empty() {
        out.push(tail);
    }
    out
}

fn unquote(raw: &str) -> Result<String, String> {
    let s = raw.trim();
    if s.starts_with('"') && s.ends_with('"') && s.len() >= 2 {
        let inner = &s[1..s.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some('\\') => out.push('\\'),
                    Some('"') => out.push('"'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                }
            } else {
                out.push(ch);
            }
        }
        return Ok(out);
    }
    if s.starts_with('\'') && s.ends_with('\'') && s.len() >= 2 {
        return Ok(s[1..s.len() - 1].to_string());
    }
    Err(format!("expected quoted TOML string, got '{}'", s))
}

fn escape_toml_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn parse_inline_table(raw: &str) -> Result<BTreeMap<String, String>, String> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('{') || !trimmed.ends_with('}') {
        return Err(format!("expected inline table, got '{}'", trimmed));
    }
    let inner = &trimmed[1..trimmed.len() - 1];
    let mut map = BTreeMap::new();
    for item in split_top_level_commas(inner) {
        let (k, v) = split_key_value(item)
            .ok_or_else(|| format!("invalid key=value in inline table: '{}'", item))?;
        let key = if k.starts_with('"') || k.starts_with('\'') {
            unquote(k)?
        } else {
            k.to_string()
        };
        map.insert(key, unquote(v)?);
    }
    Ok(map)
}

/// Parse a `blaze.toml` manifest string.
pub fn parse_blaze_toml(src: &str) -> Result<BlazeToml, String> {
    let mut manifest = BlazeToml {
        name: "blaze-app".to_string(),
        version: "0.1.0".to_string(),
        entry: "src/main.bl".to_string(),
        description: None,
        dependencies: BTreeMap::new(),
    };
    let mut section = String::new();

    for (line_no, raw_line) in src.lines().enumerate() {
        let line = strip_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_string();
            continue;
        }
        let (key_raw, val_raw) = split_key_value(line)
            .ok_or_else(|| format!("blaze.toml line {}: expected `key = value`", line_no + 1))?;
        let key = if key_raw.starts_with('"') || key_raw.starts_with('\'') {
            unquote(key_raw)?
        } else {
            key_raw.to_string()
        };

        if section.is_empty() || section == "package" {
            let val = unquote(val_raw)?;
            match key.as_str() {
                "name" => manifest.name = val,
                "version" => manifest.version = val,
                "entry" | "main" => manifest.entry = val,
                "description" => manifest.description = Some(val),
                _ => {}
            }
        } else if section == "dependencies" {
            if val_raw.trim().starts_with('{') {
                let tbl = parse_inline_table(val_raw)?;
                let source = tbl
                    .get("source")
                    .cloned()
                    .or_else(|| tbl.get("git").cloned())
                    .or_else(|| tbl.get("path").cloned())
                    .unwrap_or_else(|| key.clone());
                manifest.dependencies.insert(
                    key,
                    DependencySpec {
                        source,
                        version: tbl.get("version").cloned(),
                        path: tbl.get("path").cloned(),
                        entry: tbl.get("entry").cloned(),
                    },
                );
            } else {
                let spec = unquote(val_raw)?;
                manifest.dependencies.insert(
                    key,
                    DependencySpec {
                        source: spec,
                        version: None,
                        path: None,
                        entry: None,
                    },
                );
            }
        } else if let Some(dep_name) = section.strip_prefix("dependencies.") {
            let dep_name = dep_name.trim().trim_matches('"').trim_matches('\'');
            let dep = manifest
                .dependencies
                .entry(dep_name.to_string())
                .or_insert_with(|| DependencySpec {
                    source: dep_name.to_string(),
                    version: None,
                    path: None,
                    entry: None,
                });
            let val = unquote(val_raw)?;
            match key.as_str() {
                "source" => dep.source = val,
                "version" => dep.version = Some(val),
                "path" => dep.path = Some(val),
                "entry" => dep.entry = Some(val),
                _ => {}
            }
        }
    }

    if manifest.name.trim().is_empty() {
        return Err("blaze.toml [package].name cannot be empty".to_string());
    }
    Ok(manifest)
}

/// Render a [`BlazeToml`] deterministically as clean TOML text.
pub fn format_blaze_toml(m: &BlazeToml) -> String {
    let mut out = String::new();
    out.push_str("[package]\n");
    out.push_str(&format!("name = {}\n", escape_toml_str(&m.name)));
    out.push_str(&format!("version = {}\n", escape_toml_str(&m.version)));
    out.push_str(&format!("entry = {}\n", escape_toml_str(&m.entry)));
    if let Some(desc) = &m.description {
        out.push_str(&format!("description = {}\n", escape_toml_str(desc)));
    }
    out.push_str("\n[dependencies]\n");
    for (name, dep) in &m.dependencies {
        let mut fields = vec![format!("source = {}", escape_toml_str(&dep.source))];
        if let Some(ver) = &dep.version {
            fields.push(format!("version = {}", escape_toml_str(ver)));
        }
        if let Some(path) = &dep.path {
            fields.push(format!("path = {}", escape_toml_str(path)));
        }
        if let Some(entry) = &dep.entry {
            fields.push(format!("entry = {}", escape_toml_str(entry)));
        }
        out.push_str(&format!("{} = {{ {} }}\n", name, fields.join(", ")));
    }
    out
}

/// Parse `registry/index.toml` mapping `[packages.<name>]` entries.
pub fn parse_registry_index(src: &str) -> Result<BTreeMap<String, RegistryEntry>, String> {
    let mut entries: BTreeMap<String, RegistryEntry> = BTreeMap::new();
    let mut current: Option<String> = None;

    for (line_no, raw_line) in src.lines().enumerate() {
        let line = strip_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let hdr = line[1..line.len() - 1].trim();
            if let Some(pkg) = hdr.strip_prefix("packages.") {
                let pkg_name = pkg.trim().trim_matches('"').trim_matches('\'').to_string();
                entries.entry(pkg_name.clone()).or_insert_with(|| RegistryEntry {
                    name: pkg_name.clone(),
                    version: "0.1.0".to_string(),
                    description: String::new(),
                    source: String::new(),
                    entry: None,
                    subdir: None,
                });
                current = Some(pkg_name);
            } else {
                current = None;
            }
            continue;
        }
        let Some(pkg_name) = &current else {
            continue;
        };
        let (key_raw, val_raw) = split_key_value(line)
            .ok_or_else(|| format!("registry index line {}: expected `key = value`", line_no + 1))?;
        let key = key_raw.trim();
        let val = unquote(val_raw)?;
        if let Some(rec) = entries.get_mut(pkg_name) {
            match key {
                "version" => rec.version = val,
                "description" => rec.description = val,
                "source" => rec.source = val,
                "entry" => rec.entry = Some(val),
                "subdir" => rec.subdir = Some(val),
                _ => {}
            }
        }
    }

    Ok(entries)
}
