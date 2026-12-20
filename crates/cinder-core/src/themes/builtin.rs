//! themes shipped inside cinder, from the repo's themes folder (one json per theme,
//! listed here so each one gets reviewed in). all palette themes (tint + accent) so they
//! recolour all ~750 colours and keep working when discord adds new ones

/// built-in ids start with this so they can't clash with files
pub const PREFIX: &str = "builtin:";

pub struct Builtin {
    /// without the prefix, = the file name in themes/
    pub id: &'static str,
    pub json: &'static str,
}

const fn builtin(id: &'static str, json: &'static str) -> Builtin {
    Builtin { id, json }
}

/// order = the themes page's order
pub const BUILTINS: &[Builtin] = &[
    builtin("ember", include_str!("../../../../themes/ember.json")),
    builtin("abyss", include_str!("../../../../themes/abyss.json")),
    builtin("amethyst", include_str!("../../../../themes/amethyst.json")),
    builtin("verdant", include_str!("../../../../themes/verdant.json")),
    builtin("neon-dusk", include_str!("../../../../themes/neon-dusk.json")),
    builtin("crimson", include_str!("../../../../themes/crimson.json")),
    builtin("obsidian", include_str!("../../../../themes/obsidian.json")),
    builtin("rosewater", include_str!("../../../../themes/rosewater.json")),
    builtin("sandstone", include_str!("../../../../themes/sandstone.json")),
];

pub fn get(full_id: &str) -> Option<&'static str> {
    let id = full_id.strip_prefix(PREFIX)?;
    BUILTINS.iter().find(|b| b.id == id).map(|b| b.json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// a theme added to themes/ but not listed here (or the other way) would be lost
    #[test]
    fn every_file_in_the_themes_folder_is_listed_and_valid() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../themes");
        let mut files: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter_map(|e| e.file_name().to_str()?.strip_suffix(".json").map(String::from))
            .collect();
        files.sort();
        let mut listed: Vec<String> = BUILTINS.iter().map(|b| b.id.to_string()).collect();
        listed.sort();
        assert_eq!(files, listed, "themes/*.json and BUILTINS differ");
        for b in BUILTINS {
            let t = crate::catalog::parse_theme(b.id, b.json.as_bytes());
            assert!(t.problems.is_empty(), "{}: {:?}", b.id, t.problems);
            assert!(t.palette, "{}: built-ins are palette themes", b.id);
            assert!(t.author.is_some() && t.description.is_some(), "{}: needs author + description", b.id);
        }
    }
}
