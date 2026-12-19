//! friend list bookkeeping, no windows or discord calls in here
//!
//! READY has the whole list (relationships, users either inline or deduped into a
//! top level users array). after that RELATIONSHIP_ADD / _REMOVE / _UPDATE keep it
//! current. type 1 = friend, 2 = blocked by me, 3/4 = pending requests

use serde::{Deserialize, Deserializer, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const FRIEND: u8 = 1;
pub(crate) const BLOCKED: u8 = 2;
/// a removal waits this long in case my own block shows up right after it
pub(crate) const SETTLE_MS: i64 = 3000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Friend {
    pub id: u64,
    pub username: String,
    #[serde(default)]
    pub global_name: Option<String>,
    #[serde(default)]
    pub avatar: Option<String>,
    #[serde(default)]
    pub discriminator: Option<String>,
}

impl Friend {
    /// what discord shows: display name, else username
    pub fn display(&self) -> &str {
        self.global_name
            .as_deref()
            .filter(|g| !g.trim().is_empty())
            .unwrap_or(&self.username)
    }

    /// handle as discord writes it now, old tags kept
    pub fn handle(&self) -> String {
        match self.discriminator.as_deref() {
            Some(d) if d != "0" && !d.is_empty() => format!("{}#{d}", self.username),
            _ => self.username.clone(),
        }
    }

    pub fn avatar_url(&self) -> String {
        match &self.avatar {
            Some(h) => format!(
                "https://cdn.discordapp.com/avatars/{}/{h}.png?size=128",
                self.id
            ),
            None => self.default_avatar_url(),
        }
    }

    pub fn default_avatar_url(&self) -> String {
        let i = match self
            .discriminator
            .as_deref()
            .and_then(|d| d.parse::<u64>().ok())
        {
            Some(d) if d != 0 => d % 5,
            _ => (self.id >> 22) % 6,
        };
        format!("https://cdn.discordapp.com/embed/avatars/{i}.png")
    }
}

/// someone who dropped me
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Removal {
    pub friend: Friend,
    /// ms since epoch, when i found out
    pub at: i64,
    /// found by comparing lists at start, not live
    pub offline: bool,
}

// json in

fn snowflake<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum S {
        Text(String),
        Num(u64),
    }
    match S::deserialize(d)? {
        S::Text(s) => s.parse().map_err(serde::de::Error::custom),
        S::Num(n) => Ok(n),
    }
}

fn opt_snowflake<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    #[derive(Deserialize)]
    struct W(#[serde(deserialize_with = "snowflake")] u64);
    Ok(Option::<W>::deserialize(d)?.map(|w| w.0))
}

#[derive(Deserialize)]
struct UserIn {
    #[serde(deserialize_with = "snowflake")]
    id: u64,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    global_name: Option<String>,
    #[serde(default)]
    avatar: Option<String>,
    #[serde(default)]
    discriminator: Option<String>,
}

impl UserIn {
    fn friend(self) -> Friend {
        Friend {
            id: self.id,
            username: self.username.unwrap_or_else(|| self.id.to_string()),
            global_name: self.global_name,
            avatar: self.avatar,
            discriminator: self.discriminator,
        }
    }
}

#[derive(Deserialize)]
struct RelIn {
    #[serde(deserialize_with = "snowflake")]
    id: u64,
    #[serde(rename = "type")]
    kind: u8,
    #[serde(default)]
    user: Option<UserIn>,
    #[serde(default, deserialize_with = "opt_snowflake")]
    user_id: Option<u64>,
}

#[derive(Deserialize)]
struct ReadyIn {
    user: UserIn,
    relationships: Option<Vec<RelIn>>,
    #[serde(default)]
    users: Vec<UserIn>,
}

/// the list as READY has it
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Snapshot {
    pub me: u64,
    pub friends: BTreeMap<u64, Friend>,
    pub blocked: BTreeSet<u64>,
}

pub fn parse_ready(json: &[u8]) -> Result<Snapshot, String> {
    let r: ReadyIn = serde_json::from_slice(json).map_err(|e| format!("READY: {e}"))?;
    let rels = r.relationships.ok_or("READY has no friend list")?;
    let mut users: BTreeMap<u64, UserIn> = r.users.into_iter().map(|u| (u.id, u)).collect();
    let mut s = Snapshot {
        me: r.user.id,
        ..Snapshot::default()
    };
    for rel in rels {
        let id = rel.user_id.unwrap_or(rel.id);
        match rel.kind {
            FRIEND => {
                let f = match rel.user.or_else(|| users.remove(&id)) {
                    Some(u) => u.friend(),
                    None => Friend {
                        id,
                        username: id.to_string(),
                        global_name: None,
                        avatar: None,
                        discriminator: None,
                    },
                };
                s.friends.insert(id, f);
            }
            BLOCKED => {
                s.blocked.insert(id);
            }
            _ => {}
        }
    }
    Ok(s)
}

/// friends last time that aren't now. ones i blocked since don't count
pub fn gone_since(saved: &BTreeMap<u64, Friend>, now: &Snapshot) -> Vec<Friend> {
    saved
        .values()
        .filter(|f| !now.friends.contains_key(&f.id) && !now.blocked.contains(&f.id))
        .cloned()
        .collect()
}

/// a RELATIONSHIP_* event, cut down
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// added or updated, with the user when the event had one
    Set {
        id: u64,
        kind: u8,
        user: Option<Friend>,
    },
    Removed {
        id: u64,
        kind: u8,
    },
}

pub fn parse_change(name: &str, json: &[u8]) -> Result<Change, String> {
    let r: RelIn = serde_json::from_slice(json).map_err(|e| format!("{name}: {e}"))?;
    let id = r.user_id.unwrap_or(r.id);
    Ok(match name {
        "RELATIONSHIP_REMOVE" => Change::Removed { id, kind: r.kind },
        "RELATIONSHIP_ADD" | "RELATIONSHIP_UPDATE" => Change::Set {
            id,
            kind: r.kind,
            user: r.user.map(UserIn::friend),
        },
        other => return Err(format!("not a relationship event: {other}")),
    })
}

/// live list plus removals waiting out SETTLE_MS
#[derive(Debug, Default)]
pub struct Watch {
    pub snapshot: Option<Snapshot>,
    pending: Vec<(Friend, i64)>,
}

impl Watch {
    pub fn friend_count(&self) -> Option<usize> {
        self.snapshot.as_ref().map(|s| s.friends.len())
    }

    /// true if the friend list changed
    pub fn apply(&mut self, c: Change, now: i64, mine: impl Fn(u64) -> bool) -> bool {
        let Some(s) = self.snapshot.as_mut() else {
            return false;
        };
        match c {
            Change::Set { id, kind, user } => {
                if kind == FRIEND || kind == BLOCKED {
                    self.pending.retain(|(f, _)| f.id != id);
                }
                match kind {
                    FRIEND => {
                        let known = s.friends.remove(&id);
                        let f = user.or(known).unwrap_or_else(|| Friend {
                            id,
                            username: id.to_string(),
                            global_name: None,
                            avatar: None,
                            discriminator: None,
                        });
                        s.blocked.remove(&id);
                        s.friends.insert(id, f);
                        true
                    }
                    BLOCKED => {
                        s.blocked.insert(id);
                        s.friends.remove(&id).is_some()
                    }
                    _ => false,
                }
            }
            Change::Removed { id, kind } => {
                if kind == BLOCKED {
                    s.blocked.remove(&id);
                    return false;
                }
                if kind != FRIEND {
                    return false;
                }
                let Some(f) = s.friends.remove(&id) else {
                    return false;
                };
                if !mine(id) {
                    self.pending.push((f, now + SETTLE_MS));
                }
                true
            }
        }
    }

    /// removals that settled and weren't mine after all
    pub fn due(&mut self, now: i64, mine: impl Fn(u64) -> bool) -> Vec<Friend> {
        let (ready, wait): (Vec<_>, Vec<_>) = std::mem::take(&mut self.pending)
            .into_iter()
            .partition(|(_, at)| *at <= now);
        self.pending = wait;
        ready
            .into_iter()
            .map(|(f, _)| f)
            .filter(|f| !mine(f.id))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEDUPED: &str = r#"{"v":9,"user":{"id":"1000","username":"me"},
        "relationships":[
          {"id":"2001","type":1,"user_id":"2001","nickname":null},
          {"id":"2002","type":1,"user_id":"2002"},
          {"id":"2003","type":2,"user_id":"2003"},
          {"id":"2004","type":3,"user_id":"2004"}],
        "users":[{"id":"2001","username":"ana","global_name":"Ana","avatar":"abc","discriminator":"0"},
                 {"id":"2002","username":"bo","global_name":null,"avatar":null,"discriminator":"1234"}],
        "guilds":[]}"#;

    const INLINE: &str = r#"{"user":{"id":"1000"},
        "relationships":[{"id":"2001","type":1,"user":{"id":"2001","username":"ana"}}]}"#;

    fn snap(json: &str) -> Snapshot {
        parse_ready(json.as_bytes()).unwrap()
    }

    #[test]
    fn ready_with_deduped_or_inline_users() {
        let s = snap(DEDUPED);
        assert_eq!(s.me, 1000);
        assert_eq!(
            s.friends.keys().copied().collect::<Vec<_>>(),
            vec![2001, 2002]
        );
        assert_eq!(s.friends[&2001].display(), "Ana");
        assert_eq!(s.friends[&2002].display(), "bo");
        assert_eq!(s.friends[&2002].handle(), "bo#1234");
        assert!(s.blocked.contains(&2003));
        let s = snap(INLINE);
        assert_eq!(s.friends[&2001].username, "ana");
        assert!(
            parse_ready(br#"{"user":{"id":"1"}}"#).is_err(),
            "no list at all"
        );
    }

    #[test]
    fn avatar_urls() {
        let s = snap(DEDUPED);
        assert_eq!(
            s.friends[&2001].avatar_url(),
            "https://cdn.discordapp.com/avatars/2001/abc.png?size=128"
        );
        assert_eq!(
            s.friends[&2002].avatar_url(),
            "https://cdn.discordapp.com/embed/avatars/4.png"
        );
    }

    #[test]
    fn gone_while_away_skips_my_blocks() {
        let mut saved = snap(DEDUPED).friends;
        let extra = Friend {
            id: 2003,
            username: "cy".into(),
            global_name: None,
            avatar: None,
            discriminator: None,
        };
        saved.insert(2003, extra);
        let mut now = snap(DEDUPED);
        now.friends.remove(&2002);
        let gone: Vec<u64> = gone_since(&saved, &now).iter().map(|f| f.id).collect();
        assert_eq!(gone, vec![2002], "2003 got blocked by me");
    }

    #[test]
    fn a_removal_waits_and_my_own_dont_count() {
        let mut w = Watch {
            snapshot: Some(snap(DEDUPED)),
            ..Watch::default()
        };
        let rm = |id| Change::Removed { id, kind: FRIEND };
        assert!(w.apply(rm(2001), 0, |_| false));
        assert!(w.due(SETTLE_MS - 1, |_| false).is_empty(), "still settling");
        assert_eq!(w.due(SETTLE_MS, |_| false)[0].username, "ana");
        assert_eq!(w.friend_count(), Some(1));

        assert!(w.apply(rm(2002), 0, |id| id == 2002), "list still changes");
        assert!(w.due(i64::MAX, |_| false).is_empty(), "i removed bo");
    }

    #[test]
    fn blocking_right_after_counts_as_mine() {
        let mut w = Watch {
            snapshot: Some(snap(DEDUPED)),
            ..Watch::default()
        };
        w.apply(
            Change::Removed {
                id: 2001,
                kind: FRIEND,
            },
            0,
            |_| false,
        );
        w.apply(
            parse_change("RELATIONSHIP_ADD", br#"{"id":"2001","type":2}"#).unwrap(),
            10,
            |_| false,
        );
        assert!(w.due(i64::MAX, |_| false).is_empty());
        assert!(w.snapshot.as_ref().unwrap().blocked.contains(&2001));
    }

    #[test]
    fn adds_and_updates_keep_the_list() {
        let mut w = Watch {
            snapshot: Some(snap(INLINE)),
            ..Watch::default()
        };
        let add = br#"{"id":"3001","type":1,"user":{"id":"3001","username":"dee","avatar":"x"}}"#;
        w.apply(parse_change("RELATIONSHIP_ADD", add).unwrap(), 0, |_| false);
        assert_eq!(w.friend_count(), Some(2));
        // pending request accepted later comes as an update without the user
        w.apply(
            parse_change("RELATIONSHIP_UPDATE", br#"{"id":"3001","type":1}"#).unwrap(),
            0,
            |_| false,
        );
        assert_eq!(w.snapshot.as_ref().unwrap().friends[&3001].username, "dee");
        // a cancelled request isn't a friend leaving
        assert!(!w.apply(Change::Removed { id: 4000, kind: 4 }, 0, |_| false));
        assert!(w.due(i64::MAX, |_| false).is_empty());
    }

    #[test]
    fn nothing_happens_before_ready() {
        let mut w = Watch::default();
        assert!(!w.apply(
            Change::Removed {
                id: 1,
                kind: FRIEND
            },
            0,
            |_| false
        ));
        assert_eq!(w.friend_count(), None);
    }
}
