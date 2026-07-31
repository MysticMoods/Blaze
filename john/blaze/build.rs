use std::io;

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed=blaze.ico");

    // Only Windows targets carry an embedded icon resource. `winres` itself is
    // pure Rust and compiles on any host, so the guard is on the target OS
    // rather than on `cfg(windows)` (which would describe the *host*).
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winres::WindowsResource::new();
        res.set_icon("blaze.ico");
        res.compile()?;
    }
    Ok(())
}
