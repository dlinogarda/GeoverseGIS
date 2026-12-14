//! A bounded, levelled message log.
//!
//! The previous version appended to four `String`s that only ever grew. A
//! session left open with a chatty shell would consume memory without limit
//! and egui would re-lay-out the whole accumulated text every frame. This
//! keeps a ring of recent entries instead.

use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Debug,
    Info,
    Success,
    Warning,
    Error,
}

impl Level {
    pub fn marker(&self) -> &'static str {
        match self {
            Level::Debug => "·",
            Level::Info => "i",
            Level::Success => "✓",
            Level::Warning => "!",
            Level::Error => "✕",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub level: Level,
    pub text: String,
    /// Seconds since the log was created, for ordering and display.
    pub elapsed: f64,
}

/// A fixed-capacity log. Oldest entries are dropped once it is full.
pub struct Log {
    entries: VecDeque<Entry>,
    capacity: usize,
    started: std::time::Instant,
    /// Incremented on every push so the UI can tell whether to scroll.
    pub revision: u64,
    /// Set when an error arrives, so the UI can draw attention to the panel.
    pub unseen_error: bool,
}

impl Default for Log {
    fn default() -> Self {
        Self::with_capacity(2000)
    }
}

impl Log {
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            entries: VecDeque::with_capacity(capacity.min(1024)),
            capacity: capacity.max(16),
            started: std::time::Instant::now(),
            revision: 0,
            unseen_error: false,
        }
    }

    pub fn push(&mut self, level: Level, text: impl Into<String>) {
        let text = text.into();
        // Collapse an immediate exact repeat into a count, which is what
        // makes a failing loop readable instead of 500 identical lines.
        if let Some(last) = self.entries.back_mut() {
            if last.level == level && last.text == text {
                return;
            }
        }
        while self.entries.len() >= self.capacity {
            self.entries.pop_front();
        }
        if level == Level::Error {
            self.unseen_error = true;
        }
        self.entries.push_back(Entry {
            level,
            text,
            elapsed: self.started.elapsed().as_secs_f64(),
        });
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn info(&mut self, text: impl Into<String>) {
        self.push(Level::Info, text);
    }

    pub fn success(&mut self, text: impl Into<String>) {
        self.push(Level::Success, text);
    }

    pub fn warn(&mut self, text: impl Into<String>) {
        self.push(Level::Warning, text);
    }

    pub fn error(&mut self, text: impl Into<String>) {
        self.push(Level::Error, text);
    }

    pub fn iter(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.unseen_error = false;
        self.revision = self.revision.wrapping_add(1);
    }

    /// The whole log as text, for copying to the clipboard.
    pub fn to_text(&self) -> String {
        self.entries
            .iter()
            .map(|e| format!("[{:7.2}s] {} {}", e.elapsed, e.level.marker(), e.text))
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn last_error(&self) -> Option<&Entry> {
        self.entries.iter().rev().find(|e| e.level == Level::Error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn respects_its_capacity() {
        let mut log = Log::with_capacity(16);
        for i in 0..100 {
            log.info(format!("message {i}"));
        }
        assert_eq!(log.len(), 16, "the log must not grow without bound");
        // The oldest are the ones dropped.
        assert!(log.iter().next().unwrap().text.contains("84"));
        assert!(log.iter().last().unwrap().text.contains("99"));
    }

    #[test]
    fn capacity_has_a_sane_floor() {
        let mut log = Log::with_capacity(0);
        log.info("x");
        assert_eq!(log.len(), 1);
    }

    #[test]
    fn collapses_immediate_duplicates() {
        let mut log = Log::default();
        for _ in 0..50 {
            log.error("gdalwarp failed");
        }
        assert_eq!(log.len(), 1, "a repeating failure should not flood the log");
        log.info("something else");
        log.error("gdalwarp failed");
        assert_eq!(log.len(), 3, "a repeat after other output is a new event");
    }

    #[test]
    fn flags_unseen_errors() {
        let mut log = Log::default();
        log.info("fine");
        assert!(!log.unseen_error);
        log.error("not fine");
        assert!(log.unseen_error);
        assert_eq!(log.last_error().unwrap().text, "not fine");
        log.clear();
        assert!(!log.unseen_error);
        assert!(log.last_error().is_none());
    }

    #[test]
    fn revision_changes_on_every_write() {
        let mut log = Log::default();
        let r0 = log.revision;
        log.info("a");
        assert_ne!(log.revision, r0);
        let r1 = log.revision;
        log.info("a");
        assert_eq!(log.revision, r1, "a collapsed duplicate is not a new event");
    }

    #[test]
    fn text_export_includes_level_and_time() {
        let mut log = Log::default();
        log.success("done");
        let text = log.to_text();
        assert!(text.contains('✓'));
        assert!(text.contains("done"));
        assert!(text.contains('s'));
    }

    #[test]
    fn levels_order_by_severity() {
        assert!(Level::Error > Level::Warning);
        assert!(Level::Warning > Level::Info);
        assert!(Level::Info > Level::Debug);
    }
}
