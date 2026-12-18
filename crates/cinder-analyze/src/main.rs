//! `cinder-analyze` — offline inspection of the Phoenix executable.
//!
//! Everything here runs against the exe **on disk**; it never touches a running
//! process and never writes into Discord's folder. It is how we author and
//! sanity-check locators before `cinder-core` trusts them at runtime.

use anyhow::{bail, Context, Result};
use cinder_locator::pe::{dir, Backing, Pe};
use cinder_locator::scan::{find_bytes, scan_xrefs};
use cinder_locator::unwind::FunctionTable;
use cinder_locator::Locator;
use clap::{Parser, Subcommand};
use iced_x86::{Decoder, DecoderOptions, Formatter, Instruction, NasmFormatter};
use std::path::{Path, PathBuf};

mod find_phoenix;

#[derive(Parser)]
#[command(name = "cinder-analyze", version, about)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

/// Shared "which exe" argument: explicit path, or auto-detected Phoenix.
#[derive(clap::Args)]
struct Target {
    /// Path to Discord.exe (Phoenix). If omitted, auto-detects the installed
    /// Phoenix build under %LocalAppData%\Discord.
    #[arg(long, short = 'e')]
    exe: Option<PathBuf>,
}

impl Target {
    fn resolve(&self) -> Result<PathBuf> {
        match &self.exe {
            Some(p) => Ok(p.clone()),
            None => find_phoenix::find().context(
                "no --exe given and could not auto-detect Phoenix under %LocalAppData%\\Discord",
            ),
        }
    }
}

#[derive(Subcommand)]
enum Cmd {
    /// Dump PE headers and the section table.
    Sections(Target),
    /// List printable strings (optionally filtered).
    Strings {
        #[command(flatten)]
        target: Target,
        /// Minimum length.
        #[arg(long, default_value_t = 6)]
        min: usize,
        /// Only strings containing this substring (case-sensitive).
        #[arg(long)]
        contains: Option<String>,
        /// Section to search (default: .rdata).
        #[arg(long, default_value = ".rdata")]
        section: String,
        /// Max results.
        #[arg(long, default_value_t = 200)]
        limit: usize,
    },
    /// Find a string and every code site + function that references it.
    Xrefs {
        #[command(flatten)]
        target: Target,
        /// The exact string to look for (UTF-8).
        string: String,
    },
    /// Show the function containing an address (hex RVA) and disassemble it.
    Func {
        #[command(flatten)]
        target: Target,
        /// RVA in hex, e.g. 0x1234ab (with or without 0x).
        rva: String,
        /// Bytes of the prologue to disassemble.
        #[arg(long, default_value_t = 48)]
        bytes: usize,
    },
    /// List code that references any address in [lo, hi) (hex RVAs).
    Refs {
        #[command(flatten)]
        target: Target,
        lo: String,
        hi: String,
    },
    /// List direct calls and jumps to a function (hex RVA).
    Calls {
        #[command(flatten)]
        target: Target,
        rva: String,
    },
    /// Disassemble `len` bytes from a hex RVA, annotating data references
    /// with the strings they point at.
    Dis {
        #[command(flatten)]
        target: Target,
        rva: String,
        #[arg(long, default_value_t = 256)]
        len: usize,
    },
    /// List instructions with an immediate operand equal to `value` (hex),
    /// with their text and the function they are in.
    Imm {
        #[command(flatten)]
        target: Target,
        value: String,
        /// Only instructions whose text contains this (e.g. "and").
        #[arg(long)]
        mnemonic: Option<String>,
        #[arg(long, default_value_t = 400)]
        limit: usize,
    },
    /// Panic-location records whose file ends with `suffix`, and the
    /// functions that use them.
    Records {
        #[command(flatten)]
        target: Target,
        suffix: String,
    },
    /// Call paths (direct calls and tail jumps) from any of `from` to any of
    /// `to` (comma-separated hex RVAs of functions), up to `depth` calls.
    Paths {
        #[command(flatten)]
        target: Target,
        from: String,
        to: String,
        #[arg(long, default_value_t = 5)]
        depth: usize,
    },
    /// Run a string-xref locator exactly as cinder-core would, and report it.
    Locate {
        #[command(flatten)]
        target: Target,
        /// The anchor string.
        string: String,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Sections(t) => with_pe(&t.resolve()?, cmd_sections),
        Cmd::Strings {
            target,
            min,
            contains,
            section,
            limit,
        } => with_pe(&target.resolve()?, |pe, path| {
            cmd_strings(pe, path, min, contains.as_deref(), &section, limit)
        }),
        Cmd::Xrefs { target, string } => {
            with_pe(&target.resolve()?, |pe, _| cmd_xrefs(pe, string.as_bytes()))
        }
        Cmd::Func { target, rva, bytes } => {
            let rva = parse_hex(&rva)?;
            with_pe(&target.resolve()?, |pe, _| cmd_func(pe, rva, bytes))
        }
        Cmd::Refs { target, lo, hi } => {
            let (lo, hi) = (parse_hex(&lo)?, parse_hex(&hi)?);
            with_pe(&target.resolve()?, |pe, _| cmd_refs(pe, lo, hi))
        }
        Cmd::Calls { target, rva } => {
            let rva = parse_hex(&rva)?;
            with_pe(&target.resolve()?, |pe, _| cmd_calls(pe, rva))
        }
        Cmd::Dis { target, rva, len } => {
            let rva = parse_hex(&rva)?;
            with_pe(&target.resolve()?, |pe, _| cmd_dis(pe, rva, len))
        }
        Cmd::Imm {
            target,
            value,
            mnemonic,
            limit,
        } => {
            let value = u64::from_str_radix(value.trim_start_matches("0x"), 16)?;
            with_pe(&target.resolve()?, |pe, _| {
                cmd_imm(pe, value, mnemonic.as_deref(), limit)
            })
        }
        Cmd::Records { target, suffix } => {
            with_pe(&target.resolve()?, |pe, _| cmd_records(pe, &suffix))
        }
        Cmd::Paths {
            target,
            from,
            to,
            depth,
        } => {
            let list = |s: &str| s.split(',').map(parse_hex).collect::<Result<Vec<u32>>>();
            let (from, to) = (list(&from)?, list(&to)?);
            with_pe(&target.resolve()?, |pe, _| cmd_paths(pe, &from, &to, depth))
        }
        Cmd::Locate { target, string } => {
            with_pe(&target.resolve()?, |pe, _| cmd_locate(pe, &string))
        }
    }
}

/// mmap the exe and hand a parsed `Pe` (file backing) to `f`.
fn with_pe(path: &Path, f: impl FnOnce(&Pe, &Path) -> Result<()>) -> Result<()> {
    let file = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    // SAFETY: we only read; the file is a local executable we are inspecting.
    let mmap = unsafe { memmap2::Mmap::map(&file) }
        .with_context(|| format!("mmapping {}", path.display()))?;
    let pe = Pe::parse(&mmap, Backing::File)?;
    f(&pe, path)
}

fn cmd_sections(pe: &Pe, path: &Path) -> Result<()> {
    println!("file           : {}", path.display());
    println!("size           : {} bytes", std::fs::metadata(path)?.len());
    println!("image_base     : 0x{:x}", pe.image_base);
    println!("size_of_image  : 0x{:x}", pe.size_of_image);
    println!("entry_point    : 0x{:x} (rva)", pe.entry_point);
    println!("coff_timestamp : 0x{:08x}", pe.coff_timestamp);
    if let Some(pdb) = debug_pdb_name(pe) {
        println!("pdb name       : {pdb}");
    }
    if let Some(ft) = FunctionTable::new(pe) {
        println!(".pdata funcs   : {}", ft.len());
    }
    println!(
        "\n{:<10} {:>12} {:>12} {:>12} {:>12}  perm",
        "name", "rva", "vsize", "rawptr", "rawsize"
    );
    for s in &pe.sections {
        let perm = format!(
            "{}{}{}",
            if s.characteristics & 0x4000_0000 != 0 {
                "r"
            } else {
                "-"
            },
            if s.is_writable() { "w" } else { "-" },
            if s.is_executable() { "x" } else { "-" },
        );
        println!(
            "{:<10} 0x{:08x}   {:>10} 0x{:08x}   {:>10}  {perm}",
            s.name, s.virtual_address, s.virtual_size, s.raw_pointer, s.raw_size
        );
    }
    Ok(())
}

fn cmd_strings(
    pe: &Pe,
    _path: &Path,
    min: usize,
    contains: Option<&str>,
    section: &str,
    limit: usize,
) -> Result<()> {
    let sec = pe
        .section_by_name(section)
        .with_context(|| format!("no section {section}"))?;
    let bytes = pe.section_bytes(sec).context("section has no backing")?;
    let mut shown = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if is_printable(bytes[i]) {
            let start = i;
            while i < bytes.len() && is_printable(bytes[i]) {
                i += 1;
            }
            let len = i - start;
            if len >= min {
                let s = String::from_utf8_lossy(&bytes[start..i]);
                if contains.is_none_or(|c| s.contains(c)) {
                    let rva = sec.virtual_address + start as u32;
                    println!("0x{rva:08x}  {s}");
                    shown += 1;
                    if shown >= limit {
                        println!("… (limit {limit} reached; narrow with --contains / --limit)");
                        break;
                    }
                }
            }
        } else {
            i += 1;
        }
    }
    if shown == 0 {
        println!("(no matching strings)");
    }
    Ok(())
}

fn cmd_xrefs(pe: &Pe, needle: &[u8]) -> Result<()> {
    let hits = find_bytes(pe, needle, &[".rdata", ".data", "_RDATA"]);
    if hits.is_empty() {
        bail!("string not found in read-only data sections");
    }
    println!("string occurrences ({}):", hits.len());
    for h in &hits {
        println!("  0x{:08x}  [{}]", h.rva, h.section);
    }
    let targets: Vec<u32> = hits.iter().map(|h| h.rva).collect();
    let code = pe
        .section_by_name(".text")
        .context("no .text section")?
        .clone();
    eprintln!("scanning .text for references (one linear decode)…");
    let xrefs = scan_xrefs(pe, &code, |t| targets.contains(&t));
    let ft = FunctionTable::new(pe);
    println!("\nreferences ({}):", xrefs.len());
    for x in &xrefs {
        let func = ft
            .as_ref()
            .and_then(|t| t.function_start(x.insn_rva))
            .map(|f| format!("fn @ 0x{f:08x}"))
            .unwrap_or_else(|| "fn @ ?".into());
        println!(
            "  {:<5} @ 0x{:08x} -> data 0x{:08x}   {func}",
            x.mnemonic, x.insn_rva, x.target_rva
        );
    }
    // distinct functions
    if let Some(ft) = ft {
        let mut fns: Vec<u32> = xrefs
            .iter()
            .filter_map(|x| ft.function_start(x.insn_rva))
            .collect();
        fns.sort_unstable();
        fns.dedup();
        println!("\ndistinct functions: {}", fns.len());
        for f in fns {
            println!("  0x{f:08x}");
        }
    }
    Ok(())
}

fn cmd_refs(pe: &Pe, lo: u32, hi: u32) -> Result<()> {
    let code = pe
        .section_by_name(".text")
        .context("no .text section")?
        .clone();
    eprintln!("scanning .text for references to 0x{lo:08x}..0x{hi:08x}…");
    let xrefs = scan_xrefs(pe, &code, |t| (lo..hi).contains(&t));
    let ft = FunctionTable::new(pe);
    println!("references ({}):", xrefs.len());
    for x in &xrefs {
        let func = ft
            .as_ref()
            .and_then(|t| t.function_start(x.insn_rva))
            .map(|f| format!("fn @ 0x{f:08x}"))
            .unwrap_or_else(|| "fn @ ?".into());
        println!(
            "  {:<5} @ 0x{:08x} -> 0x{:08x}   {func}",
            x.mnemonic, x.insn_rva, x.target_rva
        );
    }
    Ok(())
}

fn cmd_imm(pe: &Pe, value: u64, mnemonic: Option<&str>, limit: usize) -> Result<()> {
    let code = pe
        .section_by_name(".text")
        .context("no .text section")?
        .clone();
    let bytes = pe.section_bytes(&code).context("no .text bytes")?;
    let base = pe.image_base;
    let ft = FunctionTable::new(pe);
    let mut decoder = Decoder::with_ip(
        64,
        bytes,
        base + code.virtual_address as u64,
        DecoderOptions::NONE,
    );
    let mut insn = Instruction::default();
    let mut fmt = NasmFormatter::new();
    let mut n = 0;
    while decoder.can_decode() && n < limit {
        decoder.decode_out(&mut insn);
        if insn.is_invalid() {
            continue;
        }
        let hit = (0..insn.op_count()).any(|i| {
            use iced_x86::OpKind::*;
            match insn.op_kind(i) {
                Immediate8 | Immediate16 | Immediate32 | Immediate64 | Immediate8to16
                | Immediate8to32 | Immediate8to64 | Immediate32to64 => insn.immediate(i) == value,
                _ => false,
            }
        });
        if !hit {
            continue;
        }
        let mut text = String::new();
        fmt.format(&insn, &mut text);
        if mnemonic.is_some_and(|m| !text.contains(m)) {
            continue;
        }
        let at = (insn.ip() - base) as u32;
        let func = ft
            .as_ref()
            .and_then(|t| t.function_start(at))
            .map(|f| format!("fn @ 0x{f:08x}"))
            .unwrap_or_else(|| "fn @ ?".into());
        println!("  0x{at:08x}  {text:<40} {func}");
        n += 1;
    }
    Ok(())
}

fn cmd_records(pe: &Pe, suffix: &str) -> Result<()> {
    use std::collections::{BTreeMap, BTreeSet, HashSet};
    let base = pe.image_base;
    let ends: HashSet<u64> = cinder_locator::scan::find_bytes(pe, suffix.as_bytes(), &[".rdata"])
        .into_iter()
        .map(|f| base + f.rva as u64 + suffix.len() as u64)
        .collect();
    let rdata = pe.section_by_name(".rdata").context("no .rdata")?.clone();
    let bytes = pe.section_bytes(&rdata).context("no .rdata bytes")?;
    let (words, _) = bytes.as_chunks::<8>();
    let mut recs = BTreeMap::new();
    for (i, w) in words.iter().enumerate() {
        let ptr = u64::from_le_bytes(*w);
        let Some(len) = words.get(i + 1) else { break };
        let len = u64::from_le_bytes(*len);
        if (suffix.len() as u64..512).contains(&len) && ends.contains(&ptr.wrapping_add(len)) {
            let at = (i * 8) + 16;
            let (line, col) = (
                u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()),
                u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()),
            );
            recs.insert(rdata.virtual_address + (i * 8) as u32, (line, col));
        }
    }
    let code = pe
        .section_by_name(".text")
        .context("no .text section")?
        .clone();
    let want: HashSet<u32> = recs.keys().copied().collect();
    let ft = FunctionTable::new(pe);
    let mut by_fn: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
    for x in scan_xrefs(pe, &code, |t| want.contains(&t)) {
        let f = ft
            .as_ref()
            .and_then(|t| t.function_start(x.insn_rva))
            .unwrap_or(0);
        by_fn.entry(f).or_default().insert(recs[&x.target_rva].0);
    }
    println!("{} records", recs.len());
    for (f, lines) in by_fn {
        println!("  fn @ 0x{f:08x}  lines {lines:?}");
    }
    Ok(())
}

fn cmd_paths(pe: &Pe, from: &[u32], to: &[u32], depth: usize) -> Result<()> {
    use std::collections::{HashMap, HashSet, VecDeque};
    let code = pe
        .section_by_name(".text")
        .context("no .text section")?
        .clone();
    let bytes = pe.section_bytes(&code).context("no .text bytes")?;
    let base = pe.image_base;
    let ft = FunctionTable::new(pe).context("no .pdata")?;
    let (lo, hi) = (
        code.virtual_address,
        code.virtual_address + bytes.len() as u32,
    );
    eprintln!("building the call graph…");
    let mut edges: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut decoder = Decoder::with_ip(
        64,
        bytes,
        base + code.virtual_address as u64,
        DecoderOptions::NONE,
    );
    let mut insn = Instruction::default();
    let mut cur: Option<(u32, u32)> = None; // (insn range end hint, fn)
    while decoder.can_decode() {
        decoder.decode_out(&mut insn);
        if !(insn.is_call_near() || insn.is_jmp_near()) {
            continue;
        }
        let t = (insn.near_branch_target().wrapping_sub(base)) as u32;
        if !(lo..hi).contains(&t) {
            continue;
        }
        let at = (insn.ip() - base) as u32;
        let f = match cur {
            Some((_, f)) if ft.function_start(at) == Some(f) => f,
            _ => match ft.function_start(at) {
                Some(f) => {
                    cur = Some((at, f));
                    f
                }
                None => continue,
            },
        };
        let target = if insn.is_call_near() {
            ft.function_start(t).unwrap_or(t)
        } else {
            // Only jumps that leave the function are calls.
            match ft.function_start(t) {
                Some(g) if g != f => g,
                None if t != f => t,
                _ => continue,
            }
        };
        edges.entry(f).or_default().push(target);
    }
    for v in edges.values_mut() {
        v.sort_unstable();
        v.dedup();
    }
    let goal: HashSet<u32> = to.iter().copied().collect();
    for &root in from {
        let mut prev: HashMap<u32, u32> = HashMap::from([(root, root)]);
        let mut q = VecDeque::from([(root, 0usize)]);
        let mut found = 0;
        while let Some((f, d)) = q.pop_front() {
            if goal.contains(&f) && f != root {
                let mut path = vec![f];
                let mut x = f;
                while prev[&x] != x {
                    x = prev[&x];
                    path.push(x);
                }
                path.reverse();
                let p: Vec<String> = path.iter().map(|r| format!("{r:x}")).collect();
                println!("  {}", p.join(" -> "));
                found += 1;
                continue;
            }
            if d == depth {
                continue;
            }
            for &g in edges.get(&f).map(Vec::as_slice).unwrap_or(&[]) {
                if let std::collections::hash_map::Entry::Vacant(e) = prev.entry(g) {
                    e.insert(f);
                    q.push_back((g, d + 1));
                }
            }
        }
        println!("from {root:x}: {found} path(s)");
    }
    Ok(())
}

fn cmd_calls(pe: &Pe, rva: u32) -> Result<()> {
    let code = pe
        .section_by_name(".text")
        .context("no .text section")?
        .clone();
    let bytes = pe.section_bytes(&code).context("no .text bytes")?;
    let base = pe.image_base;
    let want = base + rva as u64;
    let ft = FunctionTable::new(pe);
    eprintln!("scanning .text for calls to 0x{rva:08x}…");
    let mut decoder = Decoder::with_ip(
        64,
        bytes,
        base + code.virtual_address as u64,
        DecoderOptions::NONE,
    );
    let mut insn = Instruction::default();
    let mut n = 0;
    while decoder.can_decode() {
        decoder.decode_out(&mut insn);
        if (insn.is_call_near() || insn.is_jmp_near()) && insn.near_branch_target() == want {
            let at = (insn.ip() - base) as u32;
            let func = ft
                .as_ref()
                .and_then(|t| t.function_start(at))
                .map(|f| format!("fn @ 0x{f:08x}"))
                .unwrap_or_else(|| "fn @ ?".into());
            println!(
                "  {} @ 0x{at:08x}   {func}",
                if insn.is_call_near() { "call" } else { "jmp " }
            );
            n += 1;
        }
    }
    println!("{n} site(s)");
    Ok(())
}

/// A short printable string at `rva`, if there is one.
fn peek_string(pe: &Pe, rva: u32) -> Option<String> {
    let bytes = pe.read_rva(rva, 48)?;
    let n = bytes.iter().take_while(|&&b| is_printable(b)).count();
    (n >= 4).then(|| String::from_utf8_lossy(&bytes[..n]).into_owned())
}

fn cmd_dis(pe: &Pe, rva: u32, len: usize) -> Result<()> {
    let code = pe.read_rva(rva, len).context("cannot read code")?;
    let base = pe.image_base;
    let mut decoder = Decoder::with_ip(64, code, base + rva as u64, DecoderOptions::NONE);
    let mut fmt = NasmFormatter::new();
    let mut insn = Instruction::default();
    let mut out = String::new();
    while decoder.can_decode() {
        decoder.decode_out(&mut insn);
        out.clear();
        fmt.format(&insn, &mut out);
        let at = (insn.ip() - base) as u32;
        let mut note = String::new();
        if insn.is_ip_rel_memory_operand() {
            let t = (insn.ip_rel_memory_address().wrapping_sub(base)) as u32;
            note = format!("  ; 0x{t:08x}");
            if let Some(s) = peek_string(pe, t) {
                note.push_str(&format!(" {s:?}"));
            }
        } else if insn.is_call_near() || insn.is_jmp_near() || insn.is_jcc_short_or_near() {
            note = format!(
                "  ; 0x{:08x}",
                (insn.near_branch_target().wrapping_sub(base)) as u32
            );
        }
        println!("{at:08x}  {out}{note}");
    }
    Ok(())
}

fn cmd_func(pe: &Pe, rva: u32, nbytes: usize) -> Result<()> {
    let ft = FunctionTable::new(pe).context("image has no .pdata")?;
    let start = ft
        .function_start(rva)
        .with_context(|| format!("no function covers rva 0x{rva:08x}"))?;
    println!("rva 0x{rva:08x} is inside function @ 0x{start:08x}");
    let code = pe.read_rva(start, nbytes).context("cannot read prologue")?;
    let va = pe.image_base + start as u64;
    let mut decoder = Decoder::with_ip(64, code, va, DecoderOptions::NONE);
    let mut fmt = NasmFormatter::new();
    let mut insn = Instruction::default();
    let mut out = String::new();
    println!("disassembly (first {nbytes} bytes):");
    while decoder.can_decode() {
        decoder.decode_out(&mut insn);
        out.clear();
        fmt.format(&insn, &mut out);
        let insn_rva = (insn.ip() - pe.image_base) as u32;
        println!("  0x{insn_rva:08x}  {out}");
        if insn.is_invalid() {
            break;
        }
    }
    Ok(())
}

fn cmd_locate(pe: &Pe, string: &str) -> Result<()> {
    let loc = Locator::string_xref(string, string.as_bytes().to_vec());
    eprintln!("resolving locator {:?}…", loc.name);
    match loc.resolve(pe) {
        Ok(r) => {
            println!("RESOLVED  {}", r.name);
            println!("  function_rva : 0x{:08x}", r.function_rva);
            println!("  detail       : {}", r.detail);
            Ok(())
        }
        Err(e) => {
            println!("MISS      {}", loc.name);
            println!("  reason       : {e}");
            Ok(())
        }
    }
}

// ---- helpers ----

fn debug_pdb_name(pe: &Pe) -> Option<String> {
    let d = pe.data_dirs.get(dir::DEBUG)?;
    if d.size == 0 {
        return None;
    }
    // Walk IMAGE_DEBUG_DIRECTORY entries (28 bytes) for a CodeView (type 2).
    for i in 0..(d.size as usize / 28) {
        let e = pe.read_rva(d.rva + (i * 28) as u32, 28)?;
        let typ = u32::from_le_bytes([e[12], e[13], e[14], e[15]]);
        let data_rva = u32::from_le_bytes([e[20], e[21], e[22], e[23]]);
        if typ == 2 {
            let cv = pe.read_rva(data_rva, 4)?;
            if &cv[..4] == b"RSDS" {
                let name = pe.read_cstr(data_rva + 24, 256)?;
                return Some(String::from_utf8_lossy(name).into_owned());
            }
        }
    }
    None
}

fn is_printable(b: u8) -> bool {
    (0x20..0x7f).contains(&b) || b == b'\t'
}

fn parse_hex(s: &str) -> Result<u32> {
    let s = s.trim().trim_start_matches("0x").trim_start_matches("0X");
    u32::from_str_radix(s, 16).with_context(|| format!("bad hex rva {s:?}"))
}
