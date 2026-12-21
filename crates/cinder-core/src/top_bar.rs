//! text and buttons plugins put in discord's top bar. this only keeps the list,
//! buttons.rs draws it

use crate::notify::tidy;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

pub(crate) const MAX_PER_PLUGIN: usize = 3;
pub(crate) const CLICKED: &str = "cinder.top-bar-click";
const MAX_TEXT: usize = 40;
const MAX_TOOLTIP: usize = 100;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Item {
    pub text: String,
    pub tooltip: Option<String>,
    /// a pill in this colour, none = plain text
    pub color: Option<[u8; 3]>,
    pub button: bool,
    /// one of the icon buttons, text = its icon
    pub icon: bool,
    /// an icon button that's on
    pub active: bool,
}

/// plugin + its own id for the item
pub(crate) type Key = (String, u32);

struct Bar {
    /// plugins that asked for the top bar, it's followed while there are any
    users: BTreeSet<String>,
    items: BTreeMap<Key, Item>,
}

static BAR: Mutex<Bar> = Mutex::new(Bar {
    users: BTreeSet::new(),
    items: BTreeMap::new(),
});

fn bar() -> std::sync::MutexGuard<'static, Bar> {
    BAR.lock().unwrap_or_else(|e| e.into_inner())
}

fn color(s: &str) -> Result<[u8; 3], String> {
    let bad = || format!("\"{}\" isn't a #rrggbb colour", tidy(s, 20));
    let hex = s
        .strip_prefix('#')
        .filter(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(bad)?;
    let v = u32::from_str_radix(hex, 16).map_err(|_| bad())?;
    Ok([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

/// where discord has its own buttons, for the icon buttons too
pub(crate) fn find_places() -> Result<(), String> {
    #[cfg(test)]
    return tests::start();
    #[cfg(not(test))]
    crate::buttons::start()
}

/// finds the top bar and keeps following it for this plugin
pub(crate) fn open(by: &str) -> Result<(), String> {
    if bar().users.contains(by) {
        return Ok(());
    }
    find_places().map_err(|e| format!("can't use the top bar in this version of Discord: {e}"))?;
    bar().users.insert(by.to_string());
    Ok(())
}

pub(crate) fn set(
    by: &str,
    id: u32,
    text: &str,
    tooltip: Option<&str>,
    colour: Option<&str>,
    button: bool,
) -> Result<(), String> {
    let item = Item {
        text: tidy(text, MAX_TEXT),
        tooltip: tooltip
            .map(|t| tidy(t, MAX_TOOLTIP))
            .filter(|t| !t.is_empty()),
        color: colour.map(color).transpose()?,
        button,
        ..Item::default()
    };
    if item.text.is_empty() {
        return Err("a top bar item needs some text".into());
    }
    open(by)?;
    let mut b = bar();
    let key = (by.to_string(), id);
    let others = b.items.keys().filter(|k| k.0 == by && k.1 != id).count();
    if others >= MAX_PER_PLUGIN {
        return Err(format!(
            "a plugin can have up to {MAX_PER_PLUGIN} top bar items"
        ));
    }
    b.items.insert(key, item);
    Ok(())
}

pub(crate) fn remove(by: &str, id: u32) {
    bar().items.remove(&(by.to_string(), id));
}

pub(crate) fn release(by: &str) {
    let mut b = bar();
    b.users.remove(by);
    b.items.retain(|k, _| k.0 != by);
}

pub(crate) fn in_use() -> bool {
    !bar().users.is_empty()
}

/// by plugin, then by id
pub(crate) fn items() -> Vec<(Key, Item)> {
    bar()
        .items
        .iter()
        .map(|(k, i)| (k.clone(), i.clone()))
        .collect()
}

/// on the buttons' thread
pub(crate) fn clicked(key: &Key) {
    // it may have gone or turned into plain text by now
    if bar().items.get(key).is_some_and(|i| i.button) {
        crate::plugins::emit_to(&key.0, CLICKED, &format!("{{\"id\":{}}}", key.1));
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::Cell;

    thread_local!(static PRETEND: Cell<bool> = const { Cell::new(false) });

    /// there's no discord in tests, this thread acts as if its top bar was found
    pub(crate) fn pretend() {
        PRETEND.with(|p| p.set(true));
    }

    pub(crate) fn start() -> Result<(), String> {
        if PRETEND.with(|p| p.get()) {
            Ok(())
        } else {
            crate::buttons::start()
        }
    }

    pub(crate) fn of(by: &str) -> Vec<(u32, Item)> {
        items()
            .into_iter()
            .filter(|(k, _)| k.0 == by)
            .map(|(k, i)| (k.1, i))
            .collect()
    }

    #[test]
    fn each_plugin_has_its_own_few_items() {
        pretend();
        let (a, b) = ("bar-test-a", "bar-test-b");
        set(a, 2, "two\nlines", Some(" "), None, true).unwrap();
        set(a, 1, "one", None, Some("#23a55a"), false).unwrap();
        set(b, 1, "other", None, None, false).unwrap();
        let got = of(a);
        assert_eq!(got[0].0, 1);
        assert_eq!(got[0].1.color, Some([0x23, 0xa5, 0x5a]));
        assert_eq!(got[1].1.text, "two lines");
        assert_eq!(got[1].1.tooltip, None);
        // replacing one is fine when full, a 4th isn't
        set(a, 3, "three", None, None, false).unwrap();
        set(a, 3, "3", None, None, false).unwrap();
        assert!(set(a, 4, "four", None, None, false).is_err());
        remove(a, 3);
        assert_eq!(of(a).len(), 2);
        release(a);
        assert!(of(a).is_empty());
        assert_eq!(of(b).len(), 1);
        release(b);
    }

    #[test]
    fn bad_items_are_refused() {
        pretend();
        let by = "bar-test-bad";
        assert!(set(by, 1, "  ", None, None, false).is_err());
        for c in ["red", "#12345", "#12345g", "#1234567", "#+12345"] {
            assert!(set(by, 1, "x", None, Some(c), false).is_err(), "{c}");
        }
        assert!(of(by).is_empty());
    }
}
