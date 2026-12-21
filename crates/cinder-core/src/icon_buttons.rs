//! icon buttons plugins add next to discord's own. like top_bar this only keeps the list,
//! buttons.rs draws them

use crate::notify::tidy;
use crate::top_bar::Key;
use std::collections::BTreeMap;
use std::sync::Mutex;

pub(crate) const MAX_PER_PLUGIN: usize = 3;
pub(crate) const CLICKED: &str = "cinder.button-click";
const MAX_TOOLTIP: usize = 100;
/// a family emoji is 7 characters joined into one
const MAX_ICON: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    MessageBox,
    TopBar,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Button {
    pub place: Place,
    pub icon: String,
    pub tooltip: Option<String>,
    pub active: bool,
}

static BUTTONS: Mutex<BTreeMap<Key, Button>> = Mutex::new(BTreeMap::new());

fn buttons() -> std::sync::MutexGuard<'static, BTreeMap<Key, Button>> {
    BUTTONS.lock().unwrap_or_else(|e| e.into_inner())
}

/// private use = windows' icon font
pub(crate) fn from_icon_font(icon: &str) -> bool {
    icon.chars()
        .next()
        .is_some_and(|c| ('\u{e000}'..='\u{f8ff}').contains(&c))
}

fn icon(s: &str) -> Result<String, String> {
    let s = tidy(s, 64);
    let n = s.chars().count();
    let several = from_icon_font(&s) && n > 1;
    if n == 0 || n > MAX_ICON || several || s.contains(' ') {
        return Err("a button's icon is one emoji or symbol".into());
    }
    Ok(s)
}

pub(crate) fn set(
    by: &str,
    id: u32,
    place: Place,
    symbol: &str,
    tooltip: Option<&str>,
    active: bool,
) -> Result<(), String> {
    let button = Button {
        place,
        icon: icon(symbol)?,
        tooltip: tooltip
            .map(|t| tidy(t, MAX_TOOLTIP))
            .filter(|t| !t.is_empty()),
        active,
    };
    crate::top_bar::find_places()
        .map_err(|e| format!("can't add buttons in this version of Discord: {e}"))?;
    let mut b = buttons();
    let others = b.keys().filter(|k| k.0 == by && k.1 != id).count();
    if others >= MAX_PER_PLUGIN {
        return Err(format!("a plugin can have up to {MAX_PER_PLUGIN} buttons"));
    }
    b.insert((by.to_string(), id), button);
    Ok(())
}

pub(crate) fn remove(by: &str, id: u32) {
    buttons().remove(&(by.to_string(), id));
}

pub(crate) fn release(by: &str) {
    buttons().retain(|k, _| k.0 != by);
}

pub(crate) fn in_use() -> bool {
    !buttons().is_empty()
}

/// by plugin, then by id
pub(crate) fn at(place: Place) -> Vec<(Key, Button)> {
    buttons()
        .iter()
        .filter(|(_, b)| b.place == place)
        .map(|(k, b)| (k.clone(), b.clone()))
        .collect()
}

/// on the buttons' thread. it may have gone by now
pub(crate) fn clicked(key: &Key) {
    if buttons().contains_key(key) {
        crate::plugins::emit_to(&key.0, CLICKED, &format!("{{\"id\":{}}}", key.1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_few_per_plugin_with_one_icon_each() {
        crate::top_bar::tests::pretend();
        let by = "button-test";
        let put = |id, icon: &str| set(by, id, Place::MessageBox, icon, Some("tip"), false);
        for i in [
            "\u{1f600}",
            "\u{e713}",
            "\u{2605}",
            "B",
            "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}",
        ] {
            put(1, i).unwrap();
        }
        for i in ["", "  ", "too long text", "a b", "\u{e713}\u{e714}"] {
            assert!(put(1, i).is_err(), "{i:?}");
        }
        put(2, "x").unwrap();
        set(by, 3, Place::TopBar, "x", None, true).unwrap();
        assert!(put(4, "x").is_err());
        put(2, "y").unwrap();
        let mine = |p| at(p).into_iter().filter(|(k, _)| k.0 == by).count();
        assert_eq!((mine(Place::MessageBox), mine(Place::TopBar)), (2, 1));
        remove(by, 2);
        assert_eq!(mine(Place::MessageBox), 1);
        release(by);
        assert_eq!((mine(Place::MessageBox), mine(Place::TopBar)), (0, 0));
    }
}
