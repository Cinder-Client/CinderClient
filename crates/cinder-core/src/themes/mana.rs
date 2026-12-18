//! Phoenix's embedded theme JSON ("Mana" tokens) and same-length edits to it.
//!
//! Phoenix embeds its themes as one JSON document and parses it once, at
//! start-up, into a fixed struct:
//!
//! ```json
//! { "name": "Mana", "author": "Discord", ...,
//!   "themes": [ { "name": "Dark", "id": "dark", "mode": "dark",
//!                 "colors": { "background-brand": "#5865f2ff", ... },
//!                 "shadows": ..., "high_contrast": ... }, ... ] }
//! ```
//!
//! Every colour value is exactly `#rrggbbaa` (9 bytes). We overwrite values in
//! place with other 9-byte values, so the document's length, layout and keys
//! never change, and the parser sees a document it is guaranteed to accept.
//!
//! [`scan`] walks the JSON and records, in document order, the byte offset of
//! every colour value. Document order matters: Phoenix's parsed table in memory
//! holds the colours in the same order (verified: 752 of 752 match), which is
//! what live theme switching relies on.

/// The start of Phoenix's theme document; it must occur exactly once.
pub const ANCHOR: &[u8] = b"{\n  \"name\": \"Mana\",\n  \"author\": \"Discord\"";

/// A colour value as Phoenix writes it: `#rrggbbaa`.
pub type Color = [u8; 9];

#[derive(Debug, Default)]
pub struct ManaDoc {
    /// Length of the whole document in bytes (from the opening `{`).
    pub len: usize,
    pub themes: Vec<ManaTheme>,
}

#[derive(Debug, Default)]
pub struct ManaTheme {
    pub id: String,
    pub mode: String,
    /// (token, offset from the document start of its 9 value bytes), in
    /// document order.
    pub colors: Vec<(String, usize)>,
}

/// Walk the document starting at `buf[0]` and find every colour value.
/// `buf` may extend past the document's end. Errors on anything unexpected.
pub fn scan(buf: &[u8]) -> Result<ManaDoc, String> {
    let mut p = Parser {
        b: buf,
        i: 0,
        path: Vec::new(),
        doc: ManaDoc::default(),
    };
    p.ws();
    if p.peek() != Some(b'{') {
        return Err("theme document doesn't start with '{'".into());
    }
    p.value(0)?;
    p.doc.len = p.i;
    if p.doc.themes.is_empty() {
        return Err("theme document has no \"themes\"".into());
    }
    for (n, t) in p.doc.themes.iter().enumerate() {
        if t.colors.is_empty() {
            return Err(format!("theme #{n} ({}) has no colours", t.id));
        }
    }
    Ok(p.doc)
}

#[derive(Debug, PartialEq, Eq)]
enum Seg {
    Key(String),
    Index(usize),
}

struct Parser<'a> {
    b: &'a [u8],
    i: usize,
    path: Vec<Seg>,
    doc: ManaDoc,
}

const MAX_DEPTH: usize = 64;

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\n' | b'\r' | b'\t')) {
            self.i += 1;
        }
    }

    fn expect(&mut self, c: u8) -> Result<(), String> {
        self.ws();
        if self.peek() == Some(c) {
            self.i += 1;
            Ok(())
        } else {
            Err(format!("expected '{}' at byte {}", c as char, self.i))
        }
    }

    fn value(&mut self, depth: usize) -> Result<(), String> {
        if depth > MAX_DEPTH {
            return Err("theme document nests too deeply".into());
        }
        self.ws();
        match self.peek() {
            Some(b'{') => self.object(depth),
            Some(b'[') => self.array(depth),
            Some(b'"') => {
                let (start, end) = self.string()?;
                let b = self.b;
                self.on_string(start, &b[start..end]);
                Ok(())
            }
            Some(b't') => self.literal(b"true"),
            Some(b'f') => self.literal(b"false"),
            Some(b'n') => self.literal(b"null"),
            Some(b'-' | b'0'..=b'9') => {
                while matches!(
                    self.peek(),
                    Some(b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
                ) {
                    self.i += 1;
                }
                Ok(())
            }
            _ => Err(format!("unexpected byte at {}", self.i)),
        }
    }

    fn object(&mut self, depth: usize) -> Result<(), String> {
        self.i += 1; // '{'
        self.ws();
        if self.peek() == Some(b'}') {
            self.i += 1;
            return Ok(());
        }
        loop {
            self.ws();
            let (start, end) = self.string()?;
            let key = String::from_utf8_lossy(&self.b[start..end]).into_owned();
            self.expect(b':')?;
            self.path.push(Seg::Key(key));
            self.value(depth + 1)?;
            self.path.pop();
            self.ws();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b'}') => {
                    self.i += 1;
                    return Ok(());
                }
                _ => return Err(format!("expected ',' or '}}' at byte {}", self.i)),
            }
        }
    }

    fn array(&mut self, depth: usize) -> Result<(), String> {
        self.i += 1; // '['
        self.ws();
        if self.peek() == Some(b']') {
            self.i += 1;
            return Ok(());
        }
        let mut idx = 0;
        loop {
            if self.path == [Seg::Key("themes".into())] && self.doc.themes.len() == idx {
                self.doc.themes.push(ManaTheme::default());
            }
            self.path.push(Seg::Index(idx));
            self.value(depth + 1)?;
            self.path.pop();
            idx += 1;
            self.ws();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b']') => {
                    self.i += 1;
                    return Ok(());
                }
                _ => return Err(format!("expected ',' or ']' at byte {}", self.i)),
            }
        }
    }

    /// Returns the byte range of the string's raw (still-escaped) content,
    /// excluding the quotes.
    fn string(&mut self) -> Result<(usize, usize), String> {
        if self.peek() != Some(b'"') {
            return Err(format!("expected a string at byte {}", self.i));
        }
        self.i += 1;
        let start = self.i;
        loop {
            match self.peek() {
                None => return Err("unterminated string".into()),
                Some(b'\\') => self.i += 2,
                Some(b'"') => {
                    let end = self.i;
                    self.i += 1;
                    return Ok((start, end));
                }
                Some(_) => self.i += 1,
            }
        }
    }

    fn literal(&mut self, word: &[u8]) -> Result<(), String> {
        if self.b.get(self.i..self.i + word.len()) == Some(word) {
            self.i += word.len();
            Ok(())
        } else {
            Err(format!("bad literal at byte {}", self.i))
        }
    }

    fn on_string(&mut self, start: usize, raw: &[u8]) {
        let [Seg::Key(themes), Seg::Index(n), rest @ ..] = self.path.as_slice() else {
            return;
        };
        if themes != "themes" {
            return;
        }
        let Some(theme) = self.doc.themes.get_mut(*n) else {
            return;
        };
        match rest {
            [Seg::Key(k)] if k == "id" => theme.id = String::from_utf8_lossy(raw).into_owned(),
            [Seg::Key(k)] if k == "mode" => theme.mode = String::from_utf8_lossy(raw).into_owned(),
            [Seg::Key(colors), Seg::Key(token)] if colors == "colors" && is_color(raw) => {
                theme.colors.push((token.clone(), start));
            }
            _ => {}
        }
    }
}

fn is_color(raw: &[u8]) -> bool {
    raw.len() == 9 && raw[0] == b'#' && raw[1..].iter().all(u8::is_ascii_hexdigit)
}

/// `#rrggbb` / `#rrggbbaa` (any case) -> `0xRRGGBBAA`.
pub fn parse_color(value: &str) -> Option<u32> {
    let hex = value.strip_prefix('#')?;
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let v = u32::from_str_radix(hex, 16).ok()?;
    match hex.len() {
        6 => Some((v << 8) | 0xff),
        8 => Some(v),
        _ => None,
    }
}

/// The 9 bytes Phoenix's document uses for a colour: `#rrggbbaa`, lowercase.
pub fn to_hex9(v: u32) -> Color {
    let s = format!("#{v:08x}");
    let mut out = [0u8; 9];
    out.copy_from_slice(s.as_bytes());
    out
}

/// Read the colour values of one theme, in document order.
pub fn read_values(buf: &[u8], theme: &ManaTheme) -> Option<Vec<u32>> {
    theme
        .colors
        .iter()
        .map(|(_, off)| {
            let raw = buf.get(*off..off + 9)?;
            parse_color(std::str::from_utf8(raw).ok()?)
        })
        .collect()
}
#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = r##"{
  "name": "Mana",
  "author": "Discord",
  "generated": "x",
  "themes": [
    {
      "name": "Dark",
      "id": "dark",
      "mode": "dark",
      "colors": {
        "background-brand": "#5865f2ff",
        "text-default": "#dbdee1ff"
      },
      "shadows": { "low": [1, 2.5, -3e2], "ok": true, "none": null },
      "high_contrast": { "colors": { "background-brand": "#000000ff" } }
    },
    {
      "name": "Light",
      "id": "light",
      "mode": "light",
      "colors": {
        "background-brand": "#5865f2ff",
        "text-default": "#313338ff"
      }
    },
    {
      "name": "Midnight",
      "id": "midnight",
      "mode": "dark",
      "colors": { "background-brand": "#5865f2ff", "esc\"aped": "#111111ff" }
    }
  ]
}trailing bytes that are not part of the document"##;

    #[test]
    fn anchor_matches_the_document_start() {
        assert!(DOC.as_bytes().starts_with(ANCHOR));
    }

    #[test]
    fn scan_finds_themes_modes_and_colours_in_order() {
        let doc = scan(DOC.as_bytes()).unwrap();
        assert_eq!(&DOC[doc.len - 1..doc.len], "}");
        assert!(DOC[doc.len..].starts_with("trailing"));
        let ids: Vec<_> = doc
            .themes
            .iter()
            .map(|t| (t.id.as_str(), t.mode.as_str()))
            .collect();
        assert_eq!(
            ids,
            [("dark", "dark"), ("light", "light"), ("midnight", "dark")]
        );

        let dark = &doc.themes[0];
        let tokens: Vec<_> = dark.colors.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(
            tokens,
            ["background-brand", "text-default"],
            "high_contrast colours must not be picked up"
        );
        let off = dark.colors[0].1;
        assert_eq!(&DOC[off..off + 9], "#5865f2ff");
    }

    #[test]
    fn read_values_follow_document_order() {
        let doc = scan(DOC.as_bytes()).unwrap();
        assert_eq!(
            read_values(DOC.as_bytes(), &doc.themes[1]).unwrap(),
            [0x5865_f2ff, 0x3133_38ff]
        );
    }

    #[test]
    fn writing_hex9_keeps_the_document_valid() {
        let mut buf = DOC.as_bytes().to_vec();
        let doc = scan(&buf).unwrap();
        let off = doc.themes[0].colors[0].1;
        buf[off..off + 9].copy_from_slice(&to_hex9(0xe859_0cff));
        let after = scan(&buf).unwrap();
        assert_eq!(after.len, doc.len);
        let json: serde_json::Value = serde_json::from_slice(&buf[..after.len]).unwrap();
        assert_eq!(json["themes"][0]["colors"]["background-brand"], "#e8590cff");
        assert_eq!(
            json["themes"][0]["high_contrast"]["colors"]["background-brand"],
            "#000000ff"
        );
    }

    #[test]
    fn colours_parse_and_format() {
        assert_eq!(parse_color("#E8590C"), Some(0xe859_0cff));
        assert_eq!(parse_color("#e8590c80"), Some(0xe859_0c80));
        assert_eq!(parse_color("e8590c"), None);
        assert_eq!(parse_color("#e859"), None);
        assert_eq!(parse_color("#gg590c"), None);
        assert_eq!(&to_hex9(0x0a0b_0c0d), b"#0a0b0c0d");
    }

    #[test]
    fn scan_rejects_garbage() {
        assert!(scan(b"not json").is_err());
        assert!(scan(b"{\"themes\": [ {\"id\": \"x\", \"colors\": {}} ]}").is_err());
        assert!(scan(b"{\"themes\": [ {\"id\": \"x\", \"colors\": {\"a\": \"#000000ff\"").is_err());
        assert!(scan(b"{}").is_err());
    }

    /// Run against a copy of the real document (not committed: it is Discord's
    /// data). `CINDER_MANA_JSON=path cargo test -p cinder-core -- --ignored`
    #[test]
    #[ignore]
    fn real_document() {
        let Some(path) = std::env::var_os("CINDER_MANA_JSON") else {
            return;
        };
        let buf = std::fs::read(path).unwrap();
        assert!(buf.starts_with(ANCHOR));
        let doc = scan(&buf).unwrap();
        // The embedded file ends with "}\n"; the document itself ends at '}'.
        assert!(
            buf[doc.len..].iter().all(u8::is_ascii_whitespace),
            "document should span the whole extract"
        );
        for t in &doc.themes {
            let values = read_values(&buf, t).unwrap();
            println!("{:10} mode={:6} colours={}", t.id, t.mode, values.len());
            assert_eq!(values.len(), t.colors.len());
        }
    }
}
