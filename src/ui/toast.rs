//! Transient toast notifications and background task status tracker,
//! delegating to `bitefoundry_tui_chrome::toast` (`ToastQueue`, `TaskBoard` with 120s stale guard).

use std::time::{Duration, Instant};

use bitefoundry_tui_chrome::toast::{
    TaskBoard as ChromeTaskBoard, TaskEntry as ChromeTaskEntry, Toast as ChromeToast,
    ToastLevel as ChromeToastLevel, ToastQueue as ChromeToastQueue,
};

pub use bitefoundry_tui_chrome::toast::{TaskState, DEFAULT_TOAST_TTL, STALE_TASK_AFTER};

pub type TaskStatus = ChromeTaskEntry;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Error,
}

impl From<ToastKind> for ChromeToastLevel {
    fn from(kind: ToastKind) -> Self {
        match kind {
            ToastKind::Info => Self::Info,
            ToastKind::Success => Self::Success,
            ToastKind::Error => Self::Error,
        }
    }
}

impl From<ChromeToastLevel> for ToastKind {
    fn from(level: ChromeToastLevel) -> Self {
        match level {
            ChromeToastLevel::Info | ChromeToastLevel::Warning => Self::Info,
            ChromeToastLevel::Success => Self::Success,
            ChromeToastLevel::Error => Self::Error,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Toast {
    pub message: String,
    pub kind: ToastKind,
    pub created: Instant,
    pub ttl: Duration,
}

impl Toast {
    pub fn info(message: impl Into<String>) -> Self {
        Self::new(message, ToastKind::Info)
    }

    pub fn success(message: impl Into<String>) -> Self {
        Self::new(message, ToastKind::Success)
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self::new(message, ToastKind::Error)
    }

    fn new(message: impl Into<String>, kind: ToastKind) -> Self {
        Self {
            message: message.into(),
            kind,
            created: Instant::now(),
            ttl: DEFAULT_TOAST_TTL,
        }
    }

    pub fn expired(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.created) >= self.ttl
    }

    fn into_chrome(self) -> ChromeToast {
        ChromeToast {
            message: self.message,
            level: self.kind.into(),
            created_at: self.created,
            ttl: self.ttl,
        }
    }

    fn from_chrome(toast: &ChromeToast) -> Self {
        Self {
            message: toast.message.clone(),
            kind: toast.level.into(),
            created: toast.created_at,
            ttl: toast.ttl,
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct ToastQueue {
    inner: ChromeToastQueue,
}

impl ToastQueue {
    pub fn new() -> Self {
        Self {
            inner: ChromeToastQueue::new(),
        }
    }

    pub fn push(&mut self, toast: Toast) {
        self.inner.push(toast.into_chrome());
    }

    pub fn info(&mut self, message: impl Into<String>) {
        self.inner.info(message);
    }

    pub fn success(&mut self, message: impl Into<String>) {
        self.inner.success(message);
    }

    pub fn error(&mut self, message: impl Into<String>) {
        self.inner.error(message);
    }

    pub fn current(&self) -> Option<Toast> {
        self.inner.current().map(Toast::from_chrome)
    }

    pub fn len(&self) -> usize {
        self.inner.len()
    }

    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    pub fn tick(&mut self, now: Instant) -> bool {
        self.inner.tick(now)
    }

    pub fn next_expiry(&self) -> Option<Instant> {
        self.inner.next_expiry()
    }

    pub fn clear(&mut self) {
        self.inner.clear();
    }
}

#[derive(Debug, Default, Clone)]
pub struct TaskBoard {
    inner: ChromeTaskBoard,
}

impl TaskBoard {
    pub fn begin(&mut self, label: impl Into<String>) {
        let label = label.into();
        self.inner.start(label.clone(), label);
    }

    pub fn finish(&mut self, label: &str, error: Option<String>) {
        match error {
            Some(err) => self.inner.fail(label, err),
            None => self.inner.finish(label),
        }
    }

    pub fn running(&self) -> impl Iterator<Item = &TaskStatus> {
        let now = Instant::now();
        self.inner
            .entries()
            .iter()
            .filter(move |t| t.is_running() && !t.is_stale(now))
    }

    pub fn first_running(&self) -> Option<&TaskStatus> {
        self.inner.first_running()
    }

    pub fn last(&self) -> Option<&TaskStatus> {
        self.inner.last()
    }

    pub fn clear(&mut self) {
        self.inner.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toasts_deduplicate_and_expire_cleanly() {
        let mut queue = ToastQueue::new();
        let older = Instant::now() - Duration::from_secs(3);
        queue.push(Toast {
            message: "Sync failed".to_string(),
            kind: ToastKind::Error,
            created: older,
            ttl: Duration::from_secs(4),
        });
        assert_eq!(queue.len(), 1);
        queue.error("Sync failed");
        assert_eq!(queue.len(), 1);
        assert!(queue.current().unwrap().created > older);

        queue.info("Sync failed");
        assert_eq!(queue.len(), 2);
    }

    #[test]
    fn toasts_next_expiry_tracks_earliest_deadline() {
        let mut queue = ToastQueue::new();
        assert!(queue.next_expiry().is_none());

        let t0 = Instant::now();
        let later = Toast {
            message: "later".to_string(),
            kind: ToastKind::Info,
            created: t0,
            ttl: Duration::from_secs(6),
        };
        let earlier = Toast {
            message: "earlier".to_string(),
            kind: ToastKind::Success,
            created: t0,
            ttl: Duration::from_secs(2),
        };
        queue.push(later);
        queue.push(earlier);
        assert_eq!(queue.next_expiry(), Some(t0 + Duration::from_secs(2)));

        queue.tick(t0 + Duration::from_secs(2));
        assert_eq!(queue.len(), 1);
        assert_eq!(queue.next_expiry(), Some(t0 + Duration::from_secs(6)));

        queue.tick(t0 + Duration::from_secs(6));
        assert!(queue.is_empty());
        assert!(queue.next_expiry().is_none());
    }

    #[test]
    fn task_board_formats_english_status() {
        let mut board = TaskBoard::default();
        board.begin("Sync");
        assert_eq!(board.first_running().unwrap().display(), "Sync…");
        board.finish("Sync", None);
        assert_eq!(board.last().unwrap().display(), "Sync done");
        board.finish("Sync", Some("timeout".into()));
        assert_eq!(board.last().unwrap().display(), "Sync failed: timeout");
    }

    #[test]
    fn task_board_expires_stale_running_tasks() {
        let mut board = TaskBoard::default();
        let old = Instant::now()
            .checked_sub(STALE_TASK_AFTER + Duration::from_secs(1))
            .expect("monotonic clock far enough from boot");
        board
            .inner
            .start_at("Child pages: Leaked", "Child pages: Leaked", old);
        assert!(board.first_running().is_none());

        board.begin("Sync");
        assert_eq!(board.first_running().unwrap().label, "Sync");
        assert_eq!(board.inner.entries().len(), 1);

        board.inner.start_at("Old leak", "Old leak", old);
        board.finish("Sync", None);
        assert!(board.inner.entries().iter().all(|t| t.label != "Old leak"));
        assert_eq!(board.last().unwrap().display(), "Sync done");
    }
}
