//! cards plugins put on their own page in cinder: a title, rows of text, maybe a button.
//! this keeps them, ui/app.rs draws them. they go when the plugin stops

use crate::notify::tidy;
use std::collections::BTreeMap;
use std::sync::Mutex;

pub(crate) const MAX_PER_PLUGIN: usize = 4;
pub(crate) const MAX_ROWS: usize = 200;
pub(crate) const CLICKED: &str = "cinder.page-click";
const MAX_TITLE: usize = 60;
const MAX_EMPTY: usize = 200;
const MAX_TEXT: usize = 200;
const MAX_DETAIL: usize = 80;
const MAX_BUTTON: usize = 30;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Row {
    pub text: String,
    pub detail: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Section {
    pub title: String,
    pub empty: String,
    pub rows: Vec<Row>,
    pub button: Option<String>,
}

/// plugin + its own id for the card
pub(crate) type Key = (String, u32);

static CARDS: Mutex<BTreeMap<Key, Section>> = Mutex::new(BTreeMap::new());

fn cards() -> std::sync::MutexGuard<'static, BTreeMap<Key, Section>> {
    CARDS.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn set(by: &str, id: u32, s: Section) -> Result<(), String> {
    if s.rows.len() > MAX_ROWS {
        return Err(format!("a card can have up to {MAX_ROWS} rows"));
    }
    let s = Section {
        title: tidy(&s.title, MAX_TITLE),
        empty: tidy(&s.empty, MAX_EMPTY),
        rows: s
            .rows
            .iter()
            .map(|r| Row {
                text: tidy(&r.text, MAX_TEXT),
                detail: tidy(&r.detail, MAX_DETAIL),
            })
            .collect(),
        button: s
            .button
            .map(|b| tidy(&b, MAX_BUTTON))
            .filter(|b| !b.is_empty()),
    };
    if s.title.is_empty() {
        return Err("a card needs a title".into());
    }
    let mut c = cards();
    let others = c.keys().filter(|k| k.0 == by && k.1 != id).count();
    if others >= MAX_PER_PLUGIN {
        return Err(format!("a plugin can have up to {MAX_PER_PLUGIN} cards"));
    }
    c.insert((by.to_string(), id), s);
    Ok(())
}

pub(crate) fn remove(by: &str, id: u32) {
    cards().remove(&(by.to_string(), id));
}

pub(crate) fn release(by: &str) {
    cards().retain(|k, _| k.0 != by);
}

/// this plugin's cards, by id
pub(crate) fn of(by: &str) -> Vec<(u32, Section)> {
    cards()
        .iter()
        .filter(|(k, _)| k.0 == by)
        .map(|(k, s)| (k.1, s.clone()))
        .collect()
}

/// on the ui thread
pub(crate) fn clicked(by: &str, id: u32) {
    if cards()
        .get(&(by.to_string(), id))
        .is_some_and(|s| s.button.is_some())
    {
        crate::plugins::emit_to(by, CLICKED, &format!("{{\"id\":{id}}}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_are_kept_tidy_and_per_plugin() {
        let row = |t: &str| Row {
            text: t.into(),
            detail: "now".into(),
        };
        let s = Section {
            title: "  History ".into(),
            empty: "Nothing yet".into(),
            rows: vec![row("a\nb"), row(&"x".repeat(300))],
            button: Some(" ".into()),
        };
        set("page-test", 1, s).unwrap();
        let got = of("page-test");
        assert_eq!(got[0].1.title, "History");
        assert_eq!(got[0].1.rows[0].text, "a b");
        assert!(got[0].1.rows[1].text.chars().count() <= MAX_TEXT);
        assert_eq!(got[0].1.button, None);
        let titled = |t: &str| Section {
            title: t.into(),
            ..Section::default()
        };
        assert!(set("page-test", 9, titled("")).is_err());
        for id in 2..=4 {
            set("page-test", id, titled("t")).unwrap();
        }
        assert!(set("page-test", 5, titled("t")).is_err(), "5th card");
        set("page-test", 4, titled("again")).unwrap();
        let many = Section {
            rows: vec![Row::default(); MAX_ROWS + 1],
            ..titled("t")
        };
        assert!(set("page-test", 1, many).is_err());
        remove("page-test", 4);
        assert_eq!(of("page-test").len(), 3);
        release("page-test");
        assert!(of("page-test").is_empty());
    }
}
