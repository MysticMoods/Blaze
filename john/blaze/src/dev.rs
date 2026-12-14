//! `blaze dev` live-rebuild workflow for full-stack Blaze (WASM client + Blaze server).

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

#[derive(Debug, Clone)]
pub struct DevConfig {
    pub root: PathBuf,
    pub client: Option<PathBuf>,
    pub server: Option<PathBuf>,
    pub port: u16,
    pub once: bool,
}

impl DevConfig {
    pub fn from_args(args: &[String]) -> Result<Self, String> {
        let mut port: u16 = 3000;
        let mut client: Option<PathBuf> = None;
        let mut server: Option<PathBuf> = None;
        let mut once = false;
        let mut positional: Option<PathBuf> = None;

        let mut i = 0;
        while i < args.len() {
            match args[i].as_str() {
                "--port" | "-p" => {
                    i += 1;
                    let raw = args.get(i).ok_or("Missing value after --port")?;
                    port = raw
                        .parse()
                        .map_err(|_| format!("Invalid port number '{}'", raw))?;
                }
                "--client" => {
                    i += 1;
                    let raw = args.get(i).ok_or("Missing path after --client")?;
                    client = Some(PathBuf::from(raw));
                }
                "--server" => {
                    i += 1;
                    let raw = args.get(i).ok_or("Missing path after --server")?;
                    server = Some(PathBuf::from(raw));
                }
                "--once" => {
                    once = true;
                }
                other if other.starts_with('-') => {
                    return Err(format!("Unknown option '{}' for `blaze dev`", other));
                }
                other => {
                    if positional.is_some() {
                        return Err(format!("Unexpected argument '{}'", other));
                    }
                    positional = Some(PathBuf::from(other));
                }
            }
            i += 1;
        }

        let root = match positional {
            Some(p) if p.is_file() => {
                if client.is_none() && server.is_none() {
                    let src = fs::read_to_string(&p).unwrap_or_default();
                    if src.contains("@wasm_export") || src.contains("import web") {
                        client = Some(p.clone());
                    } else {
                        server = Some(p.clone());
                    }
                }
                p.parent()
                    .filter(|par| !par.as_os_str().is_empty())
                    .unwrap_or_else(|| Path::new("."))
                    .to_path_buf()
            }
            Some(p) => p,
            None => PathBuf::from("."),
        };

        if client.is_none() {
            for cand in ["client.bl", "frontend.bl", "app_wasm.bl"] {
                let p = root.join(cand);
                if p.is_file() {
                    client = Some(p);
                    break;
                }
            }
        }
        if server.is_none() {
            for cand in ["server.bl", "backend.bl", "app.bl", "main.bl"] {
                let p = root.join(cand);
                if p.is_file() && Some(&p) != client.as_ref() {
                    server = Some(p);
                    break;
                }
            }
        }

        if client.is_none() && server.is_none() {
            return Err(format!(
                "No client.bl or server.bl found in '{}'. Pass --client or --server.",
                root.display()
            ));
        }

        Ok(Self {
            root,
            client,
            server,
            port,
            once,
        })
    }
}

/// Build the WASM client artifact (+ default `index.html` if absent) and check the server script.
pub fn build_once(cfg: &DevConfig) -> bool {
    if let Some(ref client_path) = cfg.client {
        let wasm_out = client_path.with_extension("wasm");
        let args = vec![
            "--target".to_string(),
            "wasm32".to_string(),
            "-o".to_string(),
            wasm_out.display().to_string(),
            client_path.display().to_string(),
        ];
        if !crate::targets::run(&args) {
            return false;
        }
        let html_path = cfg.root.join("index.html");
        if !html_path.exists() {
            let js_name = wasm_out
                .with_extension("wasm.js")
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("client.wasm.js")
                .to_string();
            let wasm_name = wasm_out
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("client.wasm")
                .to_string();
            let html = default_dev_html(&wasm_name, &js_name);
            if let Err(e) = fs::write(&html_path, html) {
                eprintln!("❌ Failed to write {}: {}", html_path.display(), e);
                return false;
            }
            println!("Wrote {}", html_path.display());
        }
    }

    if let Some(ref server_path) = cfg.server {
        let code = match fs::read_to_string(server_path) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("❌ Failed to read {}: {}", server_path.display(), e);
                return false;
            }
        };
        if crate::parse_program(&code, &server_path.display().to_string()).is_none() {
            return false;
        }
    }
    true
}

pub fn run_dev(args: &[String]) -> bool {
    let cfg = match DevConfig::from_args(args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("❌ {}", e);
            return false;
        }
    };

    let ok = build_once(&cfg);
    if cfg.once {
        return ok;
    }
    if !ok {
        eprintln!("⚠️ Initial build failed; watching for file changes...");
    }

    let gen = Arc::new(AtomicU64::new(1));
    let mut server_child: Option<Child> = None;

    if let Some(ref server_path) = cfg.server {
        server_child = spawn_server(server_path, cfg.port);
    } else {
        let root = cfg.root.clone();
        let gen_srv = Arc::clone(&gen);
        let port = cfg.port;
        std::thread::spawn(move || serve_static_dev(root, port, gen_srv));
        println!("🔥 Blaze dev server listening at http://127.0.0.1:{}", cfg.port);
    }

    let mut mtimes = snapshot_bl_mtimes(&cfg.root);
    println!("👀 Watching {} for .bl changes (Ctrl-C to stop)...", cfg.root.display());

    loop {
        std::thread::sleep(Duration::from_millis(350));
        let now = snapshot_bl_mtimes(&cfg.root);
        if now != mtimes {
            mtimes = now;
            println!("🔄 Change detected, rebuilding...");
            if build_once(&cfg) {
                gen.fetch_add(1, Ordering::Relaxed);
                if let Some(ref server_path) = cfg.server {
                    if let Some(mut old) = server_child.take() {
                        let _ = old.kill();
                        let _ = old.wait();
                    }
                    server_child = spawn_server(server_path, cfg.port);
                }
                println!("✅ Rebuild complete.");
            }
        }
    }
}

fn spawn_server(server_path: &Path, port: u16) -> Option<Child> {
    let exe = std::env::current_exe().ok()?;
    match Command::new(exe)
        .args(["run", &server_path.display().to_string()])
        .env("BLAZE_DEV_PORT", port.to_string())
        .spawn()
    {
        Ok(c) => Some(c),
        Err(e) => {
            eprintln!("❌ Failed to launch {}: {}", server_path.display(), e);
            None
        }
    }
}

fn snapshot_bl_mtimes(root: &Path) -> HashMap<PathBuf, SystemTime> {
    let mut map = HashMap::new();
    let Ok(entries) = fs::read_dir(root) else {
        return map;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_file() && p.extension().is_some_and(|e| e == "bl") {
            if let Ok(meta) = p.metadata() {
                if let Ok(mt) = meta.modified() {
                    map.insert(p, mt);
                }
            }
        }
    }
    map
}

fn serve_static_dev(root: PathBuf, port: u16, gen: Arc<AtomicU64>) {
    let Ok(listener) = TcpListener::bind(("127.0.0.1", port)) else {
        eprintln!("❌ Could not bind dev static server on 127.0.0.1:{port}");
        return;
    };
    for stream in listener.incoming().flatten() {
        let mut s = stream;
        let mut buf = [0u8; 4096];
        let n = s.read(&mut buf).unwrap_or(0);
        if n == 0 {
            continue;
        }
        let req = String::from_utf8_lossy(&buf[..n]);
        let path = req
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .unwrap_or("/");
        if path == "/__blaze_dev_version" {
            let body = gen.load(Ordering::Relaxed).to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = s.write_all(resp.as_bytes());
            continue;
        }
        let rel = if path == "/" { "index.html" } else { path.trim_start_matches('/') };
        let clean = Path::new(rel)
            .file_name()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("index.html"));
        let target = root.join(clean);
        match fs::read(&target) {
            Ok(bytes) => {
                let ctype = match target.extension().and_then(|e| e.to_str()) {
                    Some("html") => "text/html; charset=utf-8",
                    Some("wasm") => "application/wasm",
                    Some("js") => "application/javascript; charset=utf-8",
                    Some("css") => "text/css; charset=utf-8",
                    _ => "application/octet-stream",
                };
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\n\r\n",
                    ctype,
                    bytes.len()
                );
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(&bytes);
            }
            Err(_) => {
                let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\n\r\nNot Found");
            }
        }
    }
}

fn default_dev_html(wasm_name: &str, js_name: &str) -> String {
    format!(
        r#"<!doctype html>
<html>
<head>
  <meta charset="utf-8" />
  <title>Blaze WASM App</title>
</head>
<body>
  <h1 id="title">Blaze WebAssembly</h1>
  <p id="status">Loading...</p>
  <canvas id="canvas" width="400" height="200"></canvas>
  <script type="module">
    import {{ loadBlazeWasm }} from "./{js_name}";
    const app = await loadBlazeWasm("./{wasm_name}");
    if (typeof app.main === "function") app.main();
    if (typeof app.init === "function") app.init();
    let lastGen = null;
    setInterval(async () => {{
      try {{
        const r = await fetch("/__blaze_dev_version");
        if (r.ok) {{
          const g = await r.text();
          if (lastGen !== null && lastGen !== g) location.reload();
          lastGen = g;
        }}
      }} catch (_) {{}}
    }}, 500);
  </script>
</body>
</html>
"#
    )
}
