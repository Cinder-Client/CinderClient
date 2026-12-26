//! servers, people and who's where, put together from gateway events. no discord calls
//! or windows in here
//!
//! READY has a list of servers. ones discord already had saved can come with just what
//! changed (data_mode "partial", changes under partial_updates), names and channels of
//! those get filled in from discord's memory (stored). roles can't, so a server says if
//! it's complete
//!
//! memory only. anything odd in an event is skipped, not an error

use crate::gateway::StoredChannel;
use serde_json::value::RawValue;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};

const MAX_PEOPLE: usize = 200_000;
const MAX_MEMBERS: usize = 20_000;
const FRIEND: u64 = 1;

pub(crate) const FRIENDS: &str = "friends";
pub(crate) const VOICE_MEMBERS: &str = "voice-members";
pub(crate) const SERVERS: &str = "servers";
pub(crate) const PLACE: &str = "current-channel";
/// new messages as they come, text included
pub(crate) const MESSAGES: &str = "messages";

pub(crate) const READY: &str = "cinder.data-ready";
pub(crate) const FRIEND_STATUS: &str = "cinder.friend-status";
pub(crate) const VOICE_JOINED: &str = "cinder.voice-member-joined";
pub(crate) const VOICE_LEFT: &str = "cinder.voice-member-left";
pub(crate) const MESSAGE: &str = "cinder.message";
/// a message's text for plugins, longer ones get cut
const MAX_MESSAGE: usize = 4000;
/// discord's flag for @silent messages
const SILENT: u64 = 1 << 12;
pub(crate) const PLACE_CHANGED: &str = "cinder.place-changed";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    Online,
    Idle,
    Dnd,
    Offline,
}

impl Status {
    fn of(s: &str) -> Status {
        match s {
            "online" => Status::Online,
            "idle" => Status::Idle,
            "dnd" => Status::Dnd,
            _ => Status::Offline,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Status::Online => "online",
            Status::Idle => "idle",
            Status::Dnd => "dnd",
            Status::Offline => "offline",
        }
    }
}

/// an event for plugins with `permission`, "friend" in it only for ones allowed to know
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct News {
    pub event: &'static str,
    pub permission: Option<&'static str>,
    pub data: Value,
}

fn ready_news() -> News {
    News {
        event: READY,
        permission: None,
        data: json!({}),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Person {
    pub id: u64,
    pub name: String,
    pub username: String,
    pub bot: bool,
    pub me: bool,
}

#[derive(Debug, Clone, Default)]
struct User {
    name: String,
    username: String,
    bot: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Channel {
    pub id: u64,
    pub name: String,
    pub kind: u16,
    pub parent: Option<u64>,
    pub position: i32,
}

pub(crate) fn kind_name(kind: u16) -> &'static str {
    match kind {
        0 => "text",
        1 => "dm",
        2 => "voice",
        3 => "group-dm",
        4 => "category",
        5 => "announcement",
        10..=12 => "thread",
        13 => "stage",
        15 | 16 => "forum",
        _ => "other",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Role {
    pub id: u64,
    pub name: String,
    pub color: u32,
    pub position: i32,
}

#[derive(Debug, Clone, Default)]
struct Member {
    nick: Option<String>,
    roles: Vec<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Voice {
    channel: u64,
    muted: bool,
    deafened: bool,
    streaming: bool,
    camera: bool,
}

#[derive(Debug, Default)]
struct Guild {
    name: Option<String>,
    owner: Option<u64>,
    members_count: Option<u32>,
    online: Option<u32>,
    boosts: Option<u32>,
    /// came whole at least once
    whole: bool,
    channels: BTreeMap<u64, Channel>,
    roles: BTreeMap<u64, Role>,
    members: HashMap<u64, Member>,
    voice: BTreeMap<u64, Voice>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Server {
    pub id: u64,
    pub name: String,
    pub owner: Option<u64>,
    pub members: Option<u32>,
    pub online: Option<u32>,
    pub boosts: Option<u32>,
    pub complete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MemberInfo {
    pub person: Person,
    pub nick: Option<String>,
    pub roles: Vec<u64>,
    pub status: Option<Status>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VoiceMember {
    pub person: Person,
    pub channel: u64,
    pub muted: bool,
    pub deafened: bool,
    pub streaming: bool,
    pub camera: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Place {
    pub server: Option<(u64, String)>,
    pub channel: u64,
    pub name: Option<String>,
    pub kind: &'static str,
}

#[derive(Debug, Default)]
pub(crate) struct World {
    /// discord's startup data went by (or it resumed without any)
    started: bool,
    /// a missing friend status means offline
    presences: bool,
    me: Option<u64>,
    users: HashMap<u64, User>,
    guilds: BTreeMap<u64, Guild>,
    friends: BTreeSet<u64>,
    status: HashMap<u64, Status>,
    /// private channels: name, kind
    dms: HashMap<u64, (String, u16)>,
    open: Option<u64>,
    /// mine, from my sessions
    my_status: Option<Status>,
}

fn id(v: &Value) -> Option<u64> {
    match v {
        Value::String(s) => s.parse().ok(),
        Value::Number(n) => n.as_u64(),
        _ => None,
    }
}

fn text(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| !s.trim().is_empty())
}

fn count(v: &Value) -> Option<u32> {
    v.as_u64().and_then(|n| u32::try_from(n).ok())
}

fn list(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}

fn yes(v: &Value) -> bool {
    v.as_bool().unwrap_or(false)
}

fn user_id(v: &Value) -> Option<u64> {
    id(&v["user"]["id"]).or_else(|| id(&v["user_id"]))
}

fn channel(v: &Value) -> Option<Channel> {
    Some(Channel {
        id: id(&v["id"])?,
        name: text(&v["name"])?.to_string(),
        kind: v["type"].as_u64().unwrap_or(0) as u16,
        parent: id(&v["parent_id"]),
        position: v["position"].as_i64().unwrap_or(0) as i32,
    })
}

fn role(v: &Value) -> Option<Role> {
    let color = v["color"]
        .as_u64()
        .or_else(|| v["colors"]["primary_color"].as_u64());
    Some(Role {
        id: id(&v["id"])?,
        name: text(&v["name"])?.to_string(),
        color: color.unwrap_or(0) as u32 & 0xff_ffff,
        position: v["position"].as_i64().unwrap_or(0) as i32,
    })
}

type Raw<'a> = HashMap<String, &'a RawValue>;

fn raw_fields(json: &[u8]) -> Option<Raw<'_>> {
    let f: Raw = serde_json::from_slice(json).ok()?;
    // a whole gateway frame ({"op","t","d"}), the event is under "d"
    match (f.contains_key("op"), f.get("d")) {
        (true, Some(d)) => serde_json::from_str(d.get()).ok(),
        _ => Some(f),
    }
}

fn items<'a>(f: &Raw<'a>, key: &str) -> Vec<&'a RawValue> {
    f.get(key)
        .and_then(|r| serde_json::from_str(r.get()).ok())
        .unwrap_or_default()
}

fn value(r: &RawValue) -> Value {
    serde_json::from_str(r.get()).unwrap_or_default()
}

/// what's known, for the log. just numbers
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Counts {
    pub servers: usize,
    pub partial: usize,
    pub named: usize,
    pub channels: usize,
    pub roles: usize,
    pub friends: usize,
    pub statuses: usize,
    pub in_voice: usize,
}

impl World {
    pub(crate) fn event(&mut self, name: &str, json: &[u8]) -> Vec<News> {
        let mut news = Vec::new();
        if name == "READY" {
            if self.ready(json) {
                news.push(ready_news());
            }
            return news;
        }
        let Ok(v) = serde_json::from_slice::<Value>(json) else {
            return news;
        };
        let guild = id(&v["guild_id"]);
        match name {
            "READY_SUPPLEMENTAL" => self.supplemental(&v),
            "RESUMED" => {
                if !std::mem::replace(&mut self.started, true) {
                    news.push(ready_news());
                }
            }
            "GUILD_CREATE" | "GUILD_UPDATE" | "INITIAL_GUILD" => {
                self.guild(&v, name == "GUILD_UPDATE")
            }
            "GUILD_DELETE" => {
                // unavailable = an outage, i'm still in it
                if let Some(g) = id(&v["id"]).filter(|_| !yes(&v["unavailable"])) {
                    self.guilds.remove(&g);
                }
            }
            "GUILD_ROLE_CREATE" | "GUILD_ROLE_UPDATE" => {
                if let (Some(g), Some(r)) = (self.known(guild), role(&v["role"])) {
                    g.roles.insert(r.id, r);
                }
            }
            "GUILD_ROLE_DELETE" => {
                if let (Some(g), Some(r)) = (self.known(guild), id(&v["role_id"])) {
                    g.roles.remove(&r);
                }
            }
            "CHANNEL_CREATE" | "CHANNEL_UPDATE" if guild.is_none() => self.dm(&v),
            "CHANNEL_CREATE" | "CHANNEL_UPDATE" => {
                if let (Some(g), Some(c)) = (self.known(guild), channel(&v)) {
                    g.channels.insert(c.id, c);
                }
            }
            "CHANNEL_DELETE" => {
                if let (Some(g), Some(c)) = (self.known(guild), id(&v["id"])) {
                    g.channels.remove(&c);
                }
            }
            "GUILD_MEMBER_ADD" | "GUILD_MEMBER_UPDATE" => {
                if let Some(g) = guild {
                    self.member(g, &v);
                    if name == "GUILD_MEMBER_ADD" && user_id(&v).is_some() {
                        self.count_members(g, 1);
                    }
                }
            }
            "GUILD_MEMBER_REMOVE" => {
                if let (Some(g), Some(u)) = (guild, user_id(&v)) {
                    if let Some(g) = self.guilds.get_mut(&g) {
                        g.members.remove(&u);
                    }
                    self.count_members(g, -1);
                }
            }
            "GUILD_MEMBERS_CHUNK" => {
                if let Some(g) = guild {
                    list(&v["members"]).for_each(|m| self.member(g, m));
                }
                for p in list(&v["presences"]) {
                    self.presence(p, &mut news);
                }
            }
            "GUILD_MEMBER_LIST_UPDATE" => self.member_list(&v, &mut news),
            "PASSIVE_UPDATE_V1" | "PASSIVE_UPDATE_V2" => self.passive(&v, &mut news),
            "PRESENCE_UPDATE" => self.presence(&v, &mut news),
            "PRESENCES_REPLACE" => {
                for p in list(&v) {
                    self.presence(p, &mut news);
                }
            }
            "RELATIONSHIP_ADD" | "RELATIONSHIP_UPDATE" => self.relationship(&v),
            "RELATIONSHIP_REMOVE" => {
                if let Some(u) = id(&v["id"]) {
                    self.friends.remove(&u);
                }
            }
            "USER_UPDATE" => self.user(&v),
            "SESSIONS_REPLACE" => self.sessions(&v),
            "MESSAGE_CREATE" => self.message(&v, &mut news),
            "VOICE_STATE_UPDATE" => {
                if let Some(g) = guild {
                    self.voice(g, &v, &mut news);
                }
            }
            "VOICE_STATE_UPDATE_BATCH" => {
                // whatever the list is called
                let fields = v.as_object().into_iter().flat_map(|o| o.values());
                for s in fields.flat_map(list) {
                    if let Some(g) = id(&s["guild_id"]).or(guild) {
                        self.voice(g, s, &mut news);
                    }
                }
            }
            _ => {}
        }
        news
    }

    fn known(&mut self, guild: Option<u64>) -> Option<&mut Guild> {
        self.guilds.get_mut(&guild?)
    }

    fn count_members(&mut self, g: u64, by: i32) {
        let g = self.guilds.get_mut(&g);
        if let Some(n) = g.and_then(|g| g.members_count.as_mut()) {
            *n = n.saturating_add_signed(by);
        }
    }

    fn ready(&mut self, json: &[u8]) -> bool {
        let Some(f) = raw_fields(json).filter(|f| f.contains_key("user")) else {
            return false;
        };
        self.started = true;
        // a new session: who's online and in voice starts over. names, channels and roles
        // stay, partial servers build on them
        self.status.clear();
        self.friends.clear();
        for g in self.guilds.values_mut() {
            g.voice.clear();
        }
        if let Some(me) = f.get("user").map(|r| value(r)) {
            self.me = id(&me["id"]);
            self.user(&me);
        }
        for u in items(&f, "users") {
            self.user(&value(u));
        }
        for r in items(&f, "relationships") {
            self.relationship(&value(r));
        }
        for c in items(&f, "private_channels") {
            self.dm(&value(c));
        }
        let mut order = Vec::new();
        for g in items(&f, "guilds") {
            let g = value(g);
            if let Some(i) = id(&g["id"]) {
                order.push(i);
                self.guild(&g, false);
            }
        }
        if !order.is_empty() {
            self.guilds.retain(|g, _| order.contains(g));
        }
        // one list per server, in the same order
        for (g, members) in order.iter().zip(items(&f, "merged_members")) {
            list(&value(members)).for_each(|m| self.member(*g, m));
        }
        if let Some(p) = f.get("merged_presences") {
            self.merged_presences(&value(p));
        }
        self.presences |= f.contains_key("presences");
        for p in items(&f, "presences") {
            self.quiet_presence(&value(p));
        }
        if let Some(s) = f.get("sessions") {
            self.sessions(&value(s));
        }
        true
    }

    /// my own status: the "all" session is all of them together
    /// mine, none until discord says
    pub(crate) fn my_status(&self) -> Option<Status> {
        self.my_status
    }

    fn sessions(&mut self, v: &Value) {
        let all = list(v).find(|s| s["session_id"] == "all");
        let active = list(v).find(|s| yes(&s["active"]));
        if let Some(s) = all.or(active).or_else(|| list(v).next()) {
            if let Some(st) = s["status"].as_str() {
                self.my_status = Some(Status::of(st));
            }
        }
    }

    /// a new message, for plugins allowed to read them. nothing of it is kept
    fn message(&mut self, v: &Value, news: &mut Vec<News>) {
        let (Some(m), Some(c)) = (id(&v["id"]), id(&v["channel_id"])) else {
            return;
        };
        let author = &v["author"];
        let Some(a) = id(&author["id"]) else { return };
        self.user(author);
        let guild = id(&v["guild_id"]);
        let (channel, kind) = match guild {
            Some(g) => {
                let ch = self.guilds.get(&g).and_then(|x| x.channels.get(&c));
                (
                    ch.map(|x| x.name.clone()).unwrap_or_default(),
                    ch.map_or("text", |x| kind_name(x.kind)),
                )
            }
            None => match self.dms.get(&c) {
                Some((n, k)) => (n.clone(), kind_name(*k)),
                None => (self.person(a).name, "dm"),
            },
        };
        let me = self.me;
        let mentions_me = me.is_some_and(|me| list(&v["mentions"]).any(|u| id(&u["id"]) == Some(me)));
        let my_roles: Vec<u64> = guild
            .zip(me)
            .and_then(|(g, me)| self.guilds.get(&g)?.members.get(&me))
            .map(|m| m.roles.clone())
            .unwrap_or_default();
        let role_mentioned = list(&v["mention_roles"])
            .filter_map(id)
            .any(|r| my_roles.contains(&r));
        let reply_to_me = me.is_some_and(|me| id(&v["referenced_message"]["author"]["id"]) == Some(me));
        let mut person = self.person_json(a);
        if let Some(nick) = text(&v["member"]["nick"]) {
            person["name"] = json!(nick);
        }
        let mut body: String = v["content"].as_str().unwrap_or_default().to_string();
        if body.len() > MAX_MESSAGE {
            let mut cut = MAX_MESSAGE;
            while !body.is_char_boundary(cut) {
                cut -= 1;
            }
            body.truncate(cut);
        }
        news.push(News {
            event: MESSAGE,
            permission: Some(MESSAGES),
            data: json!({
                "id": m.to_string(),
                "server": guild.map(|g| json!({ "id": g.to_string(), "name": self.server_name(g) })),
                "channel": { "id": c.to_string(), "name": channel, "kind": kind },
                "author": person,
                "text": body,
                "attachments": list(&v["attachments"]).count(),
                "mentions-me": mentions_me || role_mentioned,
                "mentions-everyone": yes(&v["mention_everyone"]),
                "reply-to-me": reply_to_me,
                "silent": v["flags"].as_u64().is_some_and(|f| f & SILENT != 0),
                "seen": self.open == Some(c),
                "my-status": self.my_status.map_or("unknown", Status::name),
            }),
        });
    }

    fn supplemental(&mut self, v: &Value) {
        let mut order = Vec::new();
        for g in list(&v["guilds"]) {
            let Some(i) = id(&g["id"]) else { continue };
            order.push(i);
            for s in list(&g["voice_states"]) {
                self.voice(i, s, &mut Vec::new());
            }
        }
        for (g, members) in order.iter().zip(list(&v["merged_members"])) {
            list(members).for_each(|m| self.member(*g, m));
        }
        self.merged_presences(&v["merged_presences"]);
    }

    fn merged_presences(&mut self, v: &Value) {
        self.presences |= v["friends"].is_array();
        for p in list(&v["friends"]).chain(list(&v["guilds"]).flat_map(list)) {
            self.quiet_presence(p);
        }
    }

    fn guild(&mut self, v: &Value, update: bool) {
        let Some(i) = id(&v["id"]) else { return };
        let g = self.guilds.entry(i).or_default();
        if yes(&v["unavailable"]) {
            return;
        }
        // the basics are under "properties", or right there in older shapes
        for p in [v, &v["properties"]] {
            if let Some(n) = text(&p["name"]) {
                g.name = Some(n.to_string());
            }
            g.owner = id(&p["owner_id"]).or(g.owner);
            g.boosts = count(&p["premium_subscription_count"]).or(g.boosts);
        }
        g.members_count = count(&v["member_count"]).or(g.members_count);
        let changes = &v["partial_updates"];
        let partial = v["data_mode"] == "partial" || changes.is_object();
        if !partial && v["roles"].is_array() {
            g.roles.clear();
            g.whole |= !update;
        }
        if !partial && v["channels"].is_array() {
            g.channels.clear();
        }
        for from in [v, changes] {
            for r in list(&from["roles"]).filter_map(role) {
                g.roles.insert(r.id, r);
            }
            for c in list(&from["channels"]).filter_map(channel) {
                g.channels.insert(c.id, c);
            }
            for r in list(&from["deleted_role_ids"]).filter_map(id) {
                g.roles.remove(&r);
            }
            for c in list(&from["deleted_channel_ids"]).filter_map(id) {
                g.channels.remove(&c);
            }
        }
        if v["voice_states"].is_array() {
            g.voice.clear();
        }
        list(&v["members"]).for_each(|m| self.member(i, m));
        list(&v["presences"]).for_each(|p| self.quiet_presence(p));
        for s in list(&v["voice_states"]) {
            self.voice(i, s, &mut Vec::new());
        }
    }

    fn user(&mut self, v: &Value) {
        let (Some(i), Some(username)) = (id(&v["id"]), text(&v["username"])) else {
            return;
        };
        if self.users.len() >= MAX_PEOPLE && !self.users.contains_key(&i) {
            return;
        }
        let user = User {
            name: text(&v["global_name"]).unwrap_or(username).to_string(),
            username: username.to_string(),
            bot: yes(&v["bot"]),
        };
        self.users.insert(i, user);
    }

    fn dm(&mut self, v: &Value) {
        let Some(i) = id(&v["id"]) else { return };
        list(&v["recipients"]).for_each(|u| self.user(u));
        let name = match text(&v["name"]) {
            Some(n) => n.to_string(),
            None => list(&v["recipients"])
                .filter_map(|u| id(&u["id"]))
                .chain(list(&v["recipient_ids"]).filter_map(id))
                .map(|u| self.person(u).name)
                .collect::<Vec<_>>()
                .join(", "),
        };
        let kind = v["type"].as_u64().unwrap_or(1) as u16;
        self.dms.insert(i, (name, kind));
    }

    fn relationship(&mut self, v: &Value) {
        self.user(&v["user"]);
        let Some(u) = id(&v["user_id"]).or_else(|| id(&v["id"])) else {
            return;
        };
        match v["type"].as_u64() {
            Some(FRIEND) => {
                self.friends.insert(u);
            }
            Some(_) => {
                self.friends.remove(&u);
            }
            // a nickname change can come without a type
            None => {}
        }
    }

    fn member(&mut self, g: u64, v: &Value) {
        self.user(&v["user"]);
        let Some(u) = user_id(v) else { return };
        let Some(g) = self.guilds.get_mut(&g) else {
            return;
        };
        if g.members.len() >= MAX_MEMBERS && !g.members.contains_key(&u) {
            return;
        }
        let m = g.members.entry(u).or_default();
        if v.get("nick").is_some() {
            m.nick = text(&v["nick"]).map(str::to_string);
        }
        if v["roles"].is_array() {
            m.roles = list(&v["roles"]).filter_map(id).collect();
        }
    }

    fn member_list(&mut self, v: &Value, news: &mut Vec<News>) {
        let Some(i) = id(&v["guild_id"]) else { return };
        if let Some(g) = self.guilds.get_mut(&i) {
            g.members_count = count(&v["member_count"]).or(g.members_count);
            g.online = count(&v["online_count"]).or(g.online);
        }
        for op in list(&v["ops"]) {
            for item in list(&op["items"]).chain(op.get("item")) {
                let m = &item["member"];
                self.member(i, m);
                if m["presence"].is_object() {
                    let p = json!({ "user": m["user"], "status": m["presence"]["status"] });
                    self.presence(&p, news);
                }
            }
        }
    }

    fn passive(&mut self, v: &Value, news: &mut Vec<News>) {
        let Some(i) = id(&v["guild_id"]) else { return };
        for key in ["members", "updated_members"] {
            list(&v[key]).for_each(|m| self.member(i, m));
        }
        let mut gone: Vec<u64> = list(&v["removed_voice_states"])
            .filter_map(|u| id(u).or_else(|| user_id(u)))
            .collect();
        // the older one has everyone still in voice instead
        if v["voice_states"].is_array() {
            let now: BTreeSet<u64> = list(&v["voice_states"]).filter_map(user_id).collect();
            let before = self.guilds.get(&i).map(|g| g.voice.keys().copied());
            gone.extend(before.into_iter().flatten().filter(|u| !now.contains(u)));
        }
        for u in gone {
            self.voice(i, &json!({ "user_id": u }), news);
        }
        for key in ["voice_states", "updated_voice_states"] {
            for s in list(&v[key]) {
                self.voice(i, s, news);
            }
        }
    }

    fn quiet_presence(&mut self, v: &Value) {
        self.user(&v["user"]);
        if let (Some(u), Some(s)) = (user_id(v), v["status"].as_str()) {
            if self.status.len() < MAX_PEOPLE || self.status.contains_key(&u) {
                self.status.insert(u, Status::of(s));
            }
        }
    }

    fn presence(&mut self, v: &Value, news: &mut Vec<News>) {
        let Some(u) = user_id(v) else { return };
        let before = self.status_of(u);
        self.quiet_presence(v);
        let now = self.status.get(&u).copied();
        if let (Some(before), Some(now)) = (before, now) {
            if before != now && self.friends.contains(&u) {
                news.push(News {
                    event: FRIEND_STATUS,
                    permission: Some(FRIENDS),
                    data: json!({
                        "user": self.person_json(u),
                        "status": now.name(),
                        "before": before.name(),
                    }),
                });
            }
        }
    }

    /// friends without one are offline, once discord said who's online
    fn status_of(&self, u: u64) -> Option<Status> {
        let offline = self.presences && self.friends.contains(&u);
        self.status
            .get(&u)
            .copied()
            .or(offline.then_some(Status::Offline))
    }

    fn voice(&mut self, g: u64, v: &Value, news: &mut Vec<News>) {
        self.member(g, &v["member"]);
        let Some(u) = user_id(v).or_else(|| user_id(&v["member"])) else {
            return;
        };
        let Some(guild) = self.guilds.get_mut(&g) else {
            return;
        };
        let now = id(&v["channel_id"]).map(|channel| Voice {
            channel,
            muted: yes(&v["self_mute"]) || yes(&v["mute"]),
            deafened: yes(&v["self_deaf"]) || yes(&v["deaf"]),
            streaming: yes(&v["self_stream"]),
            camera: yes(&v["self_video"]),
        });
        let before = match now {
            Some(n) => guild.voice.insert(u, n),
            None => guild.voice.remove(&u),
        };
        let (from, to) = (before.map(|b| b.channel), now.map(|n| n.channel));
        if from == to {
            return;
        }
        for (event, c) in [(VOICE_LEFT, from), (VOICE_JOINED, to)] {
            if let Some(c) = c {
                news.push(News {
                    event,
                    permission: Some(VOICE_MEMBERS),
                    data: json!({
                        "user": self.person_json(u),
                        "friend": self.friends.contains(&u),
                        "server": { "id": g.to_string(), "name": self.server_name(g) },
                        "channel": { "id": c.to_string(), "name": self.channel_name(g, c) },
                    }),
                });
            }
        }
    }

    // what discord has in memory

    pub(crate) fn stored(&mut self, channels: Vec<StoredChannel>) {
        for c in channels {
            let g = self.guilds.entry(c.guild).or_default();
            g.channels.insert(
                c.id,
                Channel {
                    id: c.id,
                    name: c.name,
                    kind: c.kind,
                    parent: c.parent,
                    position: c.position.unwrap_or(0),
                },
            );
        }
    }

    pub(crate) fn named(&mut self, names: Vec<(u64, String)>) {
        for (g, n) in names {
            if let Some(g) = self.guilds.get_mut(&g) {
                g.name.get_or_insert(n);
            }
        }
    }

    pub(crate) fn nameless(&self) -> Vec<u64> {
        self.guilds
            .iter()
            .filter(|(_, g)| g.name.is_none())
            .map(|(i, _)| *i)
            .collect()
    }

    /// servers that came without everything, or none at all yet
    pub(crate) fn gaps(&self) -> bool {
        self.guilds.is_empty() || self.guilds.values().any(|g| !g.whole)
    }

    // the open channel

    pub(crate) fn open(&mut self, channel: Option<u64>) {
        self.open = channel;
    }

    /// something's open and nothing known has it
    pub(crate) fn lost(&self) -> bool {
        self.open
            .is_some_and(|c| self.server_with(c).is_none() && !self.dms.contains_key(&c))
    }

    fn server_with(&self, channel: u64) -> Option<(u64, &Channel)> {
        self.guilds
            .iter()
            .find_map(|(i, g)| g.channels.get(&channel).map(|c| (*i, c)))
    }

    pub(crate) fn place(&self) -> Option<Place> {
        let channel = self.open?;
        let (server, name, kind) = match (self.server_with(channel), self.dms.get(&channel)) {
            (Some((g, c)), _) => (
                Some((g, self.server_name(g))),
                Some(c.name.clone()),
                kind_name(c.kind),
            ),
            (None, Some((name, kind))) => (
                None,
                Some(name.clone()).filter(|n| !n.is_empty()),
                kind_name(*kind),
            ),
            (None, None) => (None, None, "other"),
        };
        Some(Place {
            server,
            channel,
            name,
            kind,
        })
    }

    /// the server voice channel i'm in
    pub(crate) fn my_voice(&self) -> Option<Place> {
        let me = self.me?;
        self.guilds.iter().find_map(|(g, x)| {
            let v = x.voice.get(&me)?;
            let ch = x.channels.get(&v.channel);
            Some(Place {
                server: Some((*g, self.server_name(*g))),
                channel: v.channel,
                name: ch.map(|c| c.name.clone()),
                kind: ch.map_or("voice", |c| kind_name(c.kind)),
            })
        })
    }

    pub(crate) fn place_news(&self) -> News {
        let data = match self.place() {
            None => json!({ "server": null, "channel": null }),
            Some(p) => json!({
                "server": p.server.map(|(i, n)| json!({ "id": i.to_string(), "name": n })),
                "channel": { "id": p.channel.to_string(), "name": p.name, "kind": p.kind },
            }),
        };
        News {
            event: PLACE_CHANGED,
            permission: Some(PLACE),
            data,
        }
    }

    /// what a plugin starting now missed
    pub(crate) fn so_far(&self) -> Vec<News> {
        let ready = self.started.then(ready_news);
        let place = self.open.map(|_| self.place_news());
        ready.into_iter().chain(place).collect()
    }

    // what plugins ask for

    pub(crate) fn started(&self) -> bool {
        self.started
    }

    fn person(&self, i: u64) -> Person {
        let u = self.users.get(&i).cloned().unwrap_or_default();
        Person {
            id: i,
            name: u.name,
            username: u.username,
            bot: u.bot,
            me: self.me == Some(i),
        }
    }

    fn person_json(&self, i: u64) -> Value {
        let p = self.person(i);
        json!({
            "id": i.to_string(), "name": p.name, "username": p.username, "bot": p.bot, "me": p.me
        })
    }

    fn server_name(&self, g: u64) -> String {
        let name = self.guilds.get(&g).and_then(|g| g.name.clone());
        name.unwrap_or_default()
    }

    fn channel_name(&self, g: u64, c: u64) -> String {
        let channel = self.guilds.get(&g).and_then(|g| g.channels.get(&c));
        channel.map(|c| c.name.clone()).unwrap_or_default()
    }

    pub(crate) fn servers(&self) -> Vec<Server> {
        self.guilds
            .iter()
            .map(|(i, g)| Server {
                id: *i,
                name: g.name.clone().unwrap_or_default(),
                owner: g.owner,
                members: g.members_count,
                online: g.online,
                boosts: g.boosts,
                complete: g.whole,
            })
            .collect()
    }

    /// in discord's order
    pub(crate) fn channels(&self, g: u64) -> Option<Vec<Channel>> {
        let mut out: Vec<Channel> = self.guilds.get(&g)?.channels.values().cloned().collect();
        out.sort_by_key(|c| (c.position, c.id));
        Some(out)
    }

    /// highest first
    pub(crate) fn roles(&self, g: u64) -> Option<Vec<Role>> {
        let mut out: Vec<Role> = self.guilds.get(&g)?.roles.values().cloned().collect();
        out.sort_by_key(|r| (-i64::from(r.position), r.id));
        Some(out)
    }

    /// the ones discord has loaded, by name
    pub(crate) fn members(&self, g: u64, from: usize, max: usize) -> Option<Vec<MemberInfo>> {
        let g = self.guilds.get(&g)?;
        let mut all: Vec<(String, u64)> = g
            .members
            .iter()
            .map(|(u, m)| {
                let name = m.nick.clone().unwrap_or_else(|| self.person(*u).name);
                (name.to_lowercase(), *u)
            })
            .collect();
        all.sort();
        let out = all.into_iter().skip(from).take(max).map(|(_, u)| {
            let m = &g.members[&u];
            MemberInfo {
                person: self.person(u),
                nick: m.nick.clone(),
                roles: m.roles.clone(),
                status: self.status_of(u),
            }
        });
        Some(out.collect())
    }

    pub(crate) fn voice_members(&self, g: u64) -> Option<Vec<VoiceMember>> {
        let g = self.guilds.get(&g)?;
        let out = g.voice.iter().map(|(u, v)| VoiceMember {
            person: self.person(*u),
            channel: v.channel,
            muted: v.muted,
            deafened: v.deafened,
            streaming: v.streaming,
            camera: v.camera,
        });
        Some(out.collect())
    }

    pub(crate) fn friends(&self) -> Vec<(Person, Option<Status>)> {
        self.friends
            .iter()
            .map(|&u| (self.person(u), self.status_of(u)))
            .collect()
    }

    pub(crate) fn counts(&self) -> Counts {
        let g = || self.guilds.values();
        Counts {
            servers: g().count(),
            partial: g().filter(|g| !g.whole).count(),
            named: g().filter(|g| g.name.is_some()).count(),
            channels: g().map(|g| g.channels.len()).sum(),
            roles: g().map(|g| g.roles.len()).sum(),
            friends: self.friends.len(),
            statuses: self.status.len(),
            in_voice: g().map(|g| g.voice.len()).sum(),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const BOB: u64 = 102;

    pub(crate) fn ready() -> Value {
        json!({
            "session_id": "x",
            "user": {"id": "100", "username": "me"},
            "users": [
                {"id": "101", "username": "ann", "global_name": "Ann"},
                {"id": "102", "username": "bob"}
            ],
            "relationships": [
                {"id": "101", "user_id": "101", "type": 1},
                {"id": "102", "user_id": "102", "type": 2}
            ],
            "private_channels": [{"id": "900", "type": 1, "recipient_ids": ["101"]}],
            "guilds": [
                {
                    "id": "1", "data_mode": "full", "member_count": 12,
                    "premium_subscription_count": 3,
                    "properties": {"name": "One", "owner_id": "102"},
                    "channels": [
                        {"id": "11", "name": "general", "type": 0, "position": 2},
                        {"id": "12", "name": "Lounge", "type": 2, "position": 1}
                    ],
                    "roles": [
                        {"id": "1", "name": "@everyone", "position": 0, "color": 0},
                        {"id": "15", "name": "Mods", "position": 4, "color": 0xff8a3d}
                    ],
                    "voice_states": [{"user_id": "102", "channel_id": "12"}]
                },
                {"id": "2", "data_mode": "partial", "properties": null,
                 "partial_updates": {"channels": [{"id": "21", "name": "new", "type": 0}]}},
                {"id": "3", "unavailable": true}
            ],
            "merged_members": [[{"user_id": "100", "nick": "Boss", "roles": ["15"]}], [], []],
            "merged_presences": {"friends": [], "guilds": [[{"user_id": "102", "status": "idle"}]]}
        })
    }

    fn world() -> World {
        let mut w = World::default();
        assert_eq!(send(&mut w, "READY", ready()).len(), 1);
        w
    }

    fn send(w: &mut World, name: &str, v: Value) -> Vec<News> {
        w.event(name, v.to_string().as_bytes())
    }

    #[test]
    fn messages_say_who_where_and_whether_its_for_me() {
        let mut w = world();
        let mut r = ready();
        r["sessions"] = json!([{"session_id": "a", "status": "online", "active": true},
                               {"session_id": "all", "status": "dnd"}]);
        assert_eq!(send(&mut w, "READY", r).len(), 1);
        let m = |extra: Value| {
            let mut v = json!({"id": "5000", "channel_id": "11", "guild_id": "1",
                "author": {"id": "101", "username": "ann", "global_name": "Ann"},
                "member": {"nick": "Annie"}, "content": "hello", "mentions": [], "mention_roles": []});
            for (k, x) in extra.as_object().unwrap() {
                v[k] = x.clone();
            }
            v
        };
        let n = send(&mut w, "MESSAGE_CREATE", m(json!({})));
        assert_eq!(n.len(), 1);
        assert_eq!((n[0].event, n[0].permission), (MESSAGE, Some(MESSAGES)));
        let d = &n[0].data;
        assert_eq!(d["server"], json!({"id": "1", "name": "One"}));
        assert_eq!(d["channel"], json!({"id": "11", "name": "general", "kind": "text"}));
        assert_eq!(d["author"]["name"], "Annie");
        assert_eq!(d["text"], "hello");
        assert_eq!(d["my-status"], "dnd", "the all session wins");
        assert_eq!(d["mentions-me"], false);
        assert_eq!(d["silent"], false);

        let d = &send(&mut w, "MESSAGE_CREATE", m(json!({"mention_roles": ["15"], "flags": 4096})))[0].data;
        assert_eq!(d["mentions-me"], true, "my role");
        assert_eq!(d["silent"], true);
        let d = &send(&mut w, "MESSAGE_CREATE", m(json!({"mentions": [{"id": "100"}]})))[0].data;
        assert_eq!(d["mentions-me"], true);
        let reply = json!({"referenced_message": {"author": {"id": "100"}}});
        assert_eq!(send(&mut w, "MESSAGE_CREATE", m(reply))[0].data["reply-to-me"], true);

        let dm = json!({"id": "5001", "channel_id": "900", "author": {"id": "101", "username": "ann"}, "content": "hi"});
        let d = &send(&mut w, "MESSAGE_CREATE", dm)[0].data;
        assert_eq!(d["server"], Value::Null);
        assert_eq!(d["channel"]["kind"], "dm");

        send(&mut w, "SESSIONS_REPLACE", json!([{"session_id": "all", "status": "online"}]));
        let long = "x".repeat(MAX_MESSAGE + 10);
        let d = &send(&mut w, "MESSAGE_CREATE", m(json!({"content": long})))[0].data;
        assert_eq!(d["my-status"], "online");
        assert_eq!(d["text"].as_str().unwrap().len(), MAX_MESSAGE);
        assert!(send(&mut w, "MESSAGE_CREATE", json!({"id": "1"})).is_empty());
    }

    #[test]
    fn my_voice_channel_is_found() {
        let mut w = world();
        assert_eq!(w.my_voice(), None);
        let me = json!({"guild_id": "1", "user_id": "100", "channel_id": "12"});
        send(&mut w, "VOICE_STATE_UPDATE", me);
        let p = w.my_voice().unwrap();
        assert_eq!((p.server, p.channel, p.name.as_deref(), p.kind), (Some((1, "One".into())), 12, Some("Lounge"), "voice"));
        let gone = json!({"guild_id": "1", "user_id": "100", "channel_id": null});
        send(&mut w, "VOICE_STATE_UPDATE", gone);
        assert_eq!(w.my_voice(), None);
    }

    #[test]
    fn ready_fills_it() {
        let w = world();
        assert!(w.started());
        let s = w.servers();
        assert_eq!(s.len(), 3);
        assert_eq!((s[0].name.as_str(), s[0].members), ("One", Some(12)));
        assert_eq!((s[0].boosts, s[0].owner), (Some(3), Some(BOB)));
        assert!(s[0].complete);
        assert!(!s[1].complete);
        assert_eq!(w.nameless(), [2, 3]);
        let c = w.channels(1).unwrap();
        assert_eq!(c[0].name, "Lounge", "by position");
        assert_eq!(kind_name(c[0].kind), "voice");
        assert_eq!(w.roles(1).unwrap()[0].color, 0xff8a3d);
        let m = w.members(1, 0, 10).unwrap();
        assert!(m[0].person.me);
        assert_eq!(m[0].roles, [15]);
        assert_eq!(w.voice_members(1).unwrap()[0].person.name, "bob");
        let f = w.friends();
        assert_eq!(f.len(), 1, "blocked people aren't friends");
        assert_eq!(f[0].0.name, "Ann");
        assert_eq!(f[0].1, Some(Status::Offline));
        assert_eq!(w.counts().channels, 3);
        assert!(w.channels(99).is_none());
    }

    #[test]
    fn a_whole_frame_works_too() {
        let mut w = World::default();
        send(
            &mut w,
            "READY",
            json!({"op": 0, "t": "READY", "d": ready()}),
        );
        assert_eq!(w.counts().servers, 3);
        assert!(w.event("READY", b"nonsense").is_empty());
        assert_eq!(w.counts().servers, 3);
    }

    #[test]
    fn friends_come_and_go() {
        let mut w = world();
        let p = |s: &str, u: u64| json!({"user": {"id": u.to_string()}, "status": s});
        let n = send(&mut w, "PRESENCE_UPDATE", p("online", 101));
        assert_eq!(
            (n[0].event, n[0].permission),
            (FRIEND_STATUS, Some(FRIENDS))
        );
        assert_eq!(n[0].data["user"]["name"], "Ann");
        assert_eq!(n[0].data["before"], "offline");
        assert_eq!(n[0].data["status"], "online");
        // the same one again (one per shared server), and someone who's no friend
        assert!(send(&mut w, "PRESENCE_UPDATE", p("online", 101)).is_empty());
        assert!(send(&mut w, "PRESENCE_UPDATE", p("online", BOB)).is_empty());
        let n = send(&mut w, "PRESENCE_UPDATE", p("offline", 101));
        assert_eq!(n[0].data["status"], "offline");
        send(
            &mut w,
            "RELATIONSHIP_REMOVE",
            json!({"id": "101", "type": 1}),
        );
        assert!(send(&mut w, "PRESENCE_UPDATE", p("online", 101)).is_empty());
    }

    #[test]
    fn nothing_is_said_before_a_status_is_known() {
        let mut w = World::default();
        let ann = json!({"id": "101", "type": 1, "user": {"id": "101", "username": "ann"}});
        send(&mut w, "RELATIONSHIP_ADD", ann);
        let p = json!({"user": {"id": "101"}, "status": "online"});
        assert!(send(&mut w, "PRESENCE_UPDATE", p).is_empty());
        let p = json!({"user": {"id": "101"}, "status": "idle"});
        assert_eq!(send(&mut w, "PRESENCE_UPDATE", p).len(), 1);
    }

    #[test]
    fn people_join_move_and_leave_voice() {
        let mut w = world();
        let v = |c: Value| {
            json!({"guild_id": "1", "user_id": "101", "channel_id": c, "self_mute": true,
                   "member": {"user": {"id": "101", "username": "ann", "global_name": "Ann"},
                              "nick": "An", "roles": []}})
        };
        let n = send(&mut w, "VOICE_STATE_UPDATE", v(json!("12")));
        assert_eq!(n[0].event, VOICE_JOINED);
        assert_eq!(n[0].data["channel"]["name"], "Lounge");
        assert_eq!(n[0].data["server"]["name"], "One");
        assert_eq!(n[0].data["friend"], true);
        let muted = send(&mut w, "VOICE_STATE_UPDATE", v(json!("12")));
        assert!(muted.is_empty(), "just a mute");
        let batch = json!({"updates": [v(json!("13"))]});
        let n = send(&mut w, "VOICE_STATE_UPDATE_BATCH", batch);
        assert_eq!([n[0].event, n[1].event], [VOICE_LEFT, VOICE_JOINED]);
        let there = w.voice_members(1).unwrap();
        assert!(there.iter().any(|m| m.channel == 13 && m.muted));
        let n = send(&mut w, "VOICE_STATE_UPDATE", v(Value::Null));
        assert_eq!(n[0].event, VOICE_LEFT);
        assert_eq!(w.voice_members(1).unwrap().len(), 1);
        let gone = json!({"guild_id": "1", "removed_voice_states": ["102"]});
        assert_eq!(send(&mut w, "PASSIVE_UPDATE_V2", gone).len(), 1);
        assert!(w.voice_members(1).unwrap().is_empty());
        // dm calls have no server
        let dm = json!({"guild_id": null, "user_id": "101", "channel_id": "900"});
        assert!(send(&mut w, "VOICE_STATE_UPDATE", dm).is_empty());
    }

    #[test]
    fn servers_change() {
        let mut w = world();
        let role = json!({"guild_id": "1", "role": {"id": "16", "name": "New", "position": 9}});
        send(&mut w, "GUILD_ROLE_CREATE", role);
        assert_eq!(w.roles(1).unwrap()[0].name, "New");
        let gone = json!({"guild_id": "1", "role_id": "16"});
        send(&mut w, "GUILD_ROLE_DELETE", gone);
        assert_eq!(w.roles(1).unwrap().len(), 2);
        let gone = json!({"guild_id": "1", "id": "11"});
        send(&mut w, "CHANNEL_DELETE", gone);
        assert_eq!(w.channels(1).unwrap().len(), 1);
        let cy = json!({"guild_id": "1", "user": {"id": "103", "username": "cy"}, "roles": []});
        send(&mut w, "GUILD_MEMBER_ADD", cy);
        assert_eq!(w.servers()[0].members, Some(13));
        let list = json!({"guild_id": "1", "member_count": 20, "online_count": 7, "ops": [
            {"op": "SYNC", "items": [
                {"group": {"id": "online"}},
                {"member": {"user": {"id": "104", "username": "di"}, "roles": ["15"],
                            "presence": {"status": "dnd"}}}
            ]}
        ]});
        send(&mut w, "GUILD_MEMBER_LIST_UPDATE", list);
        let s = &w.servers()[0];
        assert_eq!((s.members, s.online), (Some(20), Some(7)));
        let m = w.members(1, 0, 10).unwrap();
        let di = m.iter().find(|m| m.person.username == "di").unwrap();
        assert_eq!(di.status, Some(Status::Dnd));
        assert_eq!(w.members(1, 1, 1).unwrap().len(), 1);
        let outage = json!({"id": "1", "unavailable": true});
        send(&mut w, "GUILD_DELETE", outage);
        assert_eq!(w.servers().len(), 3, "an outage");
        send(&mut w, "GUILD_DELETE", json!({"id": "1"}));
        assert_eq!(w.servers().len(), 2);
    }

    #[test]
    fn a_later_partial_server_keeps_what_was_known() {
        let mut w = world();
        let again = json!({"id": "1", "data_mode": "partial", "properties": null, "roles": [],
            "partial_updates": {"deleted_channel_ids": ["11"],
                                "roles": [{"id": "15", "name": "Staff"}]}});
        send(&mut w, "GUILD_CREATE", again);
        assert_eq!(w.servers()[0].name, "One");
        assert_eq!(w.channels(1).unwrap().len(), 1);
        let roles = w.roles(1).unwrap();
        assert_eq!(roles.len(), 2);
        assert!(roles.iter().any(|r| r.name == "Staff"));
    }

    #[test]
    fn where_i_am() {
        let mut w = world();
        w.open(Some(11));
        assert!(!w.lost());
        let p = w.place().unwrap();
        assert_eq!(p.server, Some((1, "One".into())));
        assert_eq!((p.name.as_deref(), p.kind), (Some("general"), "text"));
        w.open(Some(900));
        assert!(!w.lost());
        let p = w.place().unwrap();
        assert_eq!(p.server, None);
        assert_eq!((p.name.as_deref(), p.kind), (Some("Ann"), "dm"));
        w.open(Some(31));
        assert!(w.lost(), "discord's memory has to say");
        w.stored(vec![StoredChannel {
            id: 31,
            guild: 3,
            name: "hello".into(),
            kind: 0,
            parent: None,
            position: Some(1),
        }]);
        w.named(vec![(3, "Three".into()), (1, "not this".into())]);
        let n = w.place_news();
        assert_eq!(n.data["server"]["name"], "Three");
        assert_eq!(n.data["channel"]["name"], "hello");
        assert_eq!(w.servers()[0].name, "One");
        w.open(None);
        assert_eq!(w.place_news().data["channel"], Value::Null);
    }

    #[test]
    fn odd_events_change_nothing() {
        let mut w = world();
        let before = w.counts();
        for name in super::super::WATCHED {
            if ["READY", "RESUMED", "GUILD_DELETE"].contains(name) {
                continue;
            }
            for v in [
                json!({}),
                json!([]),
                json!(5),
                json!({"guild_id": "1", "id": 7.5}),
                json!({"guilds": 4}),
            ] {
                assert!(send(&mut w, name, v).is_empty(), "{name}");
            }
        }
        assert_eq!(w.counts(), before);
    }
}
