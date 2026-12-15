use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::sandbox::Capability;



/// Fetching a package needs an HTTP client, so this is only available when the
/// `http` feature is enabled.
#[cfg(not(feature = "http"))]
pub fn install_package(_package_name: &str) -> Result<(), String> {
    Err("this build was compiled without the 'http' feature, so `blaze install` is unavailable".to_string())
}

#[cfg(feature = "http")]
pub fn install_package(package_name: &str) -> Result<(), String> {
    let url = if package_name.starts_with("http://") || package_name.starts_with("https://") {
        package_name.to_string()
    } else {
        let parts: Vec<&str> = package_name.split('/').collect();
        if parts.len() < 2 {
            return Err("Invalid package format. Use 'username/repo' or a direct HTTP URL.".to_string());
        }
        let user = parts[0];
        let repo = parts[1];
        let file = if parts.len() > 2 { parts[2] } else { "init.bl" };
        format!("https://raw.githubusercontent.com/{}/{}/main/{}", user, repo, file)
    };

    println!("Downloading package from {} ...", url);
    
    let agent = ureq::Agent::new_with_defaults();
    let response = agent.get(&url)
        .call()
        .map_err(|e| format!("Failed to fetch package: {}", e))?;
        
    let body = response.into_body().read_to_string()
        .map_err(|e| format!("Failed to read response body: {}", e))?;

    fs::create_dir_all("blaze_packages").map_err(|e| e.to_string())?;

    let filename = url.split('/').next_back().unwrap_or("package.bl");
    let mut file_path = PathBuf::from("blaze_packages");
    
    let (save_name, pkg_key) = if !package_name.starts_with("http") {
        let parts: Vec<&str> = package_name.split('/').collect();
        (format!("{}.bl", parts[1]), parts[1].to_string())
    } else {
        (
            filename.to_string(),
            filename.trim_end_matches(".bl").to_string(),
        )
    };

    file_path.push(&save_name);
    fs::write(&file_path, body.as_bytes()).map_err(|e| e.to_string())?;
    let entry = record_lock_entry(
        Path::new("blaze.lock"),
        &pkg_key,
        package_name,
        &file_path,
        body.as_bytes(),
    )?;

    println!(
        "Successfully installed package to {} (sha256: {})",
        file_path.to_string_lossy(),
        entry.sha256
    );
    Ok(())
}

/// Package manifest (`blaze.json` / `package.json`) describing a Blaze package
/// and the sandbox capabilities it requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageManifest {
    pub name: String,
    pub version: String,
    pub capabilities: Vec<String>,
}

/// Parse a JSON package manifest string into a `PackageManifest`.
pub fn parse_manifest(json: &str) -> Result<PackageManifest, String> {
    let val: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("invalid manifest JSON: {e}"))?;
    let obj = val
        .as_object()
        .ok_or_else(|| "manifest root must be a JSON object".to_string())?;

    let name = obj
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "manifest missing non-empty string field 'name'".to_string())?
        .to_string();

    let version = obj
        .get("version")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "manifest missing non-empty string field 'version'".to_string())?
        .to_string();

    let capabilities = match obj.get("capabilities") {
        None => Vec::new(),
        Some(v) => {
            let arr = v
                .as_array()
                .ok_or_else(|| "manifest field 'capabilities' must be an array of strings".to_string())?;
            let mut caps = Vec::with_capacity(arr.len());
            for item in arr {
                let s = item
                    .as_str()
                    .ok_or_else(|| "manifest 'capabilities' entries must be strings".to_string())?;
                caps.push(s.to_string());
            }
            caps
        }
    };

    Ok(PackageManifest {
        name,
        version,
        capabilities,
    })
}

fn map_capability(name: &str) -> Option<crate::sandbox::Capability> {
    use crate::sandbox::Capability;
    match name {
        "files" => Some(Capability::Files),
        "network" => Some(Capability::Network),
        "processes" => Some(Capability::Processes),
        "ffi" => Some(Capability::Ffi),
        "threads" => Some(Capability::Threads),
        "gui" => Some(Capability::Gui),
        "environment" => Some(Capability::Environment),
        "stdin" => Some(Capability::Stdin),
        _ => None,
    }
}

/// Validate that every capability requested by `manifest` is known and present
/// in `granted`. Returns all unknown or ungranted capability errors.
pub fn validate_capabilities(
    manifest: &PackageManifest,
    granted: &[crate::sandbox::Capability],
) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    for cap_name in &manifest.capabilities {
        match map_capability(cap_name) {
            None => errors.push(format!("unknown capability '{cap_name}'")),
            Some(cap) => {
                if !granted.contains(&cap) {
                    errors.push(format!(
                        "capability '{cap_name}' required by '{}' is not granted",
                        manifest.name
                    ));
                }
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// Resolve every declared capability name in `manifest` to a [`Capability`],
/// failing on the first unknown capability.
pub fn resolve_capabilities(manifest: &PackageManifest) -> Result<Vec<Capability>, String> {
    let mut caps = Vec::with_capacity(manifest.capabilities.len());
    for cap_name in &manifest.capabilities {
        let cap = map_capability(cap_name).ok_or_else(|| {
            format!(
                "manifest '{}' declares unknown capability '{}'",
                manifest.name, cap_name
            )
        })?;
        if !caps.contains(&cap) {
            caps.push(cap);
        }
    }
    Ok(caps)
}

/// One locked package entry in `blaze.lock`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockEntry {
    pub source: String,
    pub path: String,
    pub sha256: String,
}

/// Parsed `blaze.lock` file mapping package names to verified hashes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lockfile {
    pub version: u64,
    pub packages: BTreeMap<String, LockEntry>,
}

/// Lowercase hexadecimal SHA-256 digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn validate_relative_package_path(raw: &str) -> Result<&Path, String> {
    let path = Path::new(raw);
    if path.as_os_str().is_empty() || path.is_absolute() {
        return Err(format!("lockfile path must be relative: '{}'", raw));
    }
    for comp in path.components() {
        if matches!(comp, Component::ParentDir | Component::Prefix(_) | Component::RootDir) {
            return Err(format!("lockfile path escapes project root: '{}'", raw));
        }
    }
    Ok(path)
}

/// Parse `blaze.lock` JSON text.
pub fn parse_lockfile(json: &str) -> Result<Lockfile, String> {
    let val: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("invalid lockfile JSON: {e}"))?;
    let obj = val
        .as_object()
        .ok_or_else(|| "lockfile root must be a JSON object".to_string())?;

    let version = obj
        .get("version")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| "lockfile missing integer field 'version'".to_string())?;
    if version != 1 {
        return Err(format!("unsupported lockfile version {}", version));
    }

    let pkgs_obj = obj
        .get("packages")
        .and_then(|v| v.as_object())
        .ok_or_else(|| "lockfile missing object field 'packages'".to_string())?;

    let mut packages = BTreeMap::new();
    for (name, entry_val) in pkgs_obj {
        let entry = entry_val
            .as_object()
            .ok_or_else(|| format!("lockfile entry '{}' must be a JSON object", name))?;
        let source = entry
            .get("source")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("lockfile entry '{}' missing 'source'", name))?
            .to_string();
        let path = entry
            .get("path")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("lockfile entry '{}' missing 'path'", name))?
            .to_string();
        let sha256 = entry
            .get("sha256")
            .and_then(|v| v.as_str())
            .ok_or_else(|| format!("lockfile entry '{}' missing 'sha256'", name))?;
        if !is_valid_sha256_hex(sha256) {
            return Err(format!("lockfile entry '{}' has invalid sha256 '{}'", name, sha256));
        }
        packages.insert(
            name.clone(),
            LockEntry {
                source,
                path,
                sha256: sha256.to_ascii_lowercase(),
            },
        );
    }

    Ok(Lockfile { version, packages })
}

/// Serialize a [`Lockfile`] deterministically as pretty JSON.
pub fn format_lockfile(lock: &Lockfile) -> String {
    let mut pkgs = serde_json::Map::new();
    for (name, entry) in &lock.packages {
        pkgs.insert(
            name.clone(),
            serde_json::json!({
                "source": entry.source,
                "path": entry.path,
                "sha256": entry.sha256,
            }),
        );
    }
    let root = serde_json::json!({
        "version": lock.version,
        "packages": pkgs,
    });
    serde_json::to_string_pretty(&root).unwrap_or_else(|_| "{}".to_string()) + "\n"
}

/// Record or update a package's SHA-256 entry in `lock_path`.
pub fn record_lock_entry(
    lock_path: &Path,
    name: &str,
    source: &str,
    pkg_path: &Path,
    content: &[u8],
) -> Result<LockEntry, String> {
    let mut lock = if lock_path.exists() {
        let raw = fs::read_to_string(lock_path)
            .map_err(|e| format!("failed to read {}: {}", lock_path.display(), e))?;
        parse_lockfile(&raw)?
    } else {
        Lockfile {
            version: 1,
            packages: BTreeMap::new(),
        }
    };

    let rel_path = pkg_path.to_string_lossy().replace('\\', "/");
    validate_relative_package_path(&rel_path)?;
    let entry = LockEntry {
        source: source.to_string(),
        path: rel_path,
        sha256: sha256_hex(content),
    };
    lock.packages.insert(name.to_string(), entry.clone());
    let serialized = format_lockfile(&lock);
    fs::write(lock_path, serialized)
        .map_err(|e| format!("failed to write {}: {}", lock_path.display(), e))?;
    Ok(entry)
}

/// Remove a package entry from `lock_path` if present.
pub fn remove_lock_entry(lock_path: &Path, name: &str) -> Result<bool, String> {
    if !lock_path.exists() {
        return Ok(false);
    }
    let raw = fs::read_to_string(lock_path)
        .map_err(|e| format!("failed to read {}: {}", lock_path.display(), e))?;
    let mut lock = parse_lockfile(&raw)?;
    let existed = lock.packages.remove(name).is_some();
    if existed {
        let serialized = format_lockfile(&lock);
        fs::write(lock_path, serialized)
            .map_err(|e| format!("failed to write {}: {}", lock_path.display(), e))?;
    }
    Ok(existed)
}

/// Verify every entry in `project_dir/blaze.lock` against the bytes on disk.
/// Returns `Ok(0)` when no `blaze.lock` exists.
pub fn verify_lockfile(project_dir: &Path) -> Result<usize, String> {
    let lock_path = project_dir.join("blaze.lock");
    if !lock_path.exists() {
        return Ok(0);
    }
    let raw = fs::read_to_string(&lock_path)
        .map_err(|e| format!("failed to read {}: {}", lock_path.display(), e))?;
    let lock = parse_lockfile(&raw)?;

    for (name, entry) in &lock.packages {
        let rel = validate_relative_package_path(&entry.path)?;
        let full = project_dir.join(rel);
        let bytes = fs::read(&full).map_err(|e| {
            format!(
                "lockfile verification failed for '{}' ({}): {}",
                name,
                full.display(),
                e
            )
        })?;
        let actual = sha256_hex(&bytes);
        if actual != entry.sha256 {
            return Err(format!(
                "lockfile SHA-256 mismatch for '{}' ({}): expected {}, got {}",
                name, entry.path, entry.sha256, actual
            ));
        }
    }

    Ok(lock.packages.len())
}

/// Find the nearest ancestor directory of `script_path` containing `blaze.json`, `blaze.toml`, or `blaze.lock`.
pub fn find_project_root(script_path: &Path) -> Option<PathBuf> {
    let s = script_path.to_string_lossy();
    if s.is_empty() || s.starts_with('<') {
        return None;
    }
    let abs = if script_path.is_absolute() {
        script_path.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(script_path)
    };
    let start = if abs.is_dir() {
        abs.as_path()
    } else {
        abs.parent()?
    };
    for dir in start.ancestors() {
        if dir.join("blaze.json").is_file()
            || dir.join("blaze.toml").is_file()
            || dir.join("blaze.lock").is_file()
        {
            return Some(dir.to_path_buf());
        }
    }
    None
}

/// Load enforced capabilities from `blaze.json` (if present) and verify `blaze.lock`
/// (if present) for a script being executed.
pub fn load_project_capabilities(script_path: &Path) -> Result<Option<Vec<Capability>>, String> {
    let Some(root) = find_project_root(script_path) else {
        return Ok(None);
    };
    verify_lockfile(&root)?;

    let manifest_path = root.join("blaze.json");
    if !manifest_path.is_file() {
        return Ok(None);
    }
    let json = fs::read_to_string(&manifest_path)
        .map_err(|e| format!("failed to read {}: {}", manifest_path.display(), e))?;
    let manifest = parse_manifest(&json)?;
    resolve_capabilities(&manifest).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sandbox::Capability;

    #[test]
    fn parses_valid_manifest_with_and_without_capabilities() {
        let json = r#"{
            "name": "http_client",
            "version": "1.0.0",
            "capabilities": ["network", "files"]
        }"#;
        let m = parse_manifest(json).expect("valid manifest should parse");
        assert_eq!(m.name, "http_client");
        assert_eq!(m.version, "1.0.0");
        assert_eq!(m.capabilities, vec!["network", "files"]);

        let minimal = r#"{"name": "pure_math", "version": "0.1.0"}"#;
        let m2 = parse_manifest(minimal).expect("minimal manifest should parse");
        assert!(m2.capabilities.is_empty());

        assert!(parse_manifest(r#"{"version": "1.0.0"}"#).is_err());
        assert!(parse_manifest(r#"{"name": "x", "version": "1.0.0", "capabilities": [123]}"#).is_err());
    }

    #[test]
    fn rejects_unknown_capabilities() {
        let m = parse_manifest(
            r#"{"name": "sketchy", "version": "0.1.0", "capabilities": ["telepathy"]}"#,
        )
        .unwrap();
        let err = validate_capabilities(&m, &[Capability::Files, Capability::Network]).unwrap_err();
        assert_eq!(err.len(), 1);
        assert!(err[0].contains("unknown capability 'telepathy'"));
    }

    #[test]
    fn validates_granted_vs_denied_capabilities() {
        let m = parse_manifest(
            r#"{
                "name": "sys_tool",
                "version": "2.0.0",
                "capabilities": ["files", "network", "processes", "ffi", "threads", "gui", "environment", "stdin"]
            }"#,
        )
        .unwrap();

        let all = [
            Capability::Files,
            Capability::Network,
            Capability::Processes,
            Capability::Ffi,
            Capability::Threads,
            Capability::Gui,
            Capability::Environment,
            Capability::Stdin,
        ];
        assert!(validate_capabilities(&m, &all).is_ok());

        let partial = [Capability::Files, Capability::Network];
        let errs = validate_capabilities(&m, &partial).unwrap_err();
        assert_eq!(errs.len(), 6);
        assert!(errs.iter().any(|e| e.contains("processes")));
        assert!(errs.iter().any(|e| e.contains("ffi")));
    }

    #[test]
    fn lockfile_records_and_verifies_sha256_and_detects_tampering() {
        let dir = std::env::temp_dir().join(format!(
            "blaze_bpm_lock_{}_{}",
            std::process::id(),
            "tamper"
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("blaze_packages")).unwrap();

        let pkg_rel = Path::new("blaze_packages/util.bl");
        let pkg_bytes = b"def add(a, b) { return a + b }\n";
        fs::write(dir.join(pkg_rel), pkg_bytes).unwrap();

        let lock_path = dir.join("blaze.lock");
        let entry = record_lock_entry(&lock_path, "util", "alice/util", pkg_rel, pkg_bytes)
            .expect("record lock entry");
        assert_eq!(entry.sha256, sha256_hex(pkg_bytes));
        assert_eq!(verify_lockfile(&dir).unwrap(), 1);

        // Tamper with the installed package bytes.
        fs::write(dir.join(pkg_rel), b"def add(a, b) { return a - b }\n").unwrap();
        let err = verify_lockfile(&dir).unwrap_err();
        assert!(err.contains("SHA-256 mismatch"), "unexpected error: {err}");

        // Restore valid bytes, verify passes, then delete file -> missing error.
        fs::write(dir.join(pkg_rel), pkg_bytes).unwrap();
        assert_eq!(verify_lockfile(&dir).unwrap(), 1);
        fs::remove_file(dir.join(pkg_rel)).unwrap();
        let err = verify_lockfile(&dir).unwrap_err();
        assert!(err.contains("verification failed"), "unexpected error: {err}");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lockfile_rejects_parent_traversal_and_loads_manifest_caps() {
        let dir = std::env::temp_dir().join(format!(
            "blaze_bpm_proj_{}_{}",
            std::process::id(),
            "caps"
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).unwrap();

        fs::write(
            dir.join("blaze.json"),
            r#"{"name": "demo", "version": "0.1.0", "capabilities": ["network", "files"]}"#,
        )
        .unwrap();
        let script = dir.join("src/main.bl");
        fs::write(&script, "print(1)\n").unwrap();

        let caps = load_project_capabilities(&script)
            .expect("manifest should load")
            .expect("blaze.json should be discovered in ancestor");
        assert_eq!(caps, vec![Capability::Network, Capability::Files]);

        // Traversal in blaze.lock is rejected.
        fs::write(
            dir.join("blaze.lock"),
            r#"{"version":1,"packages":{"evil":{"source":"x/y","path":"../escape.bl","sha256":"0000000000000000000000000000000000000000000000000000000000000000"}}}"#,
        )
        .unwrap();
        let err = load_project_capabilities(&script).unwrap_err();
        assert!(err.contains("escapes project root"), "unexpected: {err}");

        let _ = fs::remove_dir_all(&dir);
    }
}
