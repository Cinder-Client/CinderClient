//! Experimental: a "Cinder" section in Discord's own settings sidebar.
//!
//! Phoenix's settings menu is a static tree of fixed-size node records in
//! `.rdata`: `$Root` → sections → sidebar items → panels → categories →
//! settings. Each record holds its id, a translation key with English text,
//! a slice of children, and a kind (1 section, 2 sidebar item, 3 panel, ...).
//!
//! At start-up (from `DllMain`, before Phoenix reads the tree) we build a copy
//! of `$Root`'s section list with one extra section, "Cinder", holding
//! "Plugins" and "Themes" items, and point `$Root` at it. Our records are
//! byte-for-byte copies of Discord's own (same layout, same flags) with only
//! the id, text and children changed. Nothing is located by address: `$Root`
//! is found by its id and checked structurally, and must match exactly once.
//!
//! Discord has no page for our items yet; what it does when one is clicked is
//! what this experiment finds out.
//!
//! Crash guard: a marker file is written when the patch is applied and
//! removed when Discord exits normally. If it's still there at the next start,
//! the last session ended abruptly, so the experiment switches itself off.

use crate::{image, paths, settings::Settings};
use cinder_locator::{scan::find_bytes, Pe};
use std::sync::OnceLock;

/// Size of one node record.
pub(crate) const REC: usize = 0xC8;
const OFF_ID: usize = 0x40;
const OFF_TERMS: usize = 0x50;
const OFF_KIDS: usize = 0x60;
const OFF_KEY: usize = 0x70;
const OFF_TEXT: usize = 0x80;
const OFF_KIND: usize = 0xC0;

const KIND_SECTION: u64 = 1;
const KIND_ITEM: u64 = 2;
const KIND_PANEL: u64 = 3;

/// What happened at start-up, for the settings window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebarState {
    Off,
    Applied,
    Failed(String),
    /// The previous session with the patch ended abruptly; switched off.
    AutoDisabled,
}

static STATE: OnceLock<SidebarState> = OnceLock::new();
/// The marker path as UTF-16, prepared up front so removing it at exit needs
/// no allocation (other threads are gone by then and may hold the heap lock).
static MARKER_W: OnceLock<Vec<u16>> = OnceLock::new();

pub fn startup_state() -> SidebarState {
    STATE.get().cloned().unwrap_or(SidebarState::Off)
}

fn marker() -> Option<std::path::PathBuf> {
    paths::root().map(|r| r.join("sidebar-pending"))
}

/// Run from `DllMain` at attach.
pub fn apply_at_startup() {
    let mut settings = Settings::load();
    let marker = marker();
    let state = if !settings.experimental_sidebar {
        if let Some(m) = &marker {
            let _ = std::fs::remove_file(m);
        }
        SidebarState::Off
    } else if marker.as_ref().is_some_and(|m| m.exists()) {
        log::warn!("sidebar: Discord didn't close normally last time with the Cinder sidebar on; switching it off");
        settings.experimental_sidebar = false;
        if let Err(e) = settings.save() {
            log::warn!("sidebar: couldn't save settings: {e}");
        }
        if let Some(m) = &marker {
            let _ = std::fs::remove_file(m);
        }
        SidebarState::AutoDisabled
    } else {
        match apply() {
            Ok(()) => {
                if let Some(m) = &marker {
                    if let Some(dir) = m.parent() {
                        let _ = std::fs::create_dir_all(dir);
                    }
                    let _ = std::fs::write(m, std::process::id().to_string());
                    use std::os::windows::ffi::OsStrExt;
                    let wide: Vec<u16> = m.as_os_str().encode_wide().chain(Some(0)).collect();
                    let _ = MARKER_W.set(wide);
                }
                log::info!("sidebar: added the Cinder section to Discord's settings");
                SidebarState::Applied
            }
            Err(e) => {
                log::warn!("sidebar: not added: {e}");
                SidebarState::Failed(e)
            }
        }
    };
    let _ = STATE.set(state);
}

/// Run from `DllMain` at process detach (normal exit only). No allocation.
pub fn on_exit() {
    if let Some(w) = MARKER_W.get() {
        unsafe { windows_sys::Win32::Storage::FileSystem::DeleteFileW(w.as_ptr()) };
    }
}

/// What [`apply`] found, for code that runs after it has patched the sidebar
/// (and so can't find its pieces again the same way).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Found {
    pub sidebar_fn: u32,
    pub label_fn: u32,
}
static FOUND: OnceLock<Found> = OnceLock::new();

/// The sidebar's pieces, once Cinder's rows are in.
pub(crate) fn found() -> Option<Found> {
    FOUND.get().copied()
}

fn apply() -> Result<(), String> {
    let module = image::MainModule::current().ok_or("can't find Discord's main module")?;
    let pe = module
        .parse()
        .map_err(|e| format!("can't parse Discord's image: {e}"))?;

    // The sidebar: Cinder's section, holding one row per entry of
    // `sidebar_rows::ROWS` on pages nothing else uses, labelled by a hook.
    // All or nothing: without the labels the rows would show Discord's names.
    let base = module.base as u64;
    let table = crate::sidebar_table::locate_cached(&pe, base)?;
    let sidebar_fn = crate::sidebar_table::function_of(&pe, &table)?;
    let rows = crate::sidebar_rows::locate(&pe, sidebar_fn)?;
    let click = crate::sidebar_click::locate(&pe, base, sidebar_fn, &rows)?;
    let unused = unused_pages(&pe, base)?;
    static PAGES: OnceLock<Vec<u8>> = OnceLock::new();
    let pages: &'static [u8] =
        PAGES.get_or_init(|| unused[..crate::sidebar_rows::ROWS.len()].to_vec());
    crate::sidebar_rows::install(module.base as usize, &rows, pages)?;
    crate::sidebar_click::install(module.base as usize, &click, pages)?;
    crate::sidebar_table::install(&pe, &table, module.base as usize, module.size, pages)?;
    let _ = FOUND.set(Found {
        sidebar_fn,
        label_fn: rows.label,
    });
    log::info!("sidebar: Cinder's rows use pages {pages:?}");
    // Cosmetic: without it the rows show Discord's icons for those pages.
    let icons = crate::sidebar_icons::locate_cached(&pe, sidebar_fn, pages).and_then(|l| {
        crate::sidebar_icons::install(&pe, &l, module.base as usize, module.size, pages)
    });
    if let Err(e) = icons {
        log::warn!("sidebar: Cinder's rows keep Discord's icons: {e}");
    }

    // The settings search, which reads the tree.
    if let Err(e) = apply_search(&module, &pe) {
        log::warn!("sidebar: Cinder won't show in the settings search: {e}");
    }
    Ok(())
}

/// Pages that no sidebar section and no settings id use, lowest first: free
/// for Cinder's rows. At least as many as Cinder has rows, or an error.
pub(crate) fn unused_pages(pe: &Pe, ptr_base: u64) -> Result<Vec<u8>, String> {
    let table = crate::sidebar_table::locate_cached(pe, ptr_base)?;
    let mut used = crate::sidebar_table::section_pages(pe, ptr_base, &table);
    used.extend(crate::sidebar_hook::lookup_pages(pe, ptr_base)?);
    let max = used.iter().copied().max().unwrap_or(0);
    let unused: Vec<u8> = (0..max).filter(|p| !used.contains(p)).collect();
    if unused.len() < crate::sidebar_rows::ROWS.len() {
        return Err(format!(
            "only {} free settings page(s) for Cinder's rows",
            unused.len()
        ));
    }
    Ok(unused)
}

fn apply_search(module: &image::MainModule, pe: &Pe) -> Result<(), String> {
    let tree = Tree {
        pe,
        ptr_base: module.base as u64,
    };
    let root = locate_root_cached(&tree)?;
    let plan = Plan::build(&tree, root)?;
    // Hook first: if it can't go in, the tree is left alone.
    crate::sidebar_hook::install(pe, module.base as usize)?;
    let built = plan.materialize();

    // Repoint $Root's children: two words in a read-only record.
    let mut patch = [0u8; 16];
    patch[..8].copy_from_slice(&(built.sections_ptr as u64).to_le_bytes());
    patch[8..].copy_from_slice(&(built.count as u64).to_le_bytes());
    let addr = module.base as usize + root as usize + OFF_KIDS;
    unsafe { image::write_readonly(addr, &patch) }
}

// ------------------------------------------------------------ the tree ---

/// Read access to node records. `ptr_base` turns stored pointers into RVAs:
/// the module base at run time, the preferred image base for a file on disk.
pub(crate) struct Tree<'a> {
    pub pe: &'a Pe<'a>,
    pub ptr_base: u64,
}

fn word(rec: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(rec[off..off + 8].try_into().unwrap())
}

fn set_word(rec: &mut [u8], off: usize, v: u64) {
    rec[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

fn set_str(rec: &mut [u8], off: usize, s: &'static str) {
    set_word(rec, off, s.as_ptr() as u64);
    set_word(rec, off + 8, s.len() as u64);
}

impl Tree<'_> {
    fn rva(&self, ptr: u64) -> Option<u32> {
        let rva = ptr.checked_sub(self.ptr_base)?;
        (rva < self.pe.size_of_image as u64).then_some(rva as u32)
    }

    fn rec(&self, rva: u32) -> Option<&[u8]> {
        self.pe.read_rva(rva, REC)
    }

    fn str_at(&self, rec: &[u8], off: usize) -> Option<&str> {
        let (ptr, len) = (word(rec, off), word(rec, off + 8));
        if len == 0 || len > 256 {
            return None;
        }
        std::str::from_utf8(self.pe.read_rva(self.rva(ptr)?, len as usize)?).ok()
    }

    fn id(&self, rec: &[u8]) -> Option<&str> {
        self.str_at(rec, OFF_ID)
    }

    /// Children as RVAs of their records.
    fn children(&self, rec: &[u8]) -> Option<Vec<u32>> {
        let n = word(rec, OFF_KIDS + 8) as usize;
        if n == 0 {
            return Some(Vec::new());
        }
        if n > 256 {
            return None;
        }
        let first = self.rva(word(rec, OFF_KIDS))?;
        let kids: Vec<u32> = (0..n).map(|i| first + (i * REC) as u32).collect();
        kids.iter()
            .all(|&k| self.rec(k).is_some_and(|r| self.id(r).is_some()))
            .then_some(kids)
    }
}

fn kind(rec: &[u8]) -> u64 {
    word(rec, OFF_KIND)
}

/// Find `$Root`: a record whose id is exactly "$Root" and whose children are
/// all sections. Exactly one, or an error.
pub(crate) fn locate_root(tree: &Tree) -> Result<u32, String> {
    let mut found = Vec::new();
    for s in find_bytes(tree.pe, b"$Root", &[".rdata"]) {
        let mut needle = [0u8; 16];
        needle[..8].copy_from_slice(&(tree.ptr_base + s.rva as u64).to_le_bytes());
        needle[8..].copy_from_slice(&5u64.to_le_bytes());
        for h in find_bytes(tree.pe, &needle, &[".rdata"]) {
            let Some(r) = h.rva.checked_sub(OFF_ID as u32) else {
                continue;
            };
            if is_root(tree, r) {
                found.push(r);
            }
        }
    }
    found.sort_unstable();
    found.dedup();
    match found.as_slice() {
        [one] => Ok(*one),
        [] => Err("Discord's settings tree wasn't found in this build".into()),
        many => Err(format!(
            "found {} candidates for Discord's settings tree; refusing to guess",
            many.len()
        )),
    }
}

fn is_root(tree: &Tree, r: u32) -> bool {
    let Some(rec) = tree.rec(r) else { return false };
    if tree.id(rec) != Some("$Root") {
        return false;
    }
    let Some(kids) = tree.children(rec) else {
        return false;
    };
    (2..=32).contains(&kids.len())
        && kids.iter().all(|&k| {
            let c = tree.rec(k).unwrap();
            kind(c) & 0xff == KIND_SECTION && tree.id(c).is_some_and(|id| id.ends_with("_section"))
        })
}

fn locate_root_cached(tree: &Tree) -> Result<u32, String> {
    let cache = tree.pe.build_id().and_then(|b| {
        paths::root().map(|r| r.join("cache").join(format!("settings-root-{b}.txt")))
    });
    if let Some(path) = &cache {
        if let Some(rva) = std::fs::read_to_string(path)
            .ok()
            .and_then(|s| u32::from_str_radix(s.trim(), 16).ok())
        {
            if is_root(tree, rva) {
                return Ok(rva);
            }
        }
    }
    let rva = locate_root(tree)?;
    if let Some(path) = &cache {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, format!("{rva:x}"));
    }
    Ok(rva)
}

// ------------------------------------------------------------ the patch ---

pub(crate) struct Plan {
    sections: Vec<Vec<u8>>,
    insert_at: usize,
    section_tpl: Vec<u8>,
    item_tpl: Vec<u8>,
    panel_tpl: Vec<u8>,
}

pub(crate) struct Built {
    pub sections_ptr: *const u8,
    pub count: usize,
}

/// A node's (id, translation key, English text).
type Label = (&'static str, &'static str, &'static str);

/// Our nodes.
const SECTION: Label = ("cinder_section", "CINDER_SECTION", "Cinder");
/// (sidebar item, its panel).
const ITEMS: [(Label, Label); 2] = [
    (
        ("cinder_plugins_sidebar_item", "CINDER_PLUGINS", "Plugins"),
        ("cinder_plugins_panel", "CINDER_PLUGINS", "Plugins"),
    ),
    (
        ("cinder_themes_sidebar_item", "CINDER_THEMES", "Themes"),
        ("cinder_themes_panel", "CINDER_THEMES", "Themes"),
    ),
];

impl Plan {
    pub(crate) fn build(tree: &Tree, root: u32) -> Result<Plan, String> {
        let root_rec = tree.rec(root).ok_or("can't read the settings root")?;
        let kids = tree
            .children(root_rec)
            .ok_or("can't read the settings sections")?;
        let sections: Vec<Vec<u8>> = kids
            .iter()
            .map(|&k| tree.rec(k).unwrap().to_vec())
            .collect();
        if sections.iter().any(|s| tree.id(s) == Some(SECTION.0)) {
            return Err("the Cinder section is already there".into());
        }

        let ids: Vec<&str> = sections.iter().map(|s| tree.id(s).unwrap_or("")).collect();
        let insert_at = ids
            .iter()
            .position(|&id| id == "games_and_apps_section")
            .map(|i| i + 1)
            .unwrap_or(sections.len() - 1);

        // A plain section (no extra flags) to copy.
        let section_tpl = sections
            .iter()
            .find(|s| kind(s) == KIND_SECTION)
            .ok_or("no plain section to copy")?
            .clone();

        // A plain sidebar item (no badge) with exactly one panel, to copy.
        // App settings first: those are ordinary pages (no upsells).
        let mut order: Vec<&Vec<u8>> = sections.iter().collect();
        order.sort_by_key(|s| tree.id(s) != Some("app_section"));
        let mut tpl = None;
        'outer: for s in order {
            for item in tree.children(s).unwrap_or_default() {
                let rec = tree.rec(item).unwrap();
                if kind(rec) != KIND_ITEM || rec[0] != 0xff {
                    continue;
                }
                let Some(panels) = tree.children(rec) else {
                    continue;
                };
                if let [p] = panels.as_slice() {
                    let prec = tree.rec(*p).unwrap();
                    if kind(prec) == KIND_PANEL && prec[0] == 0xff {
                        tpl = Some((rec.to_vec(), prec.to_vec()));
                        break 'outer;
                    }
                }
            }
        }
        let (item_tpl, panel_tpl) = tpl.ok_or("no plain sidebar item to copy")?;
        Ok(Plan {
            sections,
            insert_at,
            section_tpl,
            item_tpl,
            panel_tpl,
        })
    }

    /// Build our records in memory that is never freed, and the new section
    /// list. Returns where the list is.
    pub(crate) fn materialize(&self) -> Built {
        let alloc = |records: usize| -> &'static mut [u8] {
            // u64 storage keeps records 8-byte aligned, as Discord's are.
            let words: &'static mut [u64] =
                Box::leak(vec![0u64; records * REC / 8].into_boxed_slice());
            unsafe {
                std::slice::from_raw_parts_mut(words.as_mut_ptr().cast::<u8>(), records * REC)
            }
        };

        let panels = alloc(ITEMS.len());
        let items = alloc(ITEMS.len());
        for (i, (item, panel)) in ITEMS.iter().enumerate() {
            let p = &mut panels[i * REC..(i + 1) * REC];
            p.copy_from_slice(&self.panel_tpl);
            fill(p, *panel);
            set_word(p, OFF_KIDS, 8); // no categories: an empty slice
            set_word(p, OFF_KIDS + 8, 0);
            set_word(p, OFF_TERMS, 8);
            set_word(p, OFF_TERMS + 8, 0);
            let panel_ptr = p.as_ptr() as u64;

            let it = &mut items[i * REC..(i + 1) * REC];
            it.copy_from_slice(&self.item_tpl);
            fill(it, *item);
            set_word(it, OFF_KIDS, panel_ptr);
            set_word(it, OFF_KIDS + 8, 1);
            set_word(it, OFF_TERMS, 8);
            set_word(it, OFF_TERMS + 8, 0);
        }

        let mut ours = self.section_tpl.clone();
        fill(&mut ours, SECTION);
        set_word(&mut ours, OFF_KIDS, items.as_ptr() as u64);
        set_word(&mut ours, OFF_KIDS + 8, ITEMS.len() as u64);
        set_word(&mut ours, OFF_TERMS, 8);
        set_word(&mut ours, OFF_TERMS + 8, 0);

        let count = self.sections.len() + 1;
        let list = alloc(count);
        let mut slot = 0;
        for (i, s) in self.sections.iter().enumerate() {
            if i == self.insert_at {
                list[slot * REC..(slot + 1) * REC].copy_from_slice(&ours);
                slot += 1;
            }
            list[slot * REC..(slot + 1) * REC].copy_from_slice(s);
            slot += 1;
        }
        if self.insert_at >= self.sections.len() {
            list[slot * REC..(slot + 1) * REC].copy_from_slice(&ours);
        }
        Built {
            sections_ptr: list.as_ptr(),
            count,
        }
    }
}

fn fill(rec: &mut [u8], (id, key, text): Label) {
    set_str(rec, OFF_ID, id);
    set_str(rec, OFF_KEY, key);
    set_str(rec, OFF_TEXT, text);
}

#[cfg(test)]
mod tests {
    use super::*;
    use cinder_locator::Backing;

    fn read_str(ptr: u64, len: u64) -> &'static str {
        unsafe {
            std::str::from_utf8(std::slice::from_raw_parts(ptr as *const u8, len as usize)).unwrap()
        }
    }

    /// Against the installed Phoenix, laid out as the loader maps it. Read-only.
    /// `CINDER_PHOENIX_EXE=path cargo test -p cinder-core -- --ignored`
    #[test]
    #[ignore]
    fn real_settings_tree() {
        let Some(path) = std::env::var_os("CINDER_PHOENIX_EXE") else {
            return;
        };
        let file = std::fs::read(path).unwrap();
        let on_disk = Pe::parse(&file, Backing::File).unwrap();
        let mut img = vec![0u8; on_disk.size_of_image as usize];
        let headers = on_disk.size_of_headers as usize;
        img[..headers].copy_from_slice(&file[..headers]);
        for s in &on_disk.sections {
            let n = s.raw_size.min(s.virtual_size) as usize;
            let (src, dst) = (s.raw_pointer as usize, s.virtual_address as usize);
            img[dst..dst + n].copy_from_slice(&file[src..src + n]);
        }
        let pe = Pe::parse(&img, Backing::Mapped).unwrap();
        let tree = Tree {
            pe: &pe,
            ptr_base: pe.image_base,
        };

        let t0 = std::time::Instant::now();
        let root = locate_root(&tree).unwrap();
        println!(
            "$Root at rva 0x{root:x}, found in {} ms",
            t0.elapsed().as_millis()
        );
        let plan = Plan::build(&tree, root).unwrap();
        let ids: Vec<&str> = plan.sections.iter().map(|s| tree.id(s).unwrap()).collect();
        println!("sections {ids:?}, Cinder goes at {}", plan.insert_at);
        println!(
            "item template {:?}, panel template {:?}",
            tree.id(&plan.item_tpl),
            tree.id(&plan.panel_tpl)
        );

        let built = plan.materialize();
        assert_eq!(built.count, ids.len() + 1);
        let list = unsafe { std::slice::from_raw_parts(built.sections_ptr, built.count * REC) };
        let ours = &list[plan.insert_at * REC..(plan.insert_at + 1) * REC];
        assert_eq!(
            read_str(word(ours, OFF_ID), word(ours, OFF_ID + 8)),
            "cinder_section"
        );
        assert_eq!(
            read_str(word(ours, OFF_TEXT), word(ours, OFF_TEXT + 8)),
            "Cinder"
        );
        assert_eq!(kind(ours), KIND_SECTION);
        // Discord's own sections are carried over unchanged, in order.
        let mut originals = list.chunks(REC).filter(|r| r.as_ptr() != ours.as_ptr());
        for s in &plan.sections {
            assert_eq!(originals.next().unwrap(), &s[..]);
        }
        // Our items and their panels.
        let items =
            unsafe { std::slice::from_raw_parts(word(ours, OFF_KIDS) as *const u8, 2 * REC) };
        for (i, it) in items.chunks(REC).enumerate() {
            assert_eq!(kind(it), KIND_ITEM);
            assert_eq!(
                read_str(word(it, OFF_TEXT), word(it, OFF_TEXT + 8)),
                ["Plugins", "Themes"][i]
            );
            assert_eq!(word(it, OFF_KIDS + 8), 1);
            let panel = unsafe { std::slice::from_raw_parts(word(it, OFF_KIDS) as *const u8, REC) };
            assert_eq!(kind(panel), KIND_PANEL);
            assert_eq!(word(panel, OFF_KIDS + 8), 0);
        }
    }
}
