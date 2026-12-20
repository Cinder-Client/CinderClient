//! colours for whole parts of discord at once (server list, chat, popouts, ...)
//!
//! a theme's "areas" map an area id to one colour. each area covers a group of discord's
//! tokens, they all get that colour with their own alpha kept and hover/active states a
//! shade off. comes after the palette, single colours still win over it

pub struct Area {
    pub id: &'static str,
    pub name: &'static str,
    pub help: &'static str,
    /// exact token names, or a prefix ending in '*'
    pub tokens: &'static [&'static str],
}

pub const AREAS: &[Area] = &[
    Area {
        id: "server-list",
        name: "Server list",
        help: "The strip of server icons on the left and the bar along the top.",
        tokens: &[
            "app-frame-background",
            "background-base-lowest",
            "guild-folder-background",
        ],
    },
    Area {
        id: "channel-list",
        name: "Channel list",
        help: "Channels, DMs, the member list and the panel at the bottom.",
        tokens: &["background-base-lower", "panel-bg"],
    },
    Area {
        id: "chat",
        name: "Chat",
        help: "Where messages are, and the home and friends pages.",
        tokens: &[
            "chat-background",
            "chat-background-default",
            "background-base-low",
            "home-background",
            "channel-background-default",
        ],
    },
    Area {
        id: "message-box",
        name: "Message box",
        help: "The box you type messages in, and other text boxes.",
        tokens: &[
            "chat-input-background",
            "input-background-default",
            "channeltextarea*",
            "textbox*",
        ],
    },
    Area {
        id: "popouts",
        name: "Popouts and menus",
        help: "Profiles, menus, pop-ups, cards and dialogs.",
        tokens: &[
            "background-surface-high",
            "background-surface-higher",
            "background-surface-highest",
            "modal-background",
            "modal-footer-background",
            "card-background-default",
            "user-profile-container-background",
            "context*",
        ],
    },
    Area {
        id: "hover",
        name: "Hover and selected",
        help: "What's under the mouse and the channel you're in.",
        tokens: &[
            "background-mod-subtle",
            "background-mod-normal",
            "background-mod-strong",
            "background-mod-muted",
            "interactive-background-hover",
            "interactive-background-active",
            "interactive-background-selected",
            "message-background-hover",
        ],
    },
    Area {
        id: "text",
        name: "Text",
        help: "Messages, names and headings.",
        tokens: &["text-default", "text-strong", "interactive-text-active"],
    },
    Area {
        id: "muted-text",
        name: "Muted text",
        help: "Channel names, timestamps, hints and placeholders.",
        tokens: &[
            "text-muted",
            "text-subtle",
            "channels-default",
            "interactive-muted",
            "interactive-text-default",
            "chat-text-muted",
            "input-placeholder-text-default",
            "channel-text-area-placeholder",
        ],
    },
    Area {
        id: "icons",
        name: "Icons",
        help: "Toolbar, channel and message box icons.",
        tokens: &[
            "icon-default",
            "icon-strong",
            "interactive-icon-default",
            "interactive-icon-hover",
            "interactive-icon-active",
            "chat-input-icon-default-tint",
        ],
    },
    Area {
        id: "links",
        name: "Links",
        help: "Links in messages.",
        tokens: &["text-link", "icon-link"],
    },
    Area {
        id: "buttons",
        name: "Buttons",
        help: "Main buttons and the send button.",
        tokens: &[
            "control-primary-background-default",
            "control-primary-background-hover",
            "control-primary-background-active",
            "control-primary-border-default",
            "control-primary-border-hover",
            "control-primary-border-active",
            "interactive-accent-background-default",
            "interactive-accent-background-hover",
            "interactive-accent-background-active",
            "interactive-accent-background-selected",
            "chat-input-send-button-active-background",
        ],
    },
    Area {
        id: "mentions",
        name: "Mentions",
        help: "@mentions and messages that mention you.",
        tokens: &[
            "mention-background",
            "message-mentioned-background-default",
            "message-mentioned-background-hover",
            "message-highlight-background-default",
            "message-highlight-background-hover",
        ],
    },
    Area {
        id: "borders",
        name: "Borders",
        help: "Lines between parts of the window and around boxes.",
        tokens: &[
            "border-subtle",
            "border-muted",
            "border-normal",
            "border-strong",
            "app-frame-border",
            "chat-border",
            "card-border-default",
            "input-border-default",
        ],
    },
    Area {
        id: "scrollbars",
        name: "Scrollbars",
        help: "The bars you drag to scroll.",
        tokens: &[
            "scrollbar-auto-thumb",
            "scrollbar-thin-thumb",
            "scrollbar-auto-scrollbar-color-thumb",
        ],
    },
];

pub fn get(id: &str) -> Option<&'static Area> {
    AREAS.iter().find(|a| a.id == id)
}

fn covers(area: &Area, token: &str) -> bool {
    area.tokens.iter().any(|t| match t.strip_suffix('*') {
        Some(prefix) => token.starts_with(prefix),
        None => *t == token,
    })
}

/// `token` is one of area `id`'s
pub fn in_area(id: &str, token: &str) -> bool {
    get(id).is_some_and(|a| covers(a, token))
}

/// the area colour `token` gets, the first area listing it wins
pub fn colour_of<'a>(
    token: &str,
    areas: impl IntoIterator<Item = (&'a str, u32)>,
) -> Option<u32> {
    let set: Vec<(&str, u32)> = areas.into_iter().collect();
    AREAS
        .iter()
        .filter(|a| covers(a, token))
        .find_map(|a| set.iter().find(|(id, _)| *id == a.id).map(|&(_, c)| c))
}

fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |v: u32, s: u32| (v >> s) & 0xff;
    let m = |s: u32| {
        let (x, y) = (ch(a, s) as f32, ch(b, s) as f32);
        ((x + (y - x) * t).round() as u32).min(255) << s
    };
    m(24) | m(16) | m(8)
}

/// `colour` (0xRRGGBBAA) as `token` gets it. opaque colours keep the token's own alpha
/// (`before`), states move toward white (dark) or black (light)
pub fn shade(colour: u32, before: u32, token: &str, dark: bool) -> u32 {
    let lift = if dark { 0xffff_ff00 } else { 0x0000_0000 };
    let t = if token.ends_with("-strong") && token.starts_with("text") {
        0.35
    } else if token.contains("pressed") || token.contains("active") || token.contains("selected")
    {
        0.12
    } else if token.contains("highest") {
        0.08
    } else if token.contains("hover") {
        0.06
    } else if token.contains("higher") {
        0.04
    } else {
        0.0
    };
    let rgb = if t > 0.0 {
        mix(colour, lift, t)
    } else {
        colour & 0xffff_ff00
    };
    let alpha = if colour & 0xff == 0xff {
        before & 0xff
    } else {
        colour & 0xff
    };
    rgb | alpha
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_tokens_look_like_discords() {
        for (i, a) in AREAS.iter().enumerate() {
            assert!(AREAS[i + 1..].iter().all(|b| b.id != a.id), "{}", a.id);
            for t in a.tokens {
                let t = t.trim_end_matches('*');
                assert!(
                    t.bytes().all(|b| b.is_ascii_lowercase() || b == b'-'),
                    "{t}"
                );
            }
        }
    }

    #[test]
    fn tokens_take_their_area() {
        let set = [("chat", 0x1122_33ff), ("message-box", 0x4455_66ff)];
        assert_eq!(colour_of("chat-background", set), Some(0x1122_33ff));
        assert_eq!(colour_of("channeltextarea-background", set), Some(0x4455_66ff));
        assert_eq!(colour_of("text-default", set), None);
    }

    #[test]
    fn alpha_and_states() {
        // translucent tokens stay translucent
        assert_eq!(shade(0xff00_00ff, 0xffff_ff14, "background-mod-subtle", true), 0xff00_0014);
        // a colour with its own alpha wins
        assert_eq!(shade(0xff00_0080, 0x0000_00ff, "chat-background", true), 0xff00_0080);
        // hover is a little lighter in dark, darker in light
        let hover = shade(0x2020_20ff, 0x0000_00ff, "control-primary-background-hover", true);
        assert!(hover >> 24 > 0x20);
        let hover = shade(0x8080_80ff, 0x0000_00ff, "control-primary-background-hover", false);
        assert!(hover >> 24 < 0x80);
    }
}
