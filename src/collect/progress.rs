use std::io::{IsTerminal, Write};
use std::time::{Duration, Instant};

const THROTTLE: Duration = Duration::from_millis(100);

/// One live line on stderr, rewritten in place. Only enabled when stderr is a
/// terminal; otherwise every method is a no-op so the other streams stay
/// byte-for-byte unchanged.
pub struct Progress {
    out: Option<Box<dyn Write>>,
    width: fn() -> Option<usize>,
    shown: bool,
    last_render: Option<Instant>,
    held: Option<String>,
}

impl Progress {
    pub fn new(out: Box<dyn Write>, enabled: bool, width: fn() -> Option<usize>) -> Progress {
        Progress {
            out: if enabled { Some(out) } else { None },
            width,
            shown: false,
            last_render: None,
            held: None,
        }
    }

    pub fn stderr() -> Progress {
        Progress::new(
            Box::new(std::io::stderr()),
            std::io::stderr().is_terminal(),
            stderr_width,
        )
    }

    pub fn phase(&mut self, text: &str) {
        self.phase_at(text, Instant::now());
    }

    pub fn update(&mut self, text: &str) {
        self.update_at(text, Instant::now());
    }

    /// Renders the latest held count at once, bypassing the throttle.
    pub fn end_phase(&mut self) {
        let Some(text) = self.held.take() else {
            return;
        };
        self.render(&text, Instant::now());
    }

    pub fn clear(&mut self) {
        self.held = None;
        if !self.shown {
            return;
        }
        if let Some(out) = self.out.as_mut() {
            let _ = out.write_all(b"\r\x1b[K");
            let _ = out.flush();
        }
        self.shown = false;
    }

    fn phase_at(&mut self, text: &str, now: Instant) {
        if self.out.is_none() {
            return;
        }
        self.held = None;
        self.render(text, now);
    }

    fn update_at(&mut self, text: &str, now: Instant) {
        if self.out.is_none() {
            return;
        }
        let due = self
            .last_render
            .is_none_or(|last| now.saturating_duration_since(last) >= THROTTLE);
        if due {
            self.held = None;
            self.render(text, now);
        } else {
            self.held = Some(text.to_string());
        }
    }

    fn render(&mut self, text: &str, now: Instant) {
        let Some(out) = self.out.as_mut() else {
            return;
        };
        // Keep the last column free so the line never autowraps: a wrapped line
        // leaves a row that a carriage return cannot reach.
        let text = match (self.width)().and_then(|width| width.checked_sub(1)) {
            Some(limit) => text.chars().take(limit).collect::<String>(),
            None => text.to_string(),
        };
        let _ = write!(out, "\r{text}\x1b[K");
        let _ = out.flush();
        self.shown = true;
        self.last_render = Some(now);
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        self.clear();
    }
}

fn stderr_width() -> Option<usize> {
    // SAFETY: a zeroed `winsize` is a valid value of the struct.
    let mut size: libc::winsize = unsafe { std::mem::zeroed() };
    // SAFETY: TIOCGWINSZ writes one `winsize` through the pointer, which points
    // to a live local of exactly that type.
    let result = unsafe { libc::ioctl(libc::STDERR_FILENO, libc::TIOCGWINSZ, &mut size) };
    if result != 0 || size.ws_col == 0 {
        return None;
    }

    Some(size.ws_col as usize)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;

    #[derive(Clone, Default)]
    struct Shared(Rc<RefCell<Vec<u8>>>);

    impl Write for Shared {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(bytes);

            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn buffer(shared: &Shared) -> String {
        String::from_utf8(shared.0.borrow().clone()).unwrap()
    }

    fn wide() -> Option<usize> {
        Some(200)
    }

    fn narrow() -> Option<usize> {
        Some(10)
    }

    fn unknown() -> Option<usize> {
        None
    }

    #[test]
    fn phase_renders_at_once() {
        let shared = Shared::default();
        let mut progress = Progress::new(Box::new(shared.clone()), true, wide);
        let t0 = Instant::now();

        progress.phase_at("a", t0);
        progress.phase_at("b", t0 + Duration::from_millis(1));

        assert_eq!(buffer(&shared), "\ra\x1b[K\rb\x1b[K");
    }

    #[test]
    fn updates_inside_the_interval_are_held_and_the_newest_wins() {
        let shared = Shared::default();
        let mut progress = Progress::new(Box::new(shared.clone()), true, wide);
        let t0 = Instant::now();

        progress.phase_at("p", t0);
        progress.update_at("u1", t0 + Duration::from_millis(40));
        progress.update_at("u2", t0 + Duration::from_millis(80));
        assert_eq!(buffer(&shared), "\rp\x1b[K");

        progress.update_at("u3", t0 + Duration::from_millis(120));
        assert_eq!(buffer(&shared), "\rp\x1b[K\ru3\x1b[K");
    }

    #[test]
    fn end_phase_renders_a_held_update_at_once() {
        let shared = Shared::default();
        let mut progress = Progress::new(Box::new(shared.clone()), true, wide);
        let t0 = Instant::now();

        progress.phase_at("p", t0);
        progress.update_at("u", t0 + Duration::from_millis(10));
        progress.end_phase();
        assert_eq!(buffer(&shared), "\rp\x1b[K\ru\x1b[K");

        progress.end_phase();
        assert_eq!(buffer(&shared), "\rp\x1b[K\ru\x1b[K");
    }

    #[test]
    fn clear_erases_a_shown_line_once() {
        let shared = Shared::default();
        let mut progress = Progress::new(Box::new(shared.clone()), true, wide);

        progress.clear();
        assert_eq!(buffer(&shared), "");

        let t0 = Instant::now();
        progress.phase_at("p", t0);
        progress.update_at("u", t0 + Duration::from_millis(10));
        progress.clear();
        assert_eq!(buffer(&shared), "\rp\x1b[K\r\x1b[K");

        progress.clear();
        assert_eq!(buffer(&shared), "\rp\x1b[K\r\x1b[K");

        progress.end_phase();
        assert_eq!(buffer(&shared), "\rp\x1b[K\r\x1b[K");
    }

    #[test]
    fn drop_clears_a_shown_line() {
        let shared = Shared::default();
        {
            let mut progress = Progress::new(Box::new(shared.clone()), true, wide);
            progress.phase_at("p", Instant::now());
        }

        assert!(buffer(&shared).ends_with("\r\x1b[K"));
        assert_eq!(buffer(&shared), "\rp\x1b[K\r\x1b[K");
    }

    #[test]
    fn disabled_progress_writes_nothing() {
        let shared = Shared::default();
        {
            let mut progress = Progress::new(Box::new(shared.clone()), false, wide);
            progress.phase("x");
            progress.update("y");
            progress.end_phase();
            progress.clear();
        }

        assert_eq!(buffer(&shared), "");
    }

    #[test]
    fn renders_are_cut_to_the_terminal_width() {
        let shared = Shared::default();
        let mut progress = Progress::new(Box::new(shared.clone()), true, narrow);
        progress.phase_at("uploading 1/1 sessions", Instant::now());
        assert_eq!(buffer(&shared), "\ruploading\x1b[K");

        let shared = Shared::default();
        let mut progress = Progress::new(Box::new(shared.clone()), true, unknown);
        progress.phase_at("uploading 1/1 sessions", Instant::now());
        assert_eq!(buffer(&shared), "\ruploading 1/1 sessions\x1b[K");
    }
}
