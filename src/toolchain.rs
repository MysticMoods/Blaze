//! User toolchain installation (`~/.blaze/`), `manifest.json`, and `blaze upgrade`.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::bpm::sha256_hex;

pub const DEFAULT_RELEASE_API: &str =
    "https://api.github.com/repos/MysticMoods/Blaze/releases/latest";
pub const DEFAULT_RELEASE_DOWNLOAD: &str =
    "https://github.com/MysticMoods/Blaze/releases/download";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalPackageRecord {
    pub version: String,
    pub source: String,
    pub path: String,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalManifest {
    pub version: String,
    pub installed_at: String,
    pub source: String,
    pub components: Vec<String>,
    pub packages: BTreeMap<String, GlobalPackageRecord>,
}

impl Default for GlobalManifest {
    fn default() -> Self {
        Self {
            version: crate::VERSION.to_string(),
            installed_at: unix_timestamp_string(),
            source: "local".to_string(),
            components: vec!["core".to_string()],
            packages: BTreeMap::new(),
        }
    }
}

/// Return the user's `~/.blaze` (`%USERPROFILE%\.blaze` on Windows) directory.
pub fn blaze_home_dir() -> Result<PathBuf, String> {
    #[cfg(windows)]
    let home = env::var_os("USERPROFILE").or_else(|| env::var_os("HOME"));
    #[cfg(not(windows))]
    let home = env::var_os("HOME").or_else(|| env::var_os("USERPROFILE"));

    home.map(|h| PathBuf::from(h).join(".blaze"))
        .ok_or_else(|| "could not determine home directory (HOME / USERPROFILE not set)".to_string())
}

pub fn manifest_path() -> Result<PathBuf, String> {
    Ok(blaze_home_dir()?.join("manifest.json"))
}

pub fn host_target_triple() -> &'static str {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        "x86_64-unknown-linux-gnu"
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        "aarch64-unknown-linux-gnu"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "x86_64-apple-darwin"
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "aarch64-apple-darwin"
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        "x86_64-pc-windows-msvc"
    }
    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    {
        "aarch64-pc-windows-msvc"
    }
    #[cfg(not(any(
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "aarch64"),
    )))]
    {
        "unknown"
    }
}

pub fn unix_timestamp_string() -> String {
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => format!("unix:{}", d.as_secs()),
        Err(_) => "unix:0".to_string(),
    }
}

/// Read `~/.blaze/manifest.json` if present, or return defaults.
pub fn load_global_manifest() -> Result<GlobalManifest, String> {
    let path = manifest_path()?;
    if !path.is_file() {
        return Ok(GlobalManifest::default());
    }
    let raw = fs::read_to_string(&path)
        .map_err(|e| format!("failed to read {}: {}", path.display(), e))?;
    parse_global_manifest(&raw)
}

pub fn parse_global_manifest(json: &str) -> Result<GlobalManifest, String> {
    let val: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("invalid manifest.json: {e}"))?;
    let obj = val
        .as_object()
        .ok_or_else(|| "manifest.json root must be an object".to_string())?;

    let version = obj
        .get("version")
        .and_then(|v| v.as_str())
        .unwrap_or(crate::VERSION)
        .to_string();
    let installed_at = obj
        .get("installed_at")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();
    let source = obj
        .get("source")
        .and_then(|v| v.as_str())
        .unwrap_or("local")
        .to_string();

    let components = obj
        .get("components")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_else(|| vec!["core".to_string()]);

    let mut packages = BTreeMap::new();
    if let Some(pkgs) = obj.get("packages").and_then(|v| v.as_object()) {
        for (name, rec) in pkgs {
            if let Some(ro) = rec.as_object() {
                packages.insert(
                    name.clone(),
                    GlobalPackageRecord {
                        version: ro
                            .get("version")
                            .and_then(|v| v.as_str())
                            .unwrap_or("0.1.0")
                            .to_string(),
                        source: ro
                            .get("source")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        path: ro
                            .get("path")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        sha256: ro
                            .get("sha256")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                    },
                );
            }
        }
    }

    Ok(GlobalManifest {
        version,
        installed_at,
        source,
        components,
        packages,
    })
}

/// Write `~/.blaze/manifest.json` cleanly.
pub fn save_global_manifest(m: &GlobalManifest) -> Result<(), String> {
    let home = blaze_home_dir()?;
    fs::create_dir_all(&home).map_err(|e| format!("failed to create {}: {}", home.display(), e))?;

    let mut pkgs_map = serde_json::Map::new();
    for (name, rec) in &m.packages {
        pkgs_map.insert(
            name.clone(),
            serde_json::json!({
                "version": rec.version,
                "source": rec.source,
                "path": rec.path,
                "sha256": rec.sha256,
            }),
        );
    }
    let root = serde_json::json!({
        "version": m.version,
        "installed_at": m.installed_at,
        "source": m.source,
        "components": m.components,
        "packages": pkgs_map,
    });
    let text = serde_json::to_string_pretty(&root).unwrap_or_else(|_| "{}".to_string()) + "\n";
    let path = home.join("manifest.json");
    let tmp = home.join("manifest.json.tmp");
    fs::write(&tmp, text).map_err(|e| format!("failed to write {}: {}", tmp.display(), e))?;
    fs::rename(&tmp, &path).map_err(|e| format!("failed to update {}: {}", path.display(), e))
}

#[derive(Default)]
struct UpgradeFlags {
    check: bool,
    with_native: bool,
    with_editor: bool,
    with_book: bool,
    packages: bool,
    all: bool,
    force: bool,
    local_dist: Option<PathBuf>,
}

fn parse_upgrade_flags(args: &[String]) -> Result<UpgradeFlags, String> {
    let mut flags = UpgradeFlags::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--check" => flags.check = true,
            "--with-native" => flags.with_native = true,
            "--with-editor" => flags.with_editor = true,
            "--with-book" => flags.with_book = true,
            "--packages" => flags.packages = true,
            "--all" => flags.all = true,
            "--force" => flags.force = true,
            "--local-dist" => {
                i += 1;
                let Some(dir) = args.get(i) else {
                    return Err("--local-dist requires a directory path".to_string());
                };
                flags.local_dist = Some(PathBuf::from(dir));
            }
            other => {
                return Err(format!(
                    "Unknown flag '{}' for `blaze upgrade`. Supported: --check, --with-native, --with-editor, --with-book, --packages, --all, --force, --local-dist <dir>",
                    other
                ));
            }
        }
        i += 1;
    }
    if flags.all {
        flags.with_native = true;
        flags.with_editor = true;
        flags.with_book = true;
        flags.packages = true;
    }
    Ok(flags)
}

#[cfg(feature = "http")]
fn fetch_text_url(url: &str) -> Result<String, String> {
    let agent = ureq::Agent::new_with_defaults();
    let resp = agent
        .get(url)
        .header("User-Agent", "blaze-toolchain-updater")
        .call()
        .map_err(|e| format!("GET {} failed: {}", url, e))?;
    resp.into_body()
        .read_to_string()
        .map_err(|e| format!("failed reading {}: {}", url, e))
}

#[cfg(feature = "http")]
fn fetch_bytes_url(url: &str) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let agent = ureq::Agent::new_with_defaults();
    let resp = agent
        .get(url)
        .header("User-Agent", "blaze-toolchain-updater")
        .call()
        .map_err(|e| format!("GET {} failed: {}", url, e))?;
    let mut bytes = Vec::new();
    resp.into_body()
        .into_reader()
        .read_to_end(&mut bytes)
        .map_err(|e| format!("failed downloading {}: {}", url, e))?;
    Ok(bytes)
}

#[cfg(not(feature = "http"))]
fn fetch_text_url(_url: &str) -> Result<String, String> {
    Err("this build was compiled without the 'http' feature; pass --local-dist <dir>".to_string())
}

#[cfg(not(feature = "http"))]
fn fetch_bytes_url(_url: &str) -> Result<Vec<u8>, String> {
    Err("this build was compiled without the 'http' feature; pass --local-dist <dir>".to_string())
}

fn detect_version_in_local_dist(dir: &Path) -> Result<String, String> {
    let rd = fs::read_dir(dir)
        .map_err(|e| format!("cannot read --local-dist {}: {}", dir.display(), e))?;
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(rest) = name.strip_prefix("blaze-v") {
            if let Some(ver) = rest.split('-').next() {
                if ver.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                    return Ok(ver.to_string());
                }
            }
        }
        if let Some(rest) = name.strip_prefix("Blaze-v") {
            if let Some(ver) = rest.strip_suffix("-Textbook.pdf") {
                return Ok(ver.to_string());
            }
        }
    }
    Ok(crate::VERSION.to_string())
}

fn query_latest_version(local_dist: Option<&Path>, manifest_source: Option<&str>) -> Result<(String, String, Option<PathBuf>), String> {
    if let Some(dir) = local_dist {
        let ver = detect_version_in_local_dist(dir)?;
        return Ok((ver, format!("local:{}", dir.display()), Some(dir.to_path_buf())));
    }
    match fetch_text_url(DEFAULT_RELEASE_API) {
        Ok(body) => {
            let val: serde_json::Value = serde_json::from_str(&body)
                .map_err(|e| format!("invalid GitHub release JSON: {e}"))?;
            let tag = val
                .get("tag_name")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "GitHub release JSON missing 'tag_name'".to_string())?;
            let ver = tag.strip_prefix('v').unwrap_or(tag).to_string();
            Ok((ver.clone(), format!("github:MysticMoods/Blaze@v{}", ver), None))
        }
        Err(rel_err) => {
            if rel_err.contains("404") {
                let tags_url = "https://api.github.com/repos/MysticMoods/Blaze/tags";
                if let Ok(tags_body) = fetch_text_url(tags_url) {
                    if let Ok(serde_json::Value::Array(arr)) = serde_json::from_str(&tags_body) {
                        if let Some(tag) = arr.first().and_then(|x| x.get("name")).and_then(|v| v.as_str()) {
                            let ver = tag.strip_prefix('v').unwrap_or(tag).to_string();
                            return Ok((
                                ver.clone(),
                                format!("github:MysticMoods/Blaze tag v{} (release assets pending)", ver),
                                None,
                            ));
                        }
                    }
                }
            }
            if let Some(local_path) = manifest_source.and_then(|s| s.strip_prefix("local:")) {
                let dir = PathBuf::from(local_path);
                if dir.is_dir() {
                    let ver = detect_version_in_local_dist(&dir)?;
                    return Ok((ver, format!("local:{}", dir.display()), Some(dir)));
                }
            }
            Err(rel_err)
        }
    }
}

fn parse_checksums(txt: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in txt.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        if let (Some(hash), Some(file)) = (parts.next(), parts.next()) {
            let clean = file.trim_start_matches('*');
            let base = Path::new(clean)
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| clean.to_string());
            map.insert(base, hash.to_ascii_lowercase());
        }
    }
    map
}

fn verify_asset_sha256(name: &str, bytes: &[u8], sums: &BTreeMap<String, String>) -> Result<(), String> {
    let Some(expected) = sums.get(name) else {
        return Err(format!("SHA256SUMS.txt does not list '{}'", name));
    };
    let actual = sha256_hex(bytes);
    if &actual != expected {
        return Err(format!(
            "SHA-256 checksum mismatch for {}: expected {}, got {}",
            name, expected, actual
        ));
    }
    Ok(())
}

fn obtain_release_asset(
    filename: &str,
    version: &str,
    local_dist: Option<&Path>,
) -> Result<Vec<u8>, String> {
    if let Some(dir) = local_dist {
        let path = dir.join(filename);
        return fs::read(&path)
            .map_err(|e| format!("missing local release asset {}: {}", path.display(), e));
    }
    let url = format!("{}/v{}/{}", DEFAULT_RELEASE_DOWNLOAD, version, filename);
    fetch_bytes_url(&url)
}

fn archive_extension_for_host() -> &'static str {
    if cfg!(windows) { "zip" } else { "tar.gz" }
}

fn extract_archive(archive: &Path, dest: &Path) -> Result<(), String> {
    fs::create_dir_all(dest).map_err(|e| format!("mkdir {} failed: {}", dest.display(), e))?;
    let name = archive.file_name().and_then(|s| s.to_str()).unwrap_or("");
    let status = if name.ends_with(".zip") {
        if cfg!(windows) {
            Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-Command",
                    &format!(
                        "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
                        archive.display(),
                        dest.display()
                    ),
                ])
                .status()
        } else {
            Command::new("unzip")
                .args(["-q", "-o"])
                .arg(archive)
                .arg("-d")
                .arg(dest)
                .status()
        }
    } else {
        Command::new("tar")
            .arg("-xzf")
            .arg(archive)
            .arg("-C")
            .arg(dest)
            .status()
    }
    .map_err(|e| format!("failed to launch archive extractor: {}", e))?;

    if !status.success() {
        return Err(format!("archive extraction failed for {}", archive.display()));
    }
    Ok(())
}

fn find_extracted_root(staging: &Path) -> PathBuf {
    let exe_name = if cfg!(windows) { "blaze.exe" } else { "blaze" };
    if staging.join(exe_name).is_file() || staging.join("bin").join(exe_name).is_file() {
        return staging.to_path_buf();
    }
    if let Ok(rd) = fs::read_dir(staging) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() && (p.join(exe_name).is_file() || p.join("bin").join(exe_name).is_file())
            {
                return p;
            }
        }
    }
    staging.to_path_buf()
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| format!("mkdir {} failed: {}", dst.display(), e))?;
    let rd = fs::read_dir(src).map_err(|e| format!("read_dir {} failed: {}", src.display(), e))?;
    for entry in rd.flatten() {
        let sp = entry.path();
        let dp = dst.join(entry.file_name());
        if sp.is_dir() {
            copy_dir_recursive(&sp, &dp)?;
        } else if sp.is_file() {
            fs::copy(&sp, &dp)
                .map_err(|e| format!("copy {} -> {} failed: {}", sp.display(), dp.display(), e))?;
        }
    }
    Ok(())
}

fn install_binary_with_backup(new_bin: &Path, target_bin: &Path) -> Result<Option<PathBuf>, String> {
    if !new_bin.is_file() {
        return Ok(None);
    }
    if let Some(parent) = target_bin.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("mkdir {} failed: {}", parent.display(), e))?;
    }
    let backup = if target_bin.exists() {
        let bak = target_bin.with_extension("bak");
        fs::copy(target_bin, &bak)
            .map_err(|e| format!("backup {} failed: {}", target_bin.display(), e))?;
        Some(bak)
    } else {
        None
    };

    let tmp_dest = target_bin.with_extension("new");
    fs::copy(new_bin, &tmp_dest)
        .map_err(|e| format!("staging {} failed: {}", tmp_dest.display(), e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp_dest, fs::Permissions::from_mode(0o755));
    }
    fs::rename(&tmp_dest, target_bin)
        .map_err(|e| format!("atomic replace {} failed: {}", target_bin.display(), e))?;
    Ok(backup)
}

fn restore_backup(target: &Path, backup: &Option<PathBuf>) {
    if let Some(bak) = backup {
        if bak.exists() {
            let _ = fs::rename(bak, target);
        }
    }
}

fn remove_backup(backup: &Option<PathBuf>) {
    if let Some(bak) = backup {
        let _ = fs::remove_file(bak);
    }
}

fn detect_editor_cli() -> Option<&'static str> {
    [
        "code",
        "antigravity",
        "antigravity-ide",
        "antigravity-ide-snap.antigravity-ide",
    ]
    .into_iter()
    .find(|&candidate| {
        Command::new(candidate)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    })
}

fn check_native_toolchain() -> (bool, String) {
    let compiler = ["cc", "gcc", "clang"].into_iter().find(|c| {
        Command::new(c)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    });
    let sqlite_hdr = [
        "/usr/include/sqlite3.h",
        "/usr/local/include/sqlite3.h",
        "/opt/homebrew/include/sqlite3.h",
    ]
    .into_iter()
    .any(|p| Path::new(p).is_file());
    match (compiler, sqlite_hdr) {
        (Some(cc), true) => (true, format!("{} + sqlite3.h", cc)),
        (Some(cc), false) => (true, format!("{} (sqlite3.h optional)", cc)),
        (None, _) => (false, "missing C compiler (gcc/clang)".to_string()),
    }
}

fn add_component(manifest: &mut GlobalManifest, name: &str) {
    if !manifest.components.iter().any(|c| c == name) {
        manifest.components.push(name.to_string());
    }
}

fn run_upgrade_check(flags: &UpgradeFlags) -> bool {
    let manifest = match load_global_manifest() {
        Ok(m) => m,
        Err(e) => {
            eprintln!("❌ {}", e);
            return false;
        }
    };
    let installed_ver = if manifest.version.is_empty() {
        crate::VERSION.to_string()
    } else {
        manifest.version.clone()
    };

    println!("Blaze Toolchain Check:");
    println!("  Installed core:    v{} ({})", installed_ver, host_target_triple());

    match query_latest_version(flags.local_dist.as_deref(), Some(&manifest.source)) {
        Ok((latest_ver, source_desc, _)) => {
            let status = if latest_ver == installed_ver {
                "up to date"
            } else {
                "update available"
            };
            println!("  Latest available:  v{} ({} — {})", latest_ver, status, source_desc);
        }
        Err(e) => {
            println!("  Latest available:  unreachable ({})", e);
            return false;
        }
    }

    let (native_ok, native_info) = check_native_toolchain();
    println!(
        "  Native C add-on:   {} ({})",
        if manifest.components.iter().any(|c| c == "native-toolchain") { "tracked" } else { "optional" },
        if native_ok { &native_info } else { "not found" }
    );
    let book_installed = blaze_home_dir()
        .map(|h| h.join("docs"))
        .ok()
        .and_then(|d| {
            fs::read_dir(d).ok().map(|rd| {
                rd.flatten()
                    .any(|e| e.file_name().to_string_lossy().ends_with("-Textbook.pdf"))
            })
        })
        .unwrap_or(false);
    println!(
        "  Textbook add-on:   {}",
        if book_installed { "installed" } else { "not installed" }
    );
    println!(
        "  Editor extension:  {}",
        if manifest.components.iter().any(|c| c == "editor-extension") {
            "installed"
        } else {
            "not installed"
        }
    );
    println!("  Global packages:   {} installed", manifest.packages.len());
    for (name, rec) in &manifest.packages {
        println!("    - {} ({}) [{}]", name, rec.version, rec.source);
    }
    true
}

/// Entry point for `blaze upgrade` / `blaze update`.
pub fn run_upgrade(args: &[String]) -> bool {
    let flags = match parse_upgrade_flags(args) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("❌ {}", e);
            return false;
        }
    };

    if flags.check {
        return run_upgrade_check(&flags);
    }

    let mut manifest = match load_global_manifest() {
        Ok(m) => m,
        Err(e) => {
            eprintln!("❌ {}", e);
            return false;
        }
    };

    let (latest_ver, source_desc, resolved_local_dist) =
        match query_latest_version(flags.local_dist.as_deref(), Some(&manifest.source)) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("❌ Could not resolve target Blaze release: {}", e);
                return false;
            }
        };

    let active_dist = flags.local_dist.as_deref().or(resolved_local_dist.as_deref());

    let core_needed = flags.force
        || manifest.version != latest_ver
        || !blaze_home_dir().is_ok_and(|h| h.join("stdlib").is_dir());

    let sums_text = match obtain_release_asset("SHA256SUMS.txt", &latest_ver, active_dist) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(e) => {
            eprintln!("❌ {}", e);
            return false;
        }
    };
    let checksums = parse_checksums(&sums_text);

    let home = match blaze_home_dir() {
        Ok(h) => h,
        Err(e) => {
            eprintln!("❌ {}", e);
            return false;
        }
    };
    let bin_dir = home.join("bin");
    let stdlib_dir = home.join("stdlib");

    if core_needed {
        let archive_name = format!(
            "blaze-v{}-{}.{}",
            latest_ver,
            host_target_triple(),
            archive_extension_for_host()
        );
        println!("Downloading & verifying {} ...", archive_name);
        let archive_bytes = match obtain_release_asset(&archive_name, &latest_ver, active_dist) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("❌ {}", e);
                    return false;
                }
            };
        if let Err(e) = verify_asset_sha256(&archive_name, &archive_bytes, &checksums) {
            eprintln!("❌ {}", e);
            return false;
        }

        let staging = home.join(format!(".upgrade-staging-{}", std::process::id()));
        let _ = fs::remove_dir_all(&staging);
        if let Err(e) = fs::create_dir_all(&staging) {
            eprintln!("❌ Failed to create staging dir: {}", e);
            return false;
        }
        let archive_path = staging.join(&archive_name);
        if let Err(e) = fs::write(&archive_path, &archive_bytes) {
            let _ = fs::remove_dir_all(&staging);
            eprintln!("❌ Failed to stage archive: {}", e);
            return false;
        }
        let extract_dir = staging.join("extracted");
        if let Err(e) = extract_archive(&archive_path, &extract_dir) {
            let _ = fs::remove_dir_all(&staging);
            eprintln!("❌ {}", e);
            return false;
        }

        let root = find_extracted_root(&extract_dir);
        let blaze_name = if cfg!(windows) { "blaze.exe" } else { "blaze" };
        let blazew_name = if cfg!(windows) { "blazew.exe" } else { "blazew" };
        let src_blaze = if root.join("bin").join(blaze_name).is_file() {
            root.join("bin").join(blaze_name)
        } else {
            root.join(blaze_name)
        };
        let src_blazew = if root.join("bin").join(blazew_name).is_file() {
            root.join("bin").join(blazew_name)
        } else {
            root.join(blazew_name)
        };
        let target_blaze = bin_dir.join(blaze_name);
        let target_blazew = bin_dir.join(blazew_name);

        let bak_blaze = match install_binary_with_backup(&src_blaze, &target_blaze) {
            Ok(b) => b,
            Err(e) => {
                let _ = fs::remove_dir_all(&staging);
                eprintln!("❌ {}", e);
                return false;
            }
        };
        let bak_blazew = match install_binary_with_backup(&src_blazew, &target_blazew) {
            Ok(b) => b,
            Err(e) => {
                restore_backup(&target_blaze, &bak_blaze);
                let _ = fs::remove_dir_all(&staging);
                eprintln!("❌ {}", e);
                return false;
            }
        };

        // Smoke check updated binary before swapping stdlib/removing backups.
        let smoke = Command::new(&target_blaze).arg("--version").output();
        let smoke_ok = smoke
            .as_ref()
            .is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).contains("Blaze Version"));
        if !smoke_ok {
            restore_backup(&target_blaze, &bak_blaze);
            restore_backup(&target_blazew, &bak_blazew);
            let _ = fs::remove_dir_all(&staging);
            eprintln!("❌ Upgraded binary failed `--version` smoke check; rolled back to previous binary.");
            return false;
        }

        let src_stdlib = root.join("stdlib");
        if src_stdlib.is_dir() {
            let stdlib_bak = home.join("stdlib.bak");
            let _ = fs::remove_dir_all(&stdlib_bak);
            if stdlib_dir.exists() {
                let _ = fs::rename(&stdlib_dir, &stdlib_bak);
            }
            if let Err(e) = copy_dir_recursive(&src_stdlib, &stdlib_dir) {
                if stdlib_bak.exists() {
                    let _ = fs::remove_dir_all(&stdlib_dir);
                    let _ = fs::rename(&stdlib_bak, &stdlib_dir);
                }
                restore_backup(&target_blaze, &bak_blaze);
                restore_backup(&target_blazew, &bak_blazew);
                let _ = fs::remove_dir_all(&staging);
                eprintln!("❌ Failed to update stdlib: {}; rolled back.", e);
                return false;
            }
            let _ = fs::remove_dir_all(&stdlib_bak);
        }

        remove_backup(&bak_blaze);
        remove_backup(&bak_blazew);
        let _ = fs::remove_dir_all(&staging);
        manifest.version = latest_ver.clone();
        manifest.source = source_desc;
        manifest.installed_at = unix_timestamp_string();
        add_component(&mut manifest, "core");
        println!("✅ Updated Blaze core to v{} in {}", latest_ver, home.display());
    } else {
        println!("✅ Blaze core is already at v{}", latest_ver);
    }

    // Optional add-ons: refresh recorded ones or newly requested ones.
    let want_native =
        flags.with_native || manifest.components.iter().any(|c| c == "native-toolchain");
    let want_editor =
        flags.with_editor || manifest.components.iter().any(|c| c == "editor-extension");
    let want_book = flags.with_book || manifest.components.iter().any(|c| c == "textbook");

    if want_native {
        let (ok, info) = check_native_toolchain();
        if ok {
            add_component(&mut manifest, "native-toolchain");
            println!("✅ Native toolchain verified ({})", info);
        } else {
            println!("⚠ Native toolchain incomplete: {}", info);
            if cfg!(target_os = "linux") {
                println!("   Install with: sudo apt-get install -y gcc libsqlite3-dev");
            } else if cfg!(target_os = "macos") {
                println!("   Install with: xcode-select --install");
            }
        }
    }

    if want_book {
        let pdf_name = format!("Blaze-v{}-Textbook.pdf", latest_ver);
        match obtain_release_asset(&pdf_name, &latest_ver, active_dist) {
            Ok(bytes) => {
                if let Err(e) = verify_asset_sha256(&pdf_name, &bytes, &checksums) {
                    eprintln!("❌ {}", e);
                    return false;
                }
                let docs_dir = home.join("docs");
                if let Err(e) = fs::create_dir_all(&docs_dir).and_then(|_| fs::write(docs_dir.join(&pdf_name), &bytes)) {
                    eprintln!("❌ Failed to install {}: {}", pdf_name, e);
                    return false;
                }
                add_component(&mut manifest, "textbook");
                println!("✅ Updated {} in {}", pdf_name, docs_dir.display());
            }
            Err(e) => {
                eprintln!("❌ Could not fetch {}: {}", pdf_name, e);
                return false;
            }
        }
    }

    if want_editor {
        let vsix_name = format!("blaze-lang-{}.vsix", latest_ver);
        match obtain_release_asset(&vsix_name, &latest_ver, active_dist) {
            Ok(bytes) => {
                if let Err(e) = verify_asset_sha256(&vsix_name, &bytes, &checksums) {
                    eprintln!("❌ {}", e);
                    return false;
                }
                let ext_dir = home.join("editor");
                let vsix_path = ext_dir.join(&vsix_name);
                if let Err(e) = fs::create_dir_all(&ext_dir).and_then(|_| fs::write(&vsix_path, &bytes)) {
                    eprintln!("❌ Failed to save {}: {}", vsix_name, e);
                    return false;
                }
                if let Some(cli) = detect_editor_cli() {
                    let st = Command::new(cli)
                        .args(["--install-extension", vsix_path.to_str().unwrap_or_default(), "--force"])
                        .status();
                    if st.is_ok_and(|s| s.success()) {
                        println!("✅ Installed {} into {}", vsix_name, cli);
                    } else {
                        println!("⚠ Saved {}; install manually from VSIX via Extensions pane.", vsix_path.display());
                    }
                } else {
                    println!("✅ Saved {} (no `code`/`antigravity` CLI on PATH)", vsix_path.display());
                }
                add_component(&mut manifest, "editor-extension");
            }
            Err(e) => {
                eprintln!("❌ Could not fetch {}: {}", vsix_name, e);
                return false;
            }
        }
    }

    if flags.packages {
        if let Err(e) = crate::pkg_manager::upgrade_global_packages() {
            eprintln!("❌ Failed upgrading global packages: {}", e);
            return false;
        }
        // Reload packages updated by bpm::upgrade_global_packages.
        if let Ok(updated) = load_global_manifest() {
            manifest.packages = updated.packages;
        }
    }

    if let Err(e) = save_global_manifest(&manifest) {
        eprintln!("❌ {}", e);
        return false;
    }
    true
}
