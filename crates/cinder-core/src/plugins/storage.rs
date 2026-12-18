//! Each plugin's own storage: string keys and values in
//! `%LocalAppData%\Cinder\plugin-data\<id>.json`, written atomically.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

pub const MAX_KEY: usize = 256;
pub const MAX_VALUE: usize = 64 * 1024;
pub const MAX_TOTAL: usize = 1024 * 1024;

pub struct Storage {
    path: Option<PathBuf>,
    values: BTreeMap<String, String>,
}

impl Storage {
    /// Storage at `path` (`None`: in memory only).
    pub fn open(path: Option<PathBuf>) -> Storage {
        let values = path
            .as_ref()
            .and_then(|p| fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Storage { path, values }
    }

    pub fn get(&self, key: &str) -> Option<String> {
        self.values.get(key).cloned()
    }

    pub fn keys(&self) -> Vec<String> {
        self.values.keys().cloned().collect()
    }

    pub fn set(&mut self, key: String, value: String) -> Result<(), String> {
        if key.len() > MAX_KEY {
            return Err(format!("keys can be up to {MAX_KEY} bytes"));
        }
        if value.len() > MAX_VALUE {
            return Err(format!("values can be up to {} KiB", MAX_VALUE / 1024));
        }
        let old = self.values.get(&key).map_or(0, |v| key.len() + v.len());
        if self.total() - old + key.len() + value.len() > MAX_TOTAL {
            return Err(format!(
                "a plugin can store up to {} MiB",
                MAX_TOTAL / (1024 * 1024)
            ));
        }
        self.values.insert(key, value);
        self.save()
    }

    pub fn delete(&mut self, key: &str) -> Result<(), String> {
        if self.values.remove(key).is_some() {
            self.save()?;
        }
        Ok(())
    }

    fn total(&self) -> usize {
        self.values.iter().map(|(k, v)| k.len() + v.len()).sum()
    }

    fn save(&self) -> Result<(), String> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let write = || -> std::io::Result<()> {
            if let Some(dir) = path.parent() {
                fs::create_dir_all(dir)?;
            }
            let tmp = path.with_extension("json.tmp");
            fs::write(
                &tmp,
                serde_json::to_vec(&self.values).map_err(std::io::Error::other)?,
            )?;
            fs::rename(&tmp, path)
        };
        write().map_err(|e| format!("couldn't save: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn values_persist_within_limits() {
        let dir = TempDir::new("plugin-storage");
        let path = dir.path().join("p.json");
        let mut s = Storage::open(Some(path.clone()));
        s.set("a".into(), "1".into()).unwrap();
        s.set("b".into(), "2".into()).unwrap();
        s.delete("b").unwrap();
        assert!(s.set("k".repeat(MAX_KEY + 1), "x".into()).is_err());
        assert!(s.set("big".into(), "x".repeat(MAX_VALUE + 1)).is_err());
        let s = Storage::open(Some(path));
        assert_eq!(s.get("a").as_deref(), Some("1"));
        assert_eq!(s.keys(), ["a"]);
        // The total is capped too.
        let mut m = Storage::open(None);
        for i in 0..(MAX_TOTAL / MAX_VALUE) - 1 {
            m.set(format!("{i}"), "x".repeat(MAX_VALUE)).unwrap();
        }
        assert!(m.set("last".into(), "x".repeat(MAX_VALUE)).is_err());
        // Replacing a value counts only the new one.
        m.set("0".into(), "y".repeat(MAX_VALUE)).unwrap();
    }
}
