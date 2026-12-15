//! Package manager (`blaze init`, `install`, `remove`, `list`) and `~/.blaze/` module resolver.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::bpm::{find_project_root, record_lock_entry, remove_lock_entry, sha256_hex};
use crate::pkg_toml::{
    format_blaze_toml, parse_blaze_toml, parse_registry_index, BlazeToml, DependencySpec,
    RegistryEntry,
};
use crate::toolchain::{
    blaze_home_dir, load_global_manifest, save_global_manifest, GlobalPackageRecord,
};

/// Find the nearest ancestor directory starting at `start` containing `blaze.toml`.
pub fn find_toml_project_root(start: &Path) -> Option<PathBuf> {
    let dir = if start.is_dir() {
        start
    } else {
        start.parent().filter(|p| !p.as_os_str().is_empty())?
    };
    let abs = if dir.is_absolute() {
        dir.to_path_buf()
    } else {
        env::current_dir().ok()?.join(dir)
    };
    for ancestor in abs.ancestors() {
        if ancestor.join("blaze.toml").is_file() {
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

fn push_package_candidates(out: &mut Vec<PathBuf>, pkg_root: &Path, name: &str) {
    let pkg_dir = pkg_root.join(name);
    out.push(pkg_dir.join("init.bl"));
    out.push(pkg_dir.join(format!("{name}.bl")));
    out.push(pkg_dir.join("src").join("lib.bl"));
    out.push(pkg_dir.join("src").join("main.bl"));
    out.push(pkg_root.join(format!("{name}.bl")));
}

fn push_dir_candidates(out: &mut Vec<PathBuf>, dir: &Path, name: &str) {
    out.push(dir.join(format!("{name}.bl")));
    out.push(dir.join(name).join("init.bl"));
    out.push(dir.join(name).join(format!("{name}.bl")));
    out.push(dir.join("blaze_packages").join(format!("{name}.bl")));
    out.push(
        dir.join("blaze_packages")
            .join(name)
            .join(format!("{name}.bl")),
    );
}

/// Unified `.bl` module resolver used across the VM, compiler/linker, and LSP.
///
/// Search order:
/// 1. Importing file's directory (or CWD when no file parent exists)
/// 2. Nearest ancestor project `.blaze/packages/<name>/` (when `blaze.toml` is present)
/// 3. Explicit `BLAZE_PATH` directories (if set)
/// 4. `~/.blaze/packages/<name>/` (`%USERPROFILE%\.blaze\packages\` on Windows)
/// 5. `~/.blaze/stdlib/` (`%USERPROFILE%\.blaze\stdlib\` on Windows)
pub fn resolve_module_file(name: &str, importing_file: Option<&Path>) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    let cwd = env::current_dir().ok();

    let clean_importing = importing_file.filter(|p| {
        let s = p.to_string_lossy();
        !s.is_empty() && !s.starts_with('<')
    });

    // 1. Importing file's directory (or CWD for REPL / top-level).
    if let Some(parent) = clean_importing
        .and_then(|p| p.parent())
        .filter(|p| !p.as_os_str().is_empty())
    {
        push_dir_candidates(&mut candidates, parent, name);
    } else if let Some(ref c) = cwd {
        push_dir_candidates(&mut candidates, c, name);
    }

    // 2. Nearest ancestor project `.blaze/packages/<name>/` when `blaze.toml` exists.
    let anchor = clean_importing
        .map(Path::to_path_buf)
        .or_else(|| cwd.clone());
    if let Some(ref start) = anchor {
        if let Some(proj) = find_toml_project_root(start) {
            push_package_candidates(&mut candidates, &proj.join(".blaze").join("packages"), name);
        }
        if let Some(legacy_proj) = find_project_root(start) {
            push_package_candidates(&mut candidates, &legacy_proj.join("blaze_packages"), name);
        }
    }

    // Also preserve legacy CWD module lookup when running a script inside a subdir
    // without a project `.blaze/packages/` match.
    if let Some(ref c) = cwd {
        push_dir_candidates(&mut candidates, c, name);
    }

    // 3. Explicit `BLAZE_PATH` directories (if set).
    if let Ok(paths_env) = env::var("BLAZE_PATH") {
        for dir in env::split_paths(&paths_env) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            candidates.push(dir.join(format!("{name}.bl")));
            candidates.push(dir.join(name).join("init.bl"));
            candidates.push(dir.join(name).join(format!("{name}.bl")));
            candidates.push(dir.join(name).join("src").join("lib.bl"));
        }
    }

    // 4. `~/.blaze/packages/<name>/`
    // 5. `~/.blaze/stdlib/`
    if let Ok(home) = blaze_home_dir() {
        push_package_candidates(&mut candidates, &home.join("packages"), name);
        let stdlib = home.join("stdlib");
        candidates.push(stdlib.join(format!("{name}.bl")));
        candidates.push(stdlib.join(name).join("init.bl"));
    }

    candidates.into_iter().find(|p| p.is_file())
}

fn sanitize_pkg_name(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches(".bl");
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(format!("invalid package name '{}'", raw));
    }
    Ok(trimmed.to_string())
}

/// `blaze init [name]`: creates starter `blaze.toml` and `src/main.bl` if missing.
pub fn run_init(args: &[String]) -> bool {
    let cwd = match env::current_dir() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("❌ Failed to read current directory: {}", e);
            return false;
        }
    };

    let raw_name = args
        .first()
        .map(String::as_str)
        .filter(|s| !s.starts_with('-'))
        .map(String::from)
        .unwrap_or_else(|| {
            cwd.file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "blaze-app".to_string())
        });
    let pkg_name = match sanitize_pkg_name(&raw_name) {
        Ok(n) => n,
        Err(e) => {
            eprintln!("❌ {}", e);
            return false;
        }
    };

    let toml_path = cwd.join("blaze.toml");
    let main_path = cwd.join("src").join("main.bl");
    let mut wrote_any = false;

    if !toml_path.exists() {
        let doc = BlazeToml {
            name: pkg_name.clone(),
            version: "0.1.0".to_string(),
            entry: "src/main.bl".to_string(),
            description: None,
            dependencies: BTreeMap::new(),
        };
        if let Err(e) = fs::write(&toml_path, format_blaze_toml(&doc)) {
            eprintln!("❌ Failed to write {}: {}", toml_path.display(), e);
            return false;
        }
        println!("✅ Created {}", toml_path.display());
        wrote_any = true;
    } else {
        println!("ℹ {} already exists (kept)", toml_path.display());
    }

    if !main_path.exists() {
        if let Err(e) = fs::create_dir_all(cwd.join("src")) {
            eprintln!("❌ Failed to create src/: {}", e);
            return false;
        }
        let starter = format!(
            "def main() {{\n    print(\"Hello from {}!\")\n}}\n\nmain()\n",
            pkg_name
        );
        if let Err(e) = fs::write(&main_path, starter) {
            eprintln!("❌ Failed to write {}: {}", main_path.display(), e);
            return false;
        }
        println!("✅ Created {}", main_path.display());
        wrote_any = true;
    } else {
        println!("ℹ {} already exists (kept)", main_path.display());
    }

    if !wrote_any {
        println!("Project '{}' is already initialized.", pkg_name);
    }
    true
}

fn load_registry_index(project_root: Option<&Path>) -> Result<BTreeMap<String, RegistryEntry>, String> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(explicit) = env::var("BLAZE_REGISTRY_INDEX") {
        candidates.push(PathBuf::from(explicit));
    }
    if let Some(root) = project_root {
        candidates.push(root.join("registry").join("index.toml"));
    }
    if let Ok(cwd) = env::current_dir() {
        for anc in cwd.ancestors() {
            candidates.push(anc.join("registry").join("index.toml"));
        }
    }
    if let Ok(home) = blaze_home_dir() {
        candidates.push(home.join("registry").join("index.toml"));
    }
    if let Ok(exe) = env::current_exe() {
        for anc in exe.ancestors() {
            candidates.push(anc.join("registry").join("index.toml"));
        }
    }

    for path in candidates {
        if path.is_file() {
            let raw = fs::read_to_string(&path)
                .map_err(|e| format!("failed to read {}: {}", path.display(), e))?;
            return parse_registry_index(&raw);
        }
    }

    #[cfg(feature = "http")]
    {
        let url = "https://raw.githubusercontent.com/MysticMoods/Blaze/master/registry/index.toml";
        if let Ok(resp) = ureq::get(url).call() {
            if let Ok(body) = resp.into_body().read_to_string() {
                if let Ok(parsed) = parse_registry_index(&body) {
                    return Ok(parsed);
                }
            }
        }
    }

    Ok(BTreeMap::new())
}

fn copy_pkg_dir(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| format!("mkdir {} failed: {}", dst.display(), e))?;
    let rd = fs::read_dir(src).map_err(|e| format!("read_dir {} failed: {}", src.display(), e))?;
    for entry in rd.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if matches!(
            name_str.as_ref(),
            ".git" | "target" | ".blaze" | "__pycache__" | ".venv"
        ) {
            continue;
        }
        let sp = entry.path();
        let dp = dst.join(&name);
        if sp.is_dir() {
            copy_pkg_dir(&sp, &dp)?;
        } else if sp.is_file() {
            // Skip stray build artifacts when copying package trees.
            if name_str.ends_with(".o")
                || name_str.ends_with(".uf2")
                || name_str.ends_with(".db")
            {
                continue;
            }
            fs::copy(&sp, &dp)
                .map_err(|e| format!("copy {} -> {} failed: {}", sp.display(), dp.display(), e))?;
        }
    }
    Ok(())
}

#[cfg(feature = "http")]
fn fetch_github_tarball(owner: &str, repo: &str, tag: Option<&str>, staging: &Path) -> Result<PathBuf, String> {
    use std::io::Read;
    let urls: Vec<String> = match tag {
        Some(t) => vec![
            format!("https://github.com/{}/{}/archive/refs/tags/{}.tar.gz", owner, repo, t),
            format!("https://github.com/{}/{}/archive/refs/heads/{}.tar.gz", owner, repo, t),
            format!("https://api.github.com/repos/{}/{}/tarball/{}", owner, repo, t),
        ],
        None => vec![
            format!("https://api.github.com/repos/{}/{}/tarball", owner, repo),
            format!("https://github.com/{}/{}/archive/refs/heads/main.tar.gz", owner, repo),
        ],
    };

    let agent = ureq::Agent::new_with_defaults();
    let mut last_err = String::new();
    let mut tgz_bytes = None;
    for url in &urls {
        match agent
            .get(url)
            .header("User-Agent", "blaze-package-manager")
            .call()
        {
            Ok(resp) => {
                let mut buf = Vec::new();
                if resp.into_body().into_reader().read_to_end(&mut buf).is_ok() && !buf.is_empty() {
                    tgz_bytes = Some(buf);
                    break;
                }
            }
            Err(e) => last_err = format!("{url}: {e}"),
        }
    }
    let Some(bytes) = tgz_bytes else {
        return Err(format!("failed to download github:{}/{} ({})", owner, repo, last_err));
    };
    let archive = staging.join("pkg.tar.gz");
    fs::write(&archive, &bytes).map_err(|e| e.to_string())?;
    let unpacked = staging.join("unpacked");
    fs::create_dir_all(&unpacked).map_err(|e| e.to_string())?;
    let status = std::process::Command::new("tar")
        .arg("-xzf")
        .arg(&archive)
        .arg("-C")
        .arg(&unpacked)
        .arg("--strip-components=1")
        .status()
        .map_err(|e| format!("failed to run tar: {e}"))?;
    if !status.success() {
        return Err("tar extraction of GitHub package failed".to_string());
    }
    Ok(unpacked)
}

#[cfg(not(feature = "http"))]
fn fetch_github_tarball(
    _owner: &str,
    _repo: &str,
    _tag: Option<&str>,
    _staging: &Path,
) -> Result<PathBuf, String> {
    Err("this build was compiled without the 'http' feature; remote GitHub installs unavailable".to_string())
}

#[cfg(feature = "http")]
fn fetch_http_url(url: &str, pkg_name_hint: &str, staging: &Path) -> Result<PathBuf, String> {
    use std::io::Read;
    let agent = ureq::Agent::new_with_defaults();
    let resp = agent
        .get(url)
        .header("User-Agent", "blaze-package-manager")
        .call()
        .map_err(|e| format!("failed to fetch {}: {}", url, e))?;
    let mut bytes = Vec::new();
    resp.into_body()
        .into_reader()
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    let out_dir = staging.join(pkg_name_hint);
    fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
    if url.ends_with(".tar.gz") || url.ends_with(".tgz") {
        let archive = staging.join("http_pkg.tar.gz");
        fs::write(&archive, &bytes).map_err(|e| e.to_string())?;
        let status = std::process::Command::new("tar")
            .arg("-xzf")
            .arg(&archive)
            .arg("-C")
            .arg(&out_dir)
            .arg("--strip-components=1")
            .status()
            .map_err(|e| format!("tar failed: {e}"))?;
        if !status.success() {
            return Err(format!("tar extraction failed for {}", url));
        }
    } else {
        fs::write(out_dir.join("init.bl"), &bytes).map_err(|e| e.to_string())?;
    }
    Ok(out_dir)
}

#[cfg(not(feature = "http"))]
fn fetch_http_url(_url: &str, _pkg_name_hint: &str, _staging: &Path) -> Result<PathBuf, String> {
    Err("this build was compiled without the 'http' feature; HTTP package installs unavailable".to_string())
}

fn find_package_entry(pkg_dir: &Path, name: &str, explicit_entry: Option<&str>) -> Option<PathBuf> {
    if let Some(ent) = explicit_entry {
        let p = pkg_dir.join(ent);
        if p.is_file() {
            return Some(p);
        }
    }
    for rel in [
        "init.bl".to_string(),
        format!("{name}.bl"),
        "src/lib.bl".to_string(),
        "src/main.bl".to_string(),
    ] {
        let p = pkg_dir.join(&rel);
        if p.is_file() {
            return Some(p);
        }
    }
    // Single `.bl` fallback if package has one top-level source file (e.g. protocol.bl).
    if let Ok(rd) = fs::read_dir(pkg_dir) {
        let mut bls: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("bl"))
            .collect();
        bls.sort();
        if !bls.is_empty() {
            return bls.into_iter().next();
        }
    }
    None
}

fn validate_installed_module(entry_path: &Path) -> Result<(), String> {
    let code = fs::read_to_string(entry_path)
        .map_err(|e| format!("failed to read package entry {}: {}", entry_path.display(), e))?;
    let name = entry_path.display().to_string();
    let Some(program) = crate::parse_program(&code, &name) else {
        return Err(format!("syntax check failed in installed module {}", name));
    };

    let has_freestanding = code.lines().take(5).any(|l| l.contains("@freestanding"));
    let has_strict = code.lines().take(5).any(|l| l.contains("@strict"));
    if has_freestanding {
        let linked = crate::codegen::link_freestanding_imports(entry_path, program)?;
        crate::typechecker::check_program_with_mode(
            &linked,
            crate::typechecker::CheckMode::Freestanding,
        )
        .map_err(|errs| {
            errs.into_iter()
                .map(|e| e.message)
                .collect::<Vec<_>>()
                .join("; ")
        })?;
    } else if has_strict {
        crate::typechecker::check_program_with_mode(
            &program,
            crate::typechecker::CheckMode::Strict,
        )
        .map_err(|errs| {
            errs.into_iter()
                .map(|e| e.message)
                .collect::<Vec<_>>()
                .join("; ")
        })?;
    } else {
        crate::typechecker::check_program(&program).map_err(|e| e.message)?;
    }
    Ok(())
}

struct PreparedPackage {
    name: String,
    version: String,
    source: String,
    entry_rel: String,
    entry_bytes: Vec<u8>,
}

fn install_spec_into(
    spec: &str,
    explicit_name: Option<&str>,
    packages_dir: &Path,
    project_root: Option<&Path>,
) -> Result<PreparedPackage, String> {
    let staging = packages_dir.join(format!(".staging-{}-{}", std::process::id(), explicit_name.unwrap_or("pkg")));
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging).map_err(|e| e.to_string())?;

    let outcome: Result<(String, String, String, Option<String>, PathBuf), String> = (|| {
        // 1. Check registry lookup if spec is a bare name without path/scheme/slash.
        let looks_like_path = spec.starts_with('.')
            || spec.starts_with('/')
            || spec.starts_with('\\')
            || Path::new(spec).exists();
        let mut reg_entry_hint: Option<String> = None;
        let mut resolved_spec = spec.to_string();
        let mut resolved_name = explicit_name.map(String::from);
        let mut resolved_version: Option<String> = None;
        let mut reg_subdir: Option<String> = None;

        if !looks_like_path
            && !spec.starts_with("github:")
            && !spec.starts_with("http://")
            && !spec.starts_with("https://")
            && !spec.contains('/')
        {
            let registry = load_registry_index(project_root)?;
            if let Some(rec) = registry.get(spec) {
                resolved_spec = rec.source.clone();
                resolved_name.get_or_insert_with(|| rec.name.clone());
                resolved_version = Some(rec.version.clone());
                reg_entry_hint = rec.entry.clone();
                reg_subdir = rec.subdir.clone();
            } else {
                return Err(format!(
                    "package '{}' not found locally or in registry/index.toml",
                    spec
                ));
            }
        }

        // 2. Materialize package source tree inside staging dir.
        let src_tree: PathBuf;
        if let Some(gh) = resolved_spec.strip_prefix("github:") {
            let (repo_part, tag_part) = match gh.split_once('@') {
                Some((r, t)) => (r, Some(t)),
                None => (gh, None),
            };
            let mut parts = repo_part.split('/');
            let owner = parts.next().filter(|s| !s.is_empty()).ok_or("invalid github:<owner>/<repo> spec")?;
            let repo = parts.next().filter(|s| !s.is_empty()).ok_or("invalid github:<owner>/<repo> spec")?;
            let unpacked = fetch_github_tarball(owner, repo, tag_part, &staging)?;
            src_tree = match &reg_subdir {
                Some(sub) => unpacked.join(sub),
                None => unpacked,
            };
            resolved_name.get_or_insert_with(|| repo.to_string());
            if let Some(t) = tag_part {
                resolved_version.get_or_insert_with(|| t.strip_prefix('v').unwrap_or(t).to_string());
            }
        } else if resolved_spec.starts_with("http://") || resolved_spec.starts_with("https://") {
            let tail = resolved_spec
                .split('/')
                .next_back()
                .unwrap_or("pkg")
                .trim_end_matches(".tar.gz")
                .trim_end_matches(".bl");
            let name_hint = resolved_name
                .clone()
                .unwrap_or_else(|| tail.to_string());
            src_tree = fetch_http_url(&resolved_spec, &name_hint, &staging)?;
            resolved_name.get_or_insert(name_hint);
        } else if Path::new(&resolved_spec).exists() {
            let p = Path::new(&resolved_spec);
            let copied = staging.join("local_src");
            if p.is_file() {
                fs::create_dir_all(&copied).map_err(|e| e.to_string())?;
                fs::copy(p, copied.join("init.bl")).map_err(|e| e.to_string())?;
                let stem = p
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "pkg".to_string());
                resolved_name.get_or_insert(stem);
            } else if p.is_dir() {
                copy_pkg_dir(p, &copied)?;
                let stem = p
                    .canonicalize()
                    .ok()
                    .and_then(|c| c.file_name().map(|s| s.to_string_lossy().into_owned()))
                    .unwrap_or_else(|| "pkg".to_string());
                resolved_name.get_or_insert(stem);
            } else {
                return Err(format!("unsupported local package path: {}", resolved_spec));
            }
            src_tree = copied;
        } else if resolved_spec.contains('/') {
            // Backward compat: `owner/repo[@tag]`
            let (repo_part, tag_part) = match resolved_spec.split_once('@') {
                Some((r, t)) => (r, Some(t)),
                None => (resolved_spec.as_str(), None),
            };
            let parts: Vec<&str> = repo_part.split('/').collect();
            if parts.len() < 2 {
                return Err(format!("invalid package spec '{}'", resolved_spec));
            }
            let owner = parts[0];
            let repo = parts[1];
            src_tree = fetch_github_tarball(owner, repo, tag_part, &staging)?;
            resolved_name.get_or_insert_with(|| repo.to_string());
        } else {
            return Err(format!("package source not found: {}", resolved_spec));
        }

        // Read metadata inside fetched package if present.
        let mut pkg_name = resolved_name.unwrap_or_else(|| "pkg".to_string());
        let mut version = resolved_version.unwrap_or_else(|| "0.1.0".to_string());
        let mut entry_hint = reg_entry_hint;
        if src_tree.join("blaze.toml").is_file() {
            if let Ok(raw) = fs::read_to_string(src_tree.join("blaze.toml")) {
                if let Ok(m) = parse_blaze_toml(&raw) {
                    if explicit_name.is_none() {
                        pkg_name = m.name;
                    }
                    version = m.version;
                    if entry_hint.is_none() && src_tree.join(&m.entry).is_file() {
                        entry_hint = Some(m.entry);
                    }
                }
            }
        } else if src_tree.join("blaze.json").is_file() {
            if let Ok(raw) = fs::read_to_string(src_tree.join("blaze.json")) {
                if let Ok(m) = crate::bpm::parse_manifest(&raw) {
                    if explicit_name.is_none() {
                        pkg_name = m.name;
                    }
                    version = m.version;
                }
            }
        }

        let clean_name = sanitize_pkg_name(&pkg_name)?;
        Ok((clean_name, version, spec.to_string(), entry_hint, src_tree))
    })();

    let (pkg_name, version, stored_source, entry_hint, src_tree) = match outcome {
        Ok(v) => v,
        Err(e) => {
            let _ = fs::remove_dir_all(&staging);
            return Err(e);
        }
    };

    let dest_dir = packages_dir.join(&pkg_name);
    let _ = fs::remove_dir_all(&dest_dir);
    if let Err(e) = copy_pkg_dir(&src_tree, &dest_dir) {
        let _ = fs::remove_dir_all(&staging);
        let _ = fs::remove_dir_all(&dest_dir);
        return Err(e);
    }
    let _ = fs::remove_dir_all(&staging);

    let Some(entry_path) = find_package_entry(&dest_dir, &pkg_name, entry_hint.as_deref()) else {
        let _ = fs::remove_dir_all(&dest_dir);
        return Err(format!(
            "package '{}' has no Blaze entry file (expected init.bl, {}.bl, or src/lib.bl)",
            pkg_name, pkg_name
        ));
    };

    // Ensure `init.bl` or `<pkg_name>.bl` exists so `import <pkg_name>` always resolves cleanly.
    if entry_path.file_name().and_then(|s| s.to_str()) != Some("init.bl")
        && entry_path.file_name().and_then(|s| s.to_str()) != Some(&format!("{pkg_name}.bl"))
        && !dest_dir.join("init.bl").exists()
        && !dest_dir.join(format!("{pkg_name}.bl")).exists()
    {
        let rel_entry = entry_path
            .strip_prefix(&dest_dir)
            .unwrap_or(&entry_path)
            .to_string_lossy()
            .replace('\\', "/");
        if rel_entry != "src/lib.bl" && rel_entry != "src/main.bl" {
            let _ = fs::copy(&entry_path, dest_dir.join("init.bl"));
        }
    }

    if let Err(e) = validate_installed_module(&entry_path) {
        let _ = fs::remove_dir_all(&dest_dir);
        return Err(format!("installed module check failed: {}", e));
    }

    let entry_bytes = fs::read(&entry_path).map_err(|e| e.to_string())?;
    let entry_rel = entry_path
        .strip_prefix(&dest_dir)
        .unwrap_or(&entry_path)
        .to_string_lossy()
        .replace('\\', "/");

    Ok(PreparedPackage {
        name: pkg_name,
        version,
        source: stored_source,
        entry_rel,
        entry_bytes,
    })
}

/// `blaze install [spec] [--global]` (alias `blaze add`).
pub fn run_install(args: &[String]) -> bool {
    let mut global = false;
    let mut specs: Vec<String> = Vec::new();
    for a in args {
        match a.as_str() {
            "--global" | "-g" => global = true,
            flag if flag.starts_with('-') => {
                eprintln!("❌ Unknown flag '{}' for `blaze install`", flag);
                return false;
            }
            s => specs.push(s.to_string()),
        }
    }

    let cwd = match env::current_dir() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("❌ Failed to get cwd: {}", e);
            return false;
        }
    };
    let toml_root = find_toml_project_root(&cwd);

    // Case 1: `blaze install` with no spec -> sync [dependencies] from blaze.toml.
    if specs.is_empty() {
        if global {
            eprintln!("❌ Specify a package name/spec with `blaze install --global <spec>`");
            return false;
        }
        let Some(root) = toml_root else {
            eprintln!("Usage: blaze install <spec|path|github:owner/repo> [--global]");
            eprintln!("   Or run `blaze install` inside a directory with `blaze.toml` to sync dependencies.");
            return false;
        };
        let toml_path = root.join("blaze.toml");
        let raw = match fs::read_to_string(&toml_path) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("❌ Failed to read {}: {}", toml_path.display(), e);
                return false;
            }
        };
        let manifest = match parse_blaze_toml(&raw) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("❌ {}", e);
                return false;
            }
        };
        if manifest.dependencies.is_empty() {
            println!("No dependencies listed in {}.", toml_path.display());
            return true;
        }
        let packages_dir = root.join(".blaze").join("packages");
        let lock_path = root.join("blaze.lock");
        for (dep_name, dep) in &manifest.dependencies {
            match install_spec_into(&dep.source, Some(dep_name), &packages_dir, Some(&root)) {
                Ok(prep) => {
                    let rel_entry = PathBuf::from(format!(".blaze/packages/{}/{}", prep.name, prep.entry_rel));
                    if let Err(e) = record_lock_entry(
                        &lock_path,
                        &prep.name,
                        &prep.source,
                        &rel_entry,
                        &prep.entry_bytes,
                    ) {
                        eprintln!("❌ {}", e);
                        return false;
                    }
                    println!(
                        "✅ Synced '{}' v{} -> .blaze/packages/{}/",
                        prep.name, prep.version, prep.name
                    );
                }
                Err(e) => {
                    eprintln!("❌ Failed to sync '{}': {}", dep_name, e);
                    return false;
                }
            }
        }
        return true;
    }

    let spec = &specs[0];
    let use_global = global || toml_root.is_none();

    if !use_global {
        let root = toml_root.unwrap();
        let packages_dir = root.join(".blaze").join("packages");
        let prep = match install_spec_into(spec, None, &packages_dir, Some(&root)) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("❌ Failed to install '{}': {}", spec, e);
                return false;
            }
        };
        let toml_path = root.join("blaze.toml");
        let raw = match fs::read_to_string(&toml_path) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("❌ Failed to read {}: {}", toml_path.display(), e);
                return false;
            }
        };
        let mut manifest = match parse_blaze_toml(&raw) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("❌ {}", e);
                return false;
            }
        };
        manifest.dependencies.insert(
            prep.name.clone(),
            DependencySpec {
                source: prep.source.clone(),
                version: Some(prep.version.clone()),
                path: Some(format!(".blaze/packages/{}", prep.name)),
                entry: Some(prep.entry_rel.clone()),
            },
        );
        if let Err(e) = fs::write(&toml_path, format_blaze_toml(&manifest)) {
            eprintln!("❌ Failed to update {}: {}", toml_path.display(), e);
            return false;
        }
        let rel_entry = PathBuf::from(format!(".blaze/packages/{}/{}", prep.name, prep.entry_rel));
        if let Err(e) = record_lock_entry(
            &root.join("blaze.lock"),
            &prep.name,
            &prep.source,
            &rel_entry,
            &prep.entry_bytes,
        ) {
            eprintln!("❌ {}", e);
            return false;
        }
        println!(
            "✅ Installed '{}' v{} into .blaze/packages/{}/ (check OK, locked sha256: {}...)",
            prep.name,
            prep.version,
            prep.name,
            &sha256_hex(&prep.entry_bytes)[..12]
        );
        true
    } else {
        let home = match blaze_home_dir() {
            Ok(h) => h,
            Err(e) => {
                eprintln!("❌ {}", e);
                return false;
            }
        };
        let packages_dir = home.join("packages");
        let prep = match install_spec_into(spec, None, &packages_dir, None) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("❌ Failed to install '{}': {}", spec, e);
                return false;
            }
        };
        let mut manifest = match load_global_manifest() {
            Ok(m) => m,
            Err(e) => {
                eprintln!("❌ {}", e);
                return false;
            }
        };
        let rel_path = format!("packages/{}/{}", prep.name, prep.entry_rel);
        let digest = sha256_hex(&prep.entry_bytes);
        manifest.packages.insert(
            prep.name.clone(),
            GlobalPackageRecord {
                version: prep.version.clone(),
                source: prep.source.clone(),
                path: rel_path,
                sha256: digest.clone(),
            },
        );
        if let Err(e) = save_global_manifest(&manifest) {
            eprintln!("❌ {}", e);
            return false;
        }
        println!(
            "✅ Installed global package '{}' v{} into {} (check OK, sha256: {}...)",
            prep.name,
            prep.version,
            packages_dir.join(&prep.name).display(),
            &digest[..12]
        );
        true
    }
}

/// `blaze remove <name> [--global]` (alias `blaze uninstall`).
pub fn run_remove(args: &[String]) -> bool {
    let mut global = false;
    let mut target: Option<String> = None;
    for a in args {
        match a.as_str() {
            "--global" | "-g" => global = true,
            flag if flag.starts_with('-') => {
                eprintln!("❌ Unknown flag '{}' for `blaze remove`", flag);
                return false;
            }
            name => target = Some(name.to_string()),
        }
    }
    let Some(raw_name) = target else {
        eprintln!("Usage: blaze remove <package> [--global]");
        return false;
    };
    let name = match sanitize_pkg_name(&raw_name) {
        Ok(n) => n,
        Err(e) => {
            eprintln!("❌ {}", e);
            return false;
        }
    };

    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let toml_root = find_toml_project_root(&cwd);
    let use_global = global || toml_root.is_none();

    if !use_global {
        let root = toml_root.unwrap();
        let pkg_dir = root.join(".blaze").join("packages").join(&name);
        let legacy_file = root.join(".blaze").join("packages").join(format!("{name}.bl"));
        let mut removed = false;
        if pkg_dir.exists() {
            if let Err(e) = fs::remove_dir_all(&pkg_dir) {
                eprintln!("❌ Failed to remove {}: {}", pkg_dir.display(), e);
                return false;
            }
            removed = true;
        }
        if legacy_file.is_file() {
            let _ = fs::remove_file(&legacy_file);
            removed = true;
        }

        let toml_path = root.join("blaze.toml");
        if let Ok(raw) = fs::read_to_string(&toml_path) {
            if let Ok(mut m) = parse_blaze_toml(&raw) {
                if m.dependencies.remove(&name).is_some() {
                    removed = true;
                }
                if let Err(e) = fs::write(&toml_path, format_blaze_toml(&m)) {
                    eprintln!("❌ Failed to update {}: {}", toml_path.display(), e);
                    return false;
                }
            }
        }
        if let Err(e) = remove_lock_entry(&root.join("blaze.lock"), &name) {
            eprintln!("❌ {}", e);
            return false;
        }

        if !removed {
            eprintln!("❌ Package '{}' is not installed in {}", name, root.display());
            return false;
        }
        println!("✅ Removed project package '{}'", name);
        true
    } else {
        let home = match blaze_home_dir() {
            Ok(h) => h,
            Err(e) => {
                eprintln!("❌ {}", e);
                return false;
            }
        };
        let pkg_dir = home.join("packages").join(&name);
        let pkg_file = home.join("packages").join(format!("{name}.bl"));
        let mut removed = false;
        if pkg_dir.exists() {
            if let Err(e) = fs::remove_dir_all(&pkg_dir) {
                eprintln!("❌ Failed to remove {}: {}", pkg_dir.display(), e);
                return false;
            }
            removed = true;
        }
        if pkg_file.is_file() {
            let _ = fs::remove_file(&pkg_file);
            removed = true;
        }
        let mut manifest = match load_global_manifest() {
            Ok(m) => m,
            Err(e) => {
                eprintln!("❌ {}", e);
                return false;
            }
        };
        if manifest.packages.remove(&name).is_some() {
            removed = true;
        }
        if let Err(e) = save_global_manifest(&manifest) {
            eprintln!("❌ {}", e);
            return false;
        }
        if !removed {
            eprintln!("❌ Global package '{}' is not installed", name);
            return false;
        }
        println!("✅ Removed global package '{}'", name);
        true
    }
}

/// `blaze list`: display built-in stdlib modules, local project packages, and global packages.
pub fn run_list(_args: &[String]) -> bool {
    let mut builtin: Vec<&str> = crate::stdlib::NATIVE_MODULES
        .iter()
        .chain(crate::stdlib::EMBEDDED_MODULES.iter())
        .copied()
        .collect();
    builtin.sort_unstable();
    builtin.dedup();
    println!("Built-in stdlib modules ({}):", builtin.len());
    println!("  {}", builtin.join(", "));

    if let Ok(home) = blaze_home_dir() {
        let stdlib_dir = home.join("stdlib");
        if stdlib_dir.is_dir() {
            let mut core_mods: Vec<String> = fs::read_dir(&stdlib_dir)
                .ok()
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|e| {
                    let p = e.path();
                    if p.extension().and_then(|s| s.to_str()) == Some("bl") {
                        p.file_stem().map(|s| s.to_string_lossy().into_owned())
                    } else {
                        None
                    }
                })
                .collect();
            core_mods.sort();
            println!(
                "Installed ~/.blaze/stdlib ({}): {}",
                core_mods.len(),
                if core_mods.is_empty() {
                    "(none)".to_string()
                } else {
                    core_mods.join(", ")
                }
            );
        }
    }

    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    if let Some(root) = find_toml_project_root(&cwd) {
        if let Ok(raw) = fs::read_to_string(root.join("blaze.toml")) {
            if let Ok(m) = parse_blaze_toml(&raw) {
                println!("Project packages ({}):", m.name);
                if m.dependencies.is_empty() {
                    println!("  (none)");
                } else {
                    for (name, dep) in &m.dependencies {
                        let ver = dep.version.as_deref().unwrap_or("0.1.0");
                        println!("  - {} v{} [{}]", name, ver, dep.source);
                    }
                }
            }
        }
    }

    match load_global_manifest() {
        Ok(manifest) => {
            println!("Global packages (~/.blaze/packages):");
            if manifest.packages.is_empty() {
                println!("  (none)");
            } else {
                for (name, rec) in &manifest.packages {
                    println!("  - {} v{} [{}]", name, rec.version, rec.source);
                }
            }
        }
        Err(e) => {
            eprintln!("⚠ Could not read ~/.blaze/manifest.json: {}", e);
        }
    }
    true
}

/// Re-install/refresh all globally installed packages in `~/.blaze/manifest.json`.
pub fn upgrade_global_packages() -> Result<(), String> {
    let home = blaze_home_dir()?;
    let packages_dir = home.join("packages");
    let mut manifest = load_global_manifest()?;
    let snapshot: Vec<(String, GlobalPackageRecord)> = manifest
        .packages
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    if snapshot.is_empty() {
        println!("ℹ No global packages to upgrade.");
        return Ok(());
    }
    for (name, rec) in snapshot {
        if rec.source.is_empty() {
            continue;
        }
        // Guard against relative path misses when user upgrades from another cwd.
        let src_path = Path::new(&rec.source);
        if (rec.source.starts_with('.') || rec.source.contains('/'))
            && !rec.source.starts_with("github:")
            && !rec.source.starts_with("http")
            && !src_path.exists()
        {
            println!("⚠ Skipping global package '{}' (local source missing: {})", name, rec.source);
            continue;
        }
        let prep = install_spec_into(&rec.source, Some(&name), &packages_dir, None)?;
        let digest = sha256_hex(&prep.entry_bytes);
        manifest.packages.insert(
            name.clone(),
            GlobalPackageRecord {
                version: prep.version.clone(),
                source: prep.source.clone(),
                path: format!("packages/{}/{}", prep.name, prep.entry_rel),
                sha256: digest,
            },
        );
        println!("✅ Refreshed global package '{}' (v{})", name, prep.version);
    }
    save_global_manifest(&manifest)?;
    Ok(())
}

/// Guard helper for relative path checks inside `.blaze/packages`.
pub fn is_safe_relative_path(raw: &str) -> bool {
    let path = Path::new(raw);
    !path.as_os_str().is_empty()
        && !path.is_absolute()
        && !path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::Prefix(_) | Component::RootDir))
}
