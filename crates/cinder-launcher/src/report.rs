//! what the launcher is doing right now: the window draws it, the console gets lines

use std::sync::Mutex;

#[derive(Clone, Debug, PartialEq)]
pub enum End {
    Ok,
    Failed(String),
}

#[derive(Clone, Debug, Default)]
pub struct Status {
    pub title: String,
    pub detail: String,
    /// 0..1, None = still working, no idea how long
    pub progress: Option<f32>,
    /// changelog of what's being installed
    pub notes: Vec<String>,
    pub end: Option<End>,
}

static STATUS: Mutex<Status> = Mutex::new(Status {
    title: String::new(),
    detail: String::new(),
    progress: None,
    notes: Vec::new(),
    end: None,
});

fn with(f: impl FnOnce(&mut Status)) {
    f(&mut STATUS.lock().unwrap_or_else(|e| e.into_inner()));
}

pub fn get() -> Status {
    STATUS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// console only, for whoever runs it from a terminal
pub fn log(line: &str) {
    println!("{line}");
}

/// a new step: clears the detail line and the progress, notes stay
pub fn step(title: &str) {
    println!("{title}");
    with(|s| {
        s.title = title.to_string();
        s.detail.clear();
        s.progress = None;
    });
}

pub fn detail(text: &str) {
    println!("  {text}");
    with(|s| s.detail = text.to_string());
}

pub fn notes(lines: Vec<String>) {
    for l in &lines {
        println!("    {l}");
    }
    with(|s| s.notes = lines);
}

pub fn clear_notes() {
    with(|s| s.notes.clear());
}

/// download progress, window only (a line per chunk would flood a console)
pub fn progress(done: u64, total: u64) {
    let mb = |b: u64| b as f64 / 1_048_576.0;
    with(|s| {
        s.progress = Some(if total == 0 {
            0.0
        } else {
            (done as f64 / total as f64).clamp(0.0, 1.0) as f32
        });
        s.detail = format!("{:.1} of {:.1} MB", mb(done), mb(total));
    });
}

pub fn finish(result: &anyhow::Result<()>) {
    match result {
        Ok(()) => with(|s| s.end = Some(End::Ok)),
        Err(e) => {
            eprintln!("Error: {e:#}");
            with(|s| s.end = Some(End::Failed(format!("{e:#}"))));
        }
    }
}

/// changelog markdown to plain lines for the window
pub fn changelog_lines(text: &str, max: usize) -> Vec<String> {
    text.lines()
        .map(|l| {
            let l = l.trim();
            let l = l
                .strip_prefix("- ")
                .or_else(|| l.strip_prefix("* "))
                .unwrap_or(l);
            l.replace("**", "").replace("__", "").replace('`', "")
        })
        .filter(|l| !l.is_empty())
        .take(max)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changelogs_lose_their_markdown() {
        assert_eq!(
            changelog_lines(
                "- Updated **this and that**\r\n- update 2\r\n\r\n* `code` bit\n- four",
                3
            ),
            ["Updated this and that", "update 2", "code bit"]
        );
    }
}
