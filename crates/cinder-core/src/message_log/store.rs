//! What the message logger keeps, and how gateway events change it.
//!
//! Two parts:
//! - the *mirror*: recent messages as they arrived, in memory only, so a
//!   later delete or edit (which carries no text, or only the new text) can
//!   be matched with what the message said;
//! - the *log*: messages that were deleted or edited. This is what the user
//!   sees, and the only part that may be saved to disk (if they choose).
//!
//! Nothing here writes message text to Cinder's log file.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::Path;

/// Messages remembered so a later delete or edit can be matched.
pub(crate) const MIRROR_MAX: usize = 20_000;
/// Deleted and edited messages kept in the log.
pub(crate) const LOG_MAX: usize = 2_000;
/// Messages whose whole JSON is kept (memory only), so a deleted one can be
/// shown again in the chat, in red.
pub(crate) const RAW_MAX: usize = 5_000;

/// Which kind of gateway event a payload is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Kind {
    Create,
    Update,
    /// `MESSAGE_DELETE` (`id`) and `MESSAGE_DELETE_BULK` (`ids`).
    Delete,
    Ready,
    Guild,
    /// A channel or thread object.
    Channel,
    /// `THREAD_LIST_SYNC`.
    Threads,
    /// A frequent event that's only a chance to act on Discord's thread.
    Tick,
    /// Not an event: the request your own message deletes go through.
    LocalDelete,
}

/// A message's text before an edit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edit {
    pub content: String,
    /// When it changed (ms since the Unix epoch).
    pub at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub id: u64,
    pub channel_id: u64,
    #[serde(default)]
    pub guild_id: Option<u64>,
    /// Channel and server names when the message was logged, if known.
    #[serde(default)]
    pub channel: Option<String>,
    #[serde(default)]
    pub guild: Option<String>,
    pub author: String,
    pub author_id: u64,
    pub content: String,
    #[serde(default)]
    pub attachments: Vec<String>,
    /// What else the message held: stickers, embeds, a forwarded message, a
    /// poll (one line each).
    #[serde(default)]
    pub extras: Vec<String>,
    /// When it was sent (ms since the Unix epoch).
    #[serde(default)]
    pub sent: Option<i64>,
    /// Earlier versions, oldest first.
    #[serde(default)]
    pub edits: Vec<Edit>,
    #[serde(default)]
    pub deleted_at: Option<i64>,
    /// The last time it was deleted or edited: the log's order.
    pub last: i64,
}

#[derive(Debug, Default)]
struct Names {
    guilds: HashMap<u64, String>,
    /// Channel -> (name, server).
    channels: HashMap<u64, (String, Option<u64>)>,
}

#[derive(Debug, Default)]
pub(crate) struct Store {
    mirror: HashMap<u64, Entry>,
    order: VecDeque<u64>,
    log: HashMap<u64, Entry>,
    /// The latest JSON of recent messages (see [`RAW_MAX`]).
    raw: HashMap<u64, Vec<u8>>,
    raw_order: VecDeque<u64>,
    names: Names,
    /// Bumped on every change to the log.
    pub generation: u64,
    /// The log changed since it was last saved.
    pub dirty: bool,
}

/// A snowflake, sent as a string (or, rarely, a number).
fn snowflake(v: &Value) -> Option<u64> {
    match v {
        Value::String(s) => s.parse().ok(),
        Value::Number(n) => n.as_u64(),
        _ => None,
    }
}

fn text(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| !s.is_empty())
}

/// `2026-12-16T19:30:12.345000+00:00` -> ms since the Unix epoch.
pub(crate) fn parse_time(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    let num = |r: std::ops::Range<usize>| -> Option<i64> {
        std::str::from_utf8(b.get(r)?).ok()?.parse().ok()
    };
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, mi, sec) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if b.get(4) != Some(&b'-') || b.get(10) != Some(&b'T') {
        return None;
    }
    let mut i = 19;
    let mut ms = 0i64;
    if b.get(i) == Some(&b'.') {
        i += 1;
        let start = i;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        let frac = &s[start..i];
        let first3: String = frac.chars().chain("000".chars()).take(3).collect();
        ms = first3.parse().ok()?;
    }
    let offset_min = match b.get(i) {
        Some(b'Z') | None => 0,
        Some(&sign @ (b'+' | b'-')) => {
            let oh = num(i + 1..i + 3)?;
            let om = num(i + 4..i + 6)?;
            let o = oh * 60 + om;
            if sign == b'-' {
                -o
            } else {
                o
            }
        }
        _ => return None,
    };
    // Days from 1970-01-01 to y-mo-d (proleptic Gregorian).
    let (y, m) = if mo <= 2 {
        (y - 1, mo + 9)
    } else {
        (y, mo - 3)
    };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * m + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + h * 3600 + mi * 60 + sec - offset_min * 60;
    Some(secs * 1000 + ms)
}

/// The people a message mentions: id -> the name Discord shows.
fn mentioned(v: &Value) -> HashMap<u64, String> {
    v["mentions"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|u| {
                    let name = text(&u["member"]["nick"])
                        .or_else(|| text(&u["global_name"]))
                        .or_else(|| text(&u["username"]))?;
                    Some((snowflake(&u["id"])?, name.to_string()))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Discord's markup made readable: `<@id>`/`<@!id>` become `@name` (for the
/// people the message mentions), `<@&id>` `@role`, `<:name:id>` and
/// `<a:name:id>` `:name:`. Anything else stays as written.
pub(crate) fn readable(s: &str, people: &HashMap<u64, String>) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        let tail = &rest[open..];
        let Some(close) = tail.find('>') else {
            out.push_str(tail);
            return out;
        };
        let inner = &tail[1..close];
        let id = |t: &str| t.parse::<u64>().ok();
        let replaced = if let Some(r) = inner.strip_prefix("@&") {
            id(r).map(|_| "@role".to_string())
        } else if let Some(r) = inner.strip_prefix('@') {
            let r = r.strip_prefix('!').unwrap_or(r);
            id(r).map(|n| match people.get(&n) {
                Some(name) => format!("@{name}"),
                None => "@someone".to_string(),
            })
        } else if let Some(r) = inner.strip_prefix("a:").or_else(|| inner.strip_prefix(':')) {
            r.rsplit_once(':')
                .filter(|(name, n)| !name.is_empty() && id(n).is_some())
                .map(|(name, _)| format!(":{name}:"))
        } else {
            None
        };
        match replaced {
            Some(r) => out.push_str(&r),
            None => out.push_str(&tail[..=close]),
        }
        rest = &tail[close + 1..];
    }
    out.push_str(rest);
    out
}

/// Stickers, embeds, a forwarded message and a poll, one line each.
fn extras(v: &Value) -> Vec<String> {
    const MAX: usize = 300;
    let short = |s: &str| -> String {
        let s = s.trim();
        match s.char_indices().nth(MAX) {
            Some((i, _)) => format!("{}…", &s[..i]),
            None => s.to_string(),
        }
    };
    let mut out = Vec::new();
    for st in v["sticker_items"].as_array().into_iter().flatten() {
        if let Some(name) = text(&st["name"]) {
            out.push(format!("Sticker: {name}"));
        }
    }
    for em in v["embeds"].as_array().into_iter().flatten() {
        let what = text(&em["title"])
            .or_else(|| text(&em["description"]))
            .or_else(|| text(&em["url"]));
        if let Some(w) = what {
            out.push(format!("Embed: {}", short(w)));
        }
    }
    for snap in v["message_snapshots"].as_array().into_iter().flatten() {
        let m = &snap["message"];
        let people = mentioned(m);
        if let Some(c) = text(&m["content"]) {
            out.push(format!("Forwarded: {}", short(&readable(c, &people))));
        }
        for a in m["attachments"].as_array().into_iter().flatten() {
            if let Some(f) = text(&a["filename"]) {
                out.push(format!("Forwarded attachment: {f}"));
            }
        }
    }
    if let Some(q) = text(&v["poll"]["question"]["text"]) {
        out.push(format!("Poll: {}", short(q)));
    }
    out
}

/// The name Discord shows for a message's author.
fn author_name(v: &Value) -> String {
    text(&v["member"]["nick"])
        .or_else(|| text(&v["author"]["global_name"]))
        .or_else(|| text(&v["author"]["username"]))
        .unwrap_or("Unknown")
        .to_string()
}

impl Store {
    /// Apply one gateway event's JSON. `now` is in ms since the Unix epoch;
    /// `channel` is the name of a message's channel, if Discord had one.
    pub(crate) fn ingest(
        &mut self,
        kind: Kind,
        json: &[u8],
        now: i64,
        channel: Option<&str>,
    ) -> Result<(), String> {
        let v: Value = serde_json::from_slice(json).map_err(|e| format!("not JSON: {e}"))?;
        // A whole gateway frame ({"op","t","d"}): its event is under "d".
        let v = match (v.get("op"), v.get("d")) {
            (Some(_), Some(d)) if d.is_object() => d.clone(),
            _ => v,
        };
        if !v.is_object() {
            return Err("not a JSON object".into());
        }
        match kind {
            Kind::Create => self.on_create(&v, channel),
            Kind::Update => self.on_update(&v, now),
            Kind::Delete => self.on_delete(&v, now),
            Kind::Ready => self.on_ready(&v),
            Kind::Guild => self.on_guild(&v),
            Kind::Channel => self.on_channel(&v),
            Kind::Threads => self.on_threads(&v),
            Kind::Tick | Kind::LocalDelete => {}
        }
        if matches!(
            kind,
            Kind::Ready | Kind::Guild | Kind::Channel | Kind::Threads
        ) {
            self.fill_names();
        }
        Ok(())
    }

    fn message(v: &Value) -> Option<Entry> {
        let id = snowflake(&v["id"])?;
        let channel_id = snowflake(&v["channel_id"])?;
        let attachments = v["attachments"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| text(&x["filename"]).map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        Some(Entry {
            id,
            channel_id,
            guild_id: snowflake(&v["guild_id"]),
            channel: None,
            guild: None,
            author: author_name(v),
            author_id: snowflake(&v["author"]["id"]).unwrap_or(0),
            content: readable(v["content"].as_str().unwrap_or_default(), &mentioned(v)),
            attachments,
            extras: extras(v),
            sent: v["timestamp"].as_str().and_then(parse_time),
            edits: Vec::new(),
            deleted_at: None,
            last: 0,
        })
    }

    fn remember(&mut self, e: Entry) {
        let id = e.id;
        if self.mirror.insert(id, e).is_none() {
            self.order.push_back(id);
        }
        while self.mirror.len() > MIRROR_MAX {
            match self.order.pop_front() {
                Some(old) => {
                    self.mirror.remove(&old);
                }
                None => break,
            }
        }
        // Ids removed by deletes stay in `order` until they reach the front.
        if self.order.len() > MIRROR_MAX * 2 {
            let mirror = &self.mirror;
            self.order.retain(|id| mirror.contains_key(id));
        }
    }

    fn keep_raw(&mut self, id: u64, v: &Value) {
        let Ok(json) = serde_json::to_vec(v) else {
            return;
        };
        if self.raw.insert(id, json).is_none() {
            self.raw_order.push_back(id);
        }
        while self.raw.len() > RAW_MAX {
            match self.raw_order.pop_front() {
                Some(old) => {
                    self.raw.remove(&old);
                }
                None => break,
            }
        }
        if self.raw_order.len() > RAW_MAX * 2 {
            let raw = &self.raw;
            self.raw_order.retain(|id| raw.contains_key(id));
        }
    }

    /// The latest JSON of message `id`, if it's recent enough to be kept.
    pub(crate) fn raw(&self, id: u64) -> Option<&Vec<u8>> {
        self.raw.get(&id)
    }

    /// Done with message `id`'s JSON (it's shown in the chat as deleted now).
    pub(crate) fn drop_raw(&mut self, id: u64) {
        self.raw.remove(&id);
    }

    fn on_create(&mut self, v: &Value, channel: Option<&str>) {
        if let Some(id) = snowflake(&v["id"]) {
            self.keep_raw(id, v);
        }
        if let Some(e) = Self::message(v) {
            if let Some(name) = channel.filter(|n| !n.is_empty()) {
                self.names
                    .channels
                    .insert(e.channel_id, (name.to_string(), e.guild_id));
            }
            self.remember(e);
        }
    }

    fn on_update(&mut self, v: &Value, now: i64) {
        let Some(id) = snowflake(&v["id"]) else {
            return;
        };
        // A whole message (Discord sends those now): the latest JSON to show
        // again if it's deleted.
        if v["author"].is_object() && v["channel_id"].is_string() {
            self.keep_raw(id, v);
        }
        let Some(new) = v["content"].as_str() else {
            // Embeds unfurling, pins, and the like: the text didn't change.
            return;
        };
        let Some(seen) = self.mirror.get_mut(&id) else {
            // Sent before Cinder was watching: remember it from here on.
            if v["author"].is_object() {
                if let Some(e) = Self::message(v) {
                    self.remember(e);
                }
            }
            return;
        };
        let new = readable(new, &mentioned(v));
        if seen.content == new {
            return;
        }
        let old = std::mem::replace(&mut seen.content, new);
        seen.edits.push(Edit {
            content: old,
            at: now,
        });
        if let Some(a) = v["attachments"].as_array() {
            seen.attachments = a
                .iter()
                .filter_map(|x| text(&x["filename"]).map(str::to_string))
                .collect();
        }
        let entry = seen.clone();
        self.log_entry(entry, now);
    }

    fn on_delete(&mut self, v: &Value, now: i64) {
        let ids: Vec<u64> = match v["ids"].as_array() {
            Some(a) => a.iter().filter_map(snowflake).collect(),
            None => snowflake(&v["id"]).into_iter().collect(),
        };
        for id in ids {
            let found = self
                .mirror
                .remove(&id)
                .or_else(|| self.log.get(&id).cloned());
            if let Some(mut e) = found {
                e.deleted_at = Some(now);
                self.log_entry(e, now);
            }
        }
    }

    /// Put `e` in the log (replacing an older copy), with names filled in.
    fn log_entry(&mut self, mut e: Entry, now: i64) {
        e.last = now;
        let known = self.names.channels.get(&e.channel_id);
        if let Some((name, guild)) = known {
            e.channel = Some(name.clone());
            if e.guild_id.is_none() {
                e.guild_id = *guild;
            }
        }
        if let Some(g) = e.guild_id.and_then(|g| self.names.guilds.get(&g)) {
            e.guild = Some(g.clone());
        }
        if let Some(prev) = self.log.get(&e.id) {
            e.channel = e.channel.or_else(|| prev.channel.clone());
            e.guild = e.guild.or_else(|| prev.guild.clone());
        }
        self.log.insert(e.id, e);
        while self.log.len() > LOG_MAX {
            let oldest = self.log.values().min_by_key(|e| e.last).map(|e| e.id);
            match oldest {
                Some(id) => {
                    self.log.remove(&id);
                }
                None => break,
            }
        }
        self.changed();
    }

    /// Name log entries that were logged before their names were known.
    fn fill_names(&mut self) {
        let mut any = false;
        for e in self.log.values_mut() {
            if e.channel.is_none() {
                if let Some((name, guild)) = self.names.channels.get(&e.channel_id) {
                    e.channel = Some(name.clone());
                    e.guild_id = e.guild_id.or(*guild);
                    any = true;
                }
            }
            if e.guild.is_none() {
                if let Some(g) = e.guild_id.and_then(|g| self.names.guilds.get(&g)) {
                    e.guild = Some(g.clone());
                    any = true;
                }
            }
        }
        if any {
            self.changed();
        }
    }

    fn changed(&mut self) {
        self.generation += 1;
        self.dirty = true;
    }

    fn add_channel(&mut self, c: &Value, guild: Option<u64>, users: &HashMap<u64, String>) {
        let Some(id) = snowflake(&c["id"]) else {
            return;
        };
        let guild = guild.or_else(|| snowflake(&c["guild_id"]));
        let name = text(&c["name"]).map(str::to_string).or_else(|| {
            // A DM: named after the people in it.
            let mut who: Vec<String> = Vec::new();
            if let Some(r) = c["recipients"].as_array() {
                who.extend(r.iter().filter_map(|u| {
                    text(&u["global_name"])
                        .or_else(|| text(&u["username"]))
                        .map(str::to_string)
                }));
            }
            if let Some(r) = c["recipient_ids"].as_array() {
                who.extend(
                    r.iter()
                        .filter_map(snowflake)
                        .filter_map(|u| users.get(&u).cloned()),
                );
            }
            (!who.is_empty()).then(|| who.join(", "))
        });
        if let Some(name) = name {
            self.names.channels.insert(id, (name, guild));
        }
    }

    fn add_guild(&mut self, g: &Value) {
        let Some(id) = snowflake(&g["id"]) else {
            return;
        };
        if let Some(name) = text(&g["name"]).or_else(|| text(&g["properties"]["name"])) {
            self.names.guilds.insert(id, name.to_string());
        }
        let none = HashMap::new();
        for key in ["channels", "threads"] {
            if let Some(list) = g[key].as_array() {
                for c in list {
                    self.add_channel(c, Some(id), &none);
                }
            }
        }
    }

    fn on_ready(&mut self, v: &Value) {
        let users: HashMap<u64, String> = v["users"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|u| {
                        let name = text(&u["global_name"]).or_else(|| text(&u["username"]))?;
                        Some((snowflake(&u["id"])?, name.to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        if let Some(gs) = v["guilds"].as_array() {
            for g in gs {
                self.add_guild(g);
            }
        }
        if let Some(cs) = v["private_channels"].as_array() {
            for c in cs {
                self.add_channel(c, None, &users);
            }
        }
    }

    fn on_guild(&mut self, v: &Value) {
        self.add_guild(v);
    }

    fn on_channel(&mut self, v: &Value) {
        self.add_channel(v, None, &HashMap::new());
    }

    fn on_threads(&mut self, v: &Value) {
        let guild = snowflake(&v["guild_id"]);
        if let Some(ts) = v["threads"].as_array() {
            for t in ts {
                self.add_channel(t, guild, &HashMap::new());
            }
        }
    }

    /// The log, newest first.
    pub(crate) fn entries(&self) -> Vec<Entry> {
        let mut out: Vec<Entry> = self.log.values().cloned().collect();
        out.sort_by(|a, b| b.last.cmp(&a.last).then(b.id.cmp(&a.id)));
        out
    }

    #[cfg(test)]
    pub(crate) fn log_len(&self) -> usize {
        self.log.len()
    }

    pub(crate) fn remove(&mut self, id: u64) {
        if self.log.remove(&id).is_some() {
            self.changed();
        }
    }

    pub(crate) fn clear_log(&mut self) {
        if !self.log.is_empty() {
            self.log.clear();
            self.changed();
        }
    }

    /// Forget every remembered message (the log stays).
    pub(crate) fn forget_mirror(&mut self) {
        self.mirror.clear();
        self.order.clear();
        self.raw.clear();
        self.raw_order.clear();
    }

    pub(crate) fn mirror_len(&self) -> usize {
        self.mirror.len()
    }

    /// Replace the log with entries read from disk.
    pub(crate) fn load(&mut self, entries: Vec<Entry>) {
        self.log = entries.into_iter().map(|e| (e.id, e)).collect();
        self.generation += 1;
        self.dirty = false;
    }
}

#[derive(Serialize, Deserialize)]
struct File {
    version: u32,
    entries: Vec<Entry>,
}

/// Save the log (atomically: a temp file, then a rename).
pub(crate) fn save_to(path: &Path, entries: &[Entry]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let data = serde_json::to_vec(&File {
        version: 1,
        entries: entries.to_vec(),
    })
    .map_err(io::Error::other)?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, path)
}

/// The saved log; empty if there is none or it can't be read.
pub(crate) fn load_from(path: &Path) -> Vec<Entry> {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice::<File>(&b).ok())
        .map(|f| f.entries)
        .unwrap_or_default()
}

/// A message's JSON, changed to show it was deleted: its text in red (an
/// `ansi` code block, which Discord colours), everything else as it was.
/// Discord's markup inside is made readable first, since a code block shows
/// it literally.
pub(crate) fn red_update(raw: &[u8]) -> Option<Vec<u8>> {
    let mut v: Value = serde_json::from_slice(raw).ok()?;
    if !v.is_object() || !v["id"].is_string() || !v["channel_id"].is_string() {
        return None;
    }
    let people = mentioned(&v);
    let content = v["content"].as_str().unwrap_or_default();
    let text = if content.trim().is_empty() {
        "(deleted)".to_string()
    } else {
        readable(content, &people)
    };
    // A ``` inside would end the block early.
    let text = text.replace("```", "`\u{200b}`\u{200b}`");
    v["content"] = Value::String(format!("```ansi\n\u{1b}[31m{text}\u{1b}[0m\n```"));
    serde_json::to_vec(&v).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create(s: &mut Store, id: u64, content: &str) {
        let j = format!(
            r#"{{"id":"{id}","channel_id":"10","guild_id":"1","content":"{content}",
               "author":{{"id":"7","username":"sam","global_name":"Sam"}},
               "timestamp":"2026-12-16T19:30:12.345000+00:00",
               "attachments":[{{"filename":"cat.png"}}]}}"#
        );
        s.ingest(Kind::Create, j.as_bytes(), 0, None).unwrap();
    }

    #[test]
    fn times_parse() {
        assert_eq!(parse_time("1970-01-01T00:00:00+00:00"), Some(0));
        assert_eq!(parse_time("1970-01-01T00:00:01.5Z"), Some(1500));
        assert_eq!(parse_time("1970-01-01T01:00:00+01:00"), Some(0));
        assert_eq!(
            parse_time("2026-12-16T19:30:12.345000+00:00"),
            Some(1_797_449_412_345)
        );
        assert_eq!(parse_time("nope"), None);
    }

    #[test]
    fn a_deleted_message_is_logged_with_its_text() {
        let mut s = Store::default();
        s.ingest(
            Kind::Guild,
            br#"{"id":"1","name":"Nosniy","channels":[{"id":"10","name":"general"}]}"#,
            0,
            None,
        )
        .unwrap();
        create(&mut s, 100, "hello");
        assert_eq!(s.log_len(), 0, "nothing happened to it yet");
        s.ingest(
            Kind::Delete,
            br#"{"id":"100","channel_id":"10"}"#,
            5000,
            None,
        )
        .unwrap();
        let e = &s.entries()[0];
        assert_eq!(
            (e.content.as_str(), e.author.as_str(), e.deleted_at),
            ("hello", "Sam", Some(5000))
        );
        assert_eq!(e.channel.as_deref(), Some("general"));
        assert_eq!(e.guild.as_deref(), Some("Nosniy"));
        assert_eq!(e.attachments, vec!["cat.png".to_string()]);
        assert_eq!(e.sent, Some(1_797_449_412_345));
        assert_eq!(s.mirror_len(), 0);
    }

    #[test]
    fn edits_keep_the_old_text_and_a_later_delete_keeps_them() {
        let mut s = Store::default();
        create(&mut s, 100, "first");
        s.ingest(
            Kind::Update,
            br#"{"id":"100","channel_id":"10","content":"second"}"#,
            10,
            None,
        )
        .unwrap();
        // An embed unfurl: no content, nothing to log.
        s.ingest(
            Kind::Update,
            br#"{"id":"100","channel_id":"10","embeds":[]}"#,
            11,
            None,
        )
        .unwrap();
        // Same text again: not an edit.
        s.ingest(
            Kind::Update,
            br#"{"id":"100","channel_id":"10","content":"second"}"#,
            12,
            None,
        )
        .unwrap();
        let e = &s.entries()[0];
        assert_eq!(e.content, "second");
        assert_eq!(
            e.edits,
            vec![Edit {
                content: "first".into(),
                at: 10
            }]
        );
        assert_eq!(e.deleted_at, None);
        s.ingest(Kind::Delete, br#"{"id":"100","channel_id":"10"}"#, 20, None)
            .unwrap();
        let e = &s.entries()[0];
        assert_eq!((e.deleted_at, e.edits.len()), (Some(20), 1));
        assert_eq!(s.log_len(), 1);
    }

    #[test]
    fn bulk_deletes_and_unknown_messages() {
        let mut s = Store::default();
        create(&mut s, 1, "a");
        create(&mut s, 2, "b");
        s.ingest(
            Kind::Delete,
            br#"{"ids":["1","2","3"],"channel_id":"10"}"#,
            9,
            None,
        )
        .unwrap();
        assert_eq!(
            s.log_len(),
            2,
            "3 was never seen, so there's nothing to show"
        );
        assert!(s.ingest(Kind::Delete, b"not json", 9, None).is_err());
        // A whole frame works too.
        create(&mut s, 4, "d");
        s.ingest(
            Kind::Delete,
            br#"{"op":0,"t":"MESSAGE_DELETE","d":{"id":"4"}}"#,
            9,
            None,
        )
        .unwrap();
        assert_eq!(s.log_len(), 3);
    }

    #[test]
    fn channel_names_from_discord_and_readable_text() {
        let mut s = Store::default();
        let j = br#"{"id":"5","channel_id":"10","guild_id":"1",
            "content":"hi <@7> and <@!8>, <@&9> <:pog:123> <a:dance:456> <#10> <b>",
            "mentions":[{"id":"7","username":"sam","global_name":"Sam"},
                        {"id":"8","username":"x","member":{"nick":"Nick"}}],
            "author":{"id":"2","username":"me"},
            "sticker_items":[{"name":"wave"}],
            "embeds":[{"title":"A link"}],
            "message_snapshots":[{"message":{"content":"fwd <@7>","attachments":[{"filename":"a.png"}]}}],
            "poll":{"question":{"text":"pizza?"}}}"#;
        s.ingest(Kind::Create, j, 0, Some("general")).unwrap();
        s.ingest(Kind::Delete, br#"{"id":"5","channel_id":"10"}"#, 1, None)
            .unwrap();
        let e = &s.entries()[0];
        assert_eq!(e.channel.as_deref(), Some("general"));
        assert_eq!(
            e.content,
            "hi @Sam and @Nick, @role :pog: :dance: <#10> <b>"
        );
        assert_eq!(
            e.extras,
            vec![
                "Sticker: wave".to_string(),
                "Embed: A link".into(),
                "Forwarded: fwd @someone".into(),
                "Forwarded attachment: a.png".into(),
                "Poll: pizza?".into(),
            ]
        );
    }

    #[test]
    fn deleted_messages_turn_red_and_keep_the_rest() {
        let raw = br#"{"id":"5","channel_id":"10","guild_id":"1","content":"hi <@7> ```x```",
            "mentions":[{"id":"7","username":"sam"}],"author":{"id":"2","username":"me"},
            "attachments":[{"filename":"a.png"}],"edited_timestamp":null}"#;
        let out: Value = serde_json::from_slice(&red_update(raw).unwrap()).unwrap();
        assert_eq!(
            out["content"],
            "```ansi\n\u{1b}[31mhi @sam `\u{200b}`\u{200b}`x`\u{200b}`\u{200b}`\u{1b}[0m\n```"
        );
        assert_eq!(out["attachments"][0]["filename"], "a.png");
        assert_eq!(out["author"]["username"], "me");
        assert!(out["edited_timestamp"].is_null(), "no (edited) tag");
        // Only an attachment: still marked.
        let raw = br#"{"id":"5","channel_id":"10","content":""}"#;
        let out: Value = serde_json::from_slice(&red_update(raw).unwrap()).unwrap();
        assert!(out["content"].as_str().unwrap().contains("(deleted)"));
        assert_eq!(red_update(b"{}"), None);
    }

    #[test]
    fn raw_json_is_kept_for_recent_messages() {
        let mut s = Store::default();
        create(&mut s, 1, "a");
        let raw: Value = serde_json::from_slice(s.raw(1).unwrap()).unwrap();
        assert_eq!(raw["content"], "a");
        s.ingest(
            Kind::Update,
            br#"{"id":"1","channel_id":"10","content":"b","author":{"id":"7"}}"#,
            1,
            None,
        )
        .unwrap();
        let raw: Value = serde_json::from_slice(s.raw(1).unwrap()).unwrap();
        assert_eq!(raw["content"], "b", "the latest version");
        s.drop_raw(1);
        assert!(s.raw(1).is_none());
        for id in 0..(RAW_MAX as u64 + 10) {
            s.keep_raw(id, &serde_json::json!({"id": id.to_string()}));
        }
        assert_eq!(s.raw.len(), RAW_MAX);
    }

    #[test]
    fn names_that_arrive_later_fill_in() {
        let mut s = Store::default();
        create(&mut s, 100, "hello");
        s.ingest(Kind::Delete, br#"{"id":"100","channel_id":"10"}"#, 5, None)
            .unwrap();
        assert_eq!(s.entries()[0].channel, None);
        let g = s.generation;
        s.ingest(
            Kind::Guild,
            br#"{"id":"1","name":"Nosniy","channels":[{"id":"10","name":"general"}]}"#,
            6,
            None,
        )
        .unwrap();
        let e = &s.entries()[0];
        assert_eq!(
            (e.channel.as_deref(), e.guild.as_deref()),
            (Some("general"), Some("Nosniy"))
        );
        assert!(s.generation > g, "the panel redraws");
    }

    #[test]
    fn dm_names_come_from_the_people_in_them() {
        let mut s = Store::default();
        s.ingest(
            Kind::Ready,
            br#"{"users":[{"id":"7","username":"sam"}],
                 "guilds":[{"id":"1","properties":{"name":"Srv"},"channels":[{"id":"10","name":"general"}]}],
                 "private_channels":[{"id":"50","recipient_ids":["7"]}]}"#,
            0,
            None,
        )
        .unwrap();
        s.ingest(
            Kind::Create,
            br#"{"id":"9","channel_id":"50","content":"hi","author":{"id":"7","username":"sam"}}"#,
            0,
            None,
        )
        .unwrap();
        s.ingest(Kind::Delete, br#"{"id":"9","channel_id":"50"}"#, 1, None)
            .unwrap();
        let e = &s.entries()[0];
        assert_eq!(
            (e.channel.as_deref(), e.guild.as_deref()),
            (Some("sam"), None)
        );
    }

    #[test]
    fn the_mirror_and_log_stay_bounded() {
        let mut s = Store::default();
        for id in 0..(MIRROR_MAX as u64 + 50) {
            s.remember(Entry {
                id,
                channel_id: 1,
                guild_id: None,
                channel: None,
                guild: None,
                author: String::new(),
                author_id: 0,
                content: String::new(),
                attachments: vec![],
                extras: vec![],
                sent: None,
                edits: vec![],
                deleted_at: None,
                last: 0,
            });
        }
        assert_eq!(s.mirror_len(), MIRROR_MAX);
        assert!(!s.mirror.contains_key(&0), "the oldest went first");
        for id in 0..(LOG_MAX as u64 + 5) {
            let e = s.mirror.get(&(id + 50)).unwrap().clone();
            s.log_entry(e, id as i64);
        }
        assert_eq!(s.log_len(), LOG_MAX);
    }

    #[test]
    fn remove_clear_and_disk_round_trip() {
        let mut s = Store::default();
        create(&mut s, 1, "a");
        create(&mut s, 2, "b");
        s.ingest(Kind::Delete, br#"{"ids":["1","2"]}"#, 3, None)
            .unwrap();
        let g = s.generation;
        s.remove(1);
        assert!(s.generation > g);
        assert_eq!(s.log_len(), 1);

        let dir = std::env::temp_dir().join(format!("cinder-msglog-{}", std::process::id()));
        let path = dir.join("message-log.json");
        save_to(&path, &s.entries()).unwrap();
        let back = load_from(&path);
        assert_eq!(back, s.entries());
        let mut t = Store::default();
        t.load(back);
        assert_eq!(t.log_len(), 1);
        t.clear_log();
        assert_eq!(t.log_len(), 0);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(load_from(&path).is_empty());
    }
}
