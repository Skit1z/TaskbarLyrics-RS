//! Opt-in timing of real native input and panel presentation. File I/O stays
//! off the UI thread; `--trace-panel` writes target/panel-trace.log.
use std::sync::{mpsc, OnceLock};
use std::time::{Duration, Instant};

struct Trace { start: Instant, sender: mpsc::Sender<String> }
static TRACE: OnceLock<Option<Trace>> = OnceLock::new();
thread_local! { static ACTIVE_UNTIL: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) }; }

pub fn init() {
    TRACE.get_or_init(|| {
        if !std::env::args().any(|arg| arg == "--trace-panel") { return None; }
        let (sender, receiver) = mpsc::channel::<String>();
        std::thread::spawn(move || {
            use std::io::Write;
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/panel-trace.log");
            let Ok(mut file) = std::fs::File::create(path) else { return; };
            for line in receiver { let _ = writeln!(file, "{line}"); }
        });
        Some(Trace { start: Instant::now(), sender })
    });
}

pub fn enabled() -> bool { TRACE.get().is_some_and(Option::is_some) }
pub fn active() -> bool {
    enabled() && ACTIVE_UNTIL.with(|until| until.get().is_some_and(|until| Instant::now() < until))
}
pub fn input() {
    if enabled() { ACTIVE_UNTIL.with(|until| until.set(Some(Instant::now() + Duration::from_secs(2)))); }
}
pub fn mark(message: impl std::fmt::Display) {
    if let Some(Some(trace)) = TRACE.get() {
        let _ = trace.sender.send(format!("{:>9.3} {message}", trace.start.elapsed().as_secs_f64() * 1000.0));
    }
}

pub struct Span { name: &'static str, started: Instant, detailed: bool }
impl Span {
    pub fn new(name: &'static str) -> Self {
        let detailed = active();
        if detailed { mark(format_args!("begin {name}")); }
        Self { name, started: Instant::now(), detailed }
    }
}
impl Drop for Span {
    fn drop(&mut self) {
        let elapsed = self.started.elapsed();
        if self.detailed || elapsed > Duration::from_millis(100) {
            mark(format_args!("end {} elapsed_ms={:.3}", self.name, elapsed.as_secs_f64() * 1000.0));
        }
    }
}
