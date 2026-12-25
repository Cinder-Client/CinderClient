//! in-app notifications: short cards that pop up over discord's window (buttons draws
//! them) and in cinder's own pages. cinder's own news and plugins' both come through
//! here. what they say never gets logged

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const MAX_TITLE: usize = 80;
const MAX_TEXT: usize = 200;
const MAX_SOURCE: usize = 40;
/// on screen at once, the rest wait
pub(crate) const SHOWN: usize = 3;
/// waiting ones past this get dropped, oldest first
const MAX_QUEUED: usize = 12;
/// fading in and out
pub(crate) const FADE: Duration = Duration::from_millis(180);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum Kind {
    #[default]
    Info,
    Success,
    Warning,
    Error,
}

impl Kind {
    fn lasts(self) -> Duration {
        match self {
            Kind::Info | Kind::Success => Duration::from_secs(5),
            Kind::Warning => Duration::from_secs(8),
            Kind::Error => Duration::from_secs(10),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Notice {
    pub id: u64,
    pub title: String,
    pub text: String,
    pub kind: Kind,
    /// a plugin's name, none = cinder itself
    pub source: Option<String>,
    /// when it went on screen, none = still waiting
    pub since: Option<Instant>,
    pub lasts: Duration,
}

impl Notice {
    /// 0..=1, for fading in and out
    pub(crate) fn opacity(&self, now: Instant) -> f32 {
        let Some(t) = self.since else { return 0.0 };
        let age = now.saturating_duration_since(t);
        let left = self.lasts.saturating_sub(age);
        let f = FADE.as_secs_f32();
        (age.as_secs_f32() / f)
            .min(left.as_secs_f32() / f)
            .clamp(0.0, 1.0)
    }
}

static QUEUE: Mutex<Vec<Notice>> = Mutex::new(Vec::new());
static NEXT: AtomicU64 = AtomicU64::new(1);

fn queue() -> std::sync::MutexGuard<'static, Vec<Notice>> {
    QUEUE.lock().unwrap_or_else(|p| p.into_inner())
}

/// shows a notice. the same one again while it's up just stays up longer
pub(crate) fn push(
    title: &str,
    text: &str,
    kind: Kind,
    source: Option<&str>,
) -> Result<u64, String> {
    let title = crate::notify::tidy(title, MAX_TITLE);
    if title.is_empty() {
        return Err("a notification needs a title".into());
    }
    let text = crate::notify::tidy(text, MAX_TEXT);
    let source = source
        .map(|s| crate::notify::tidy(s, MAX_SOURCE))
        .filter(|s| !s.is_empty());
    let mut q = queue();
    let now = Instant::now();
    q.retain(|n| !gone(n, now));
    if let Some(n) = q
        .iter_mut()
        .find(|n| n.title == title && n.text == text && n.source == source)
    {
        n.kind = kind;
        n.lasts = kind.lasts();
        if let Some(t) = n.since {
            // past the fade in, so it doesn't blink
            n.since = Some(t.max(now - FADE));
        }
        return Ok(n.id);
    }
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    q.push(Notice {
        id,
        title,
        text,
        kind,
        source,
        since: None,
        lasts: kind.lasts(),
    });
    while q.len() > MAX_QUEUED {
        let Some(i) = q.iter().position(|n| n.since.is_none()) else {
            break;
        };
        q.remove(i);
    }
    drop(q);
    // the thread that draws over discord, if nothing started it yet
    #[cfg(not(test))]
    if let Err(e) = crate::buttons::start_toasts() {
        log::warn!("notifications: can't show them over Discord ({e})");
    }
    Ok(id)
}

/// cinder's own
pub(crate) fn cinder(title: &str, text: &str, kind: Kind) {
    let _ = push(title, text, kind, None);
}

fn gone(n: &Notice, now: Instant) -> bool {
    n.since
        .is_some_and(|t| now.saturating_duration_since(t) >= n.lasts)
}

/// what's on screen now, oldest first. waiting ones move up as others go
pub(crate) fn showing() -> Vec<Notice> {
    let mut q = queue();
    let now = Instant::now();
    q.retain(|n| !gone(n, now));
    let up = q.iter().filter(|n| n.since.is_some()).count();
    for n in q
        .iter_mut()
        .filter(|n| n.since.is_none())
        .take(SHOWN.saturating_sub(up))
    {
        n.since = Some(now);
    }
    q.iter().filter(|n| n.since.is_some()).cloned().collect()
}

pub(crate) fn any() -> bool {
    !queue().is_empty()
}

/// clicked away: fades out now
pub(crate) fn dismiss(id: u64) {
    let mut q = queue();
    let now = Instant::now();
    if let Some(n) = q.iter_mut().find(|n| n.id == id) {
        match n.since {
            Some(t) => {
                let age = now.saturating_duration_since(t);
                n.lasts = n.lasts.min(age + FADE);
            }
            None => n.lasts = Duration::ZERO,
        }
    }
    q.retain(|n| !(n.since.is_none() && n.lasts.is_zero()));
}

#[cfg(test)]
pub(crate) fn clear() {
    queue().clear();
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// the queue is global, tests that use it take turns
    pub(crate) static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    #[test]
    fn notices_queue_show_and_go() {
        let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
        clear();
        assert!(push("  ", "x", Kind::Info, None).is_err(), "needs a title");
        let a = push("Theme applied", "Star", Kind::Success, None).unwrap();
        let again = push("Theme applied", "Star", Kind::Success, None).unwrap();
        assert_eq!(a, again, "the same one isn't shown twice");
        for i in 0..4 {
            push(&format!("n{i}"), "", Kind::Info, Some("My Plugin")).unwrap();
        }
        let up = showing();
        assert_eq!(up.len(), SHOWN, "three at a time");
        assert_eq!(up[0].id, a);
        assert_eq!(up[1].source.as_deref(), Some("My Plugin"));
        dismiss(a);
        std::thread::sleep(FADE + Duration::from_millis(30));
        let up = showing();
        assert!(up.iter().all(|n| n.id != a), "dismissed fades out");
        assert_eq!(up.len(), SHOWN, "a waiting one moved up");
        let long = "word ".repeat(100);
        let id = push(&long, &long, Kind::Error, None).unwrap();
        clear();
        assert!(!any());
        let _ = id;
        for _ in 0..30 {
            push(
                &format!("{}", NEXT.load(Ordering::Relaxed)),
                "",
                Kind::Info,
                None,
            )
            .unwrap();
        }
        assert!(queue().len() <= MAX_QUEUED, "old waiting ones get dropped");
        clear();
    }

    #[test]
    fn fades_in_and_out() {
        let now = Instant::now();
        let n = Notice {
            id: 1,
            title: "t".into(),
            text: String::new(),
            kind: Kind::Info,
            source: None,
            since: Some(now),
            lasts: Duration::from_secs(5),
        };
        assert_eq!(n.opacity(now), 0.0);
        assert_eq!(n.opacity(now + Duration::from_secs(2)), 1.0);
        assert!(n.opacity(now + Duration::from_millis(4950)) < 0.5);
        assert_eq!(n.opacity(now + Duration::from_secs(6)), 0.0);
        let waiting = Notice { since: None, ..n };
        assert_eq!(waiting.opacity(now), 0.0);
    }
}
