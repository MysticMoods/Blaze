//! The interpreter's clock: the OS's everywhere but in a browser, where the
//! page supplies it.
//!
//! `wasm32-unknown-unknown` has no OS, and Rust's `Instant::now`,
//! `SystemTime::now`, and `thread::sleep` *panic* there rather than fail. So
//! everything that runs a script reads time through this module, and the
//! playground (`playground/`) installs [`Hooks`] that ask the page
//! (`performance.now()`, `Date.now()`, and a blocking wait in its Web Worker).
//!
//! Natively this is `std::time` and nothing more. Code that only the command
//! line reaches (`dev`, `toolchain`, `main`) still uses `std::time` directly.

use std::time::Duration;

#[cfg(not(target_family = "wasm"))]
pub use std::time::Instant;

/// Seconds since the Unix epoch, as a `Duration`. A clock set before 1970 is an
/// error rather than a panic.
#[cfg(not(target_family = "wasm"))]
pub fn since_epoch() -> Result<Duration, String> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| "system clock is before the epoch".to_string())
}

/// Block the running script for `d`.
#[cfg(not(target_family = "wasm"))]
pub fn sleep(d: Duration) {
    std::thread::sleep(d)
}

/// What a host with no OS provides. All three are in seconds.
#[cfg(target_family = "wasm")]
#[derive(Clone, Copy)]
pub struct Hooks {
    /// A clock that never goes backwards, from any origin.
    pub monotonic: fn() -> f64,
    /// Seconds since the Unix epoch.
    pub epoch: fn() -> f64,
    /// Block for this many seconds.
    pub sleep: fn(f64),
}

#[cfg(target_family = "wasm")]
static HOOKS: std::sync::OnceLock<Hooks> = std::sync::OnceLock::new();

/// Give the interpreter its clock. Once; a second call is ignored.
#[cfg(target_family = "wasm")]
pub fn install(hooks: Hooks) {
    let _ = HOOKS.set(hooks);
}

#[cfg(target_family = "wasm")]
fn hooks() -> &'static Hooks {
    HOOKS.get().expect("the host never installed a clock (blaze::clock::install)")
}

/// A point on the host's monotonic clock, with the part of
/// `std::time::Instant`'s interface the interpreter uses.
#[cfg(target_family = "wasm")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Instant(Duration);

#[cfg(target_family = "wasm")]
impl Instant {
    pub fn now() -> Instant {
        Instant(Duration::from_secs_f64((hooks().monotonic)().max(0.0)))
    }
    pub fn saturating_duration_since(&self, earlier: Instant) -> Duration {
        self.0.saturating_sub(earlier.0)
    }
    pub fn duration_since(&self, earlier: Instant) -> Duration {
        self.saturating_duration_since(earlier)
    }
    pub fn elapsed(&self) -> Duration {
        Instant::now().saturating_duration_since(*self)
    }
}

#[cfg(target_family = "wasm")]
impl std::ops::Add<Duration> for Instant {
    type Output = Instant;
    fn add(self, d: Duration) -> Instant {
        Instant(self.0 + d)
    }
}

#[cfg(target_family = "wasm")]
pub fn since_epoch() -> Result<Duration, String> {
    let secs = (hooks().epoch)();
    if secs < 0.0 {
        return Err("system clock is before the epoch".to_string());
    }
    Ok(Duration::from_secs_f64(secs))
}

#[cfg(target_family = "wasm")]
pub fn sleep(d: Duration) {
    (hooks().sleep)(d.as_secs_f64())
}
