//! Themes that ship inside Cinder. Each is a palette theme (tint + accent), so
//! it recolours all of Discord's ~750 colours, not just a handful, and keeps
//! working when Discord adds new ones.

/// Ids of built-in themes start with this, so they can't clash with files.
pub const PREFIX: &str = "builtin:";

pub struct Builtin {
    /// Without the prefix.
    pub id: &'static str,
    pub json: &'static str,
}

pub const BUILTINS: &[Builtin] = &[
    Builtin {
        id: "ember",
        json: r##"{
  "name": "Ember",
  "author": "Cinder",
  "description": "Warm charcoal and glowing orange, like coals in a fire.",
  "mode": "dark",
  "palette": { "tint": "#211915", "accent": "#ff6b2b", "strength": 0.9 }
}"##,
    },
    Builtin {
        id: "abyss",
        json: r##"{
  "name": "Abyss",
  "author": "Cinder",
  "description": "Deep-sea navy with an electric cyan accent.",
  "mode": "dark",
  "palette": { "tint": "#0d1626", "accent": "#29b6f6" }
}"##,
    },
    Builtin {
        id: "amethyst",
        json: r##"{
  "name": "Amethyst",
  "author": "Cinder",
  "description": "Dusky violet with soft lavender highlights.",
  "mode": "dark",
  "palette": { "tint": "#1c1629", "accent": "#b388ff" }
}"##,
    },
    Builtin {
        id: "verdant",
        json: r##"{
  "name": "Verdant",
  "author": "Cinder",
  "description": "Midnight forest greens with a fresh mint accent.",
  "mode": "dark",
  "palette": { "tint": "#111d18", "accent": "#34d399" }
}"##,
    },
    Builtin {
        id: "neon-dusk",
        json: r##"{
  "name": "Neon Dusk",
  "author": "Cinder",
  "description": "Indigo night sky lit by hot magenta neon.",
  "mode": "dark",
  "palette": { "tint": "#170f2b", "accent": "#ff4fd8" }
}"##,
    },
    Builtin {
        id: "crimson",
        json: r##"{
  "name": "Crimson",
  "author": "Cinder",
  "description": "Near-black wine with a bold crimson accent.",
  "mode": "dark",
  "palette": { "tint": "#1c1012", "accent": "#ff4757" }
}"##,
    },
    Builtin {
        id: "obsidian",
        json: r##"{
  "name": "Obsidian",
  "author": "Cinder",
  "description": "Pure, deep black with a touch of gold. Easy on OLED screens.",
  "mode": "dark",
  "palette": { "tint": "#0e0e10", "accent": "#f4c542", "strength": 1.0 }
}"##,
    },
    Builtin {
        id: "rosewater",
        json: r##"{
  "name": "Rosewater",
  "author": "Cinder",
  "description": "A soft, blush-pink light theme with rose accents.",
  "mode": "light",
  "palette": { "tint": "#fdf2f5", "accent": "#e0457b" }
}"##,
    },
    Builtin {
        id: "sandstone",
        json: r##"{
  "name": "Sandstone",
  "author": "Cinder",
  "description": "A warm, sandy light theme with amber accents.",
  "mode": "light",
  "palette": { "tint": "#f7f1e8", "accent": "#c9772b" }
}"##,
    },
];

/// The JSON of a built-in theme, by full id (`builtin:<id>`).
pub fn get(full_id: &str) -> Option<&'static str> {
    let id = full_id.strip_prefix(PREFIX)?;
    BUILTINS.iter().find(|b| b.id == id).map(|b| b.json)
}
