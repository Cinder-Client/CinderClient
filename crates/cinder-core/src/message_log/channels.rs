//! channel names straight from discord's memory
//!
//! phoenix resumes its gateway session and rebuilds channels from its own cache, so
//! READY (with every name) never shows up. the names are in discord's channel store
//! though, and MESSAGE_CREATE's handler looks channels up there. the hook (discord's
//! thread, handler's state arg, before the handler) runs the same lookup and reads the name
//!
//! finding it:
//! - layout: the stored-channel serializer is the one fn writing rate_limit_per_user
//!   plus id/name/type/topic, each as lea r9,[obj+OFF]; lea rdx,[rip+"field"];
//!   mov r8d,LEN; call. name is Option<Arc<str>> (ptr, len, text after 2 counts)
//! - lookup: in MESSAGE_CREATE, the call taking lea rcx,[STATE+MAP] whose result's
//!   type field gets read
//!
//! every pointer gets checked readable first

use super::readable;
use crate::switch::{lea_refs, text};
use cinder_locator::{scan::find_bytes, unwind::FunctionTable, Pe};
use iced_x86::{Code, Decoder, DecoderOptions, Instruction, MemorySize, OpKind, Register};
use std::collections::{BTreeSet, HashMap, HashSet};

/// only channels have this field
const MARKER: &[u8] = b"rate_limit_per_user";
const FIELDS: [&str; 4] = ["id", "name", "type", "topic"];
const SERIALIZER_SPAN: usize = 0x2000;
const HANDLER_SPAN: usize = 0x2000;
/// ArcInner<str>: two counts then the text
const ARC_HEADER: usize = 16;
/// 100 chars max = 400 bytes utf-8
const MAX_NAME: usize = 400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ChannelLookup {
    pub map: u32,
    /// (map, &id) -> channel or null
    pub lookup: u32,
    pub name: u32,
    pub kind: u32,
    /// set when the lookup only gives (found, index) and the caller reads the
    /// entry array itself (2.0.101989+). offsets from the map
    pub index: Option<Entries>,
}

pub(crate) fn decode(pe: &Pe, rva: u32, span: usize) -> Vec<Instruction> {
    let Some(code) = pe.read_to_section_end(rva, span) else {
        return Vec::new();
    };
    let mut d = Decoder::with_ip(64, code, rva as u64, DecoderOptions::NONE);
    let mut out = Vec::new();
    while d.can_decode() {
        let i = d.decode();
        if i.is_invalid() {
            break;
        }
        out.push(i);
    }
    out
}

/// name -> offset in the serialized object
pub(crate) fn serialized_fields(pe: &Pe, f: u32, span: usize) -> HashMap<String, u32> {
    let mut out = HashMap::new();
    let (mut obj, mut name, mut len): (Option<u32>, Option<u32>, Option<usize>) =
        (None, None, None);
    for i in decode(pe, f, span) {
        if i.is_call_near() {
            if let (Some(o), Some(n), Some(l)) = (obj, name, len) {
                if let Some(s) = pe.read_rva(n, l).and_then(|b| std::str::from_utf8(b).ok()) {
                    out.entry(s.to_string()).or_insert(o);
                }
            }
            (obj, name, len) = (None, None, None);
            continue;
        }
        match i.code() {
            // lea r9,[reg+disp] (the field) / mov r9,reg (offset 0)
            Code::Lea_r64_m if i.op0_register() == Register::R9 => {
                let b = i.memory_base();
                if b != Register::RIP
                    && b != Register::RSP
                    && b != Register::RBP
                    && i.memory_index() == Register::None
                {
                    obj = u32::try_from(i.memory_displacement64()).ok();
                }
            }
            Code::Mov_r64_rm64 | Code::Mov_rm64_r64
                if i.op0_register() == Register::R9 && i.op1_kind() == OpKind::Register =>
            {
                obj = Some(0);
            }
            Code::Lea_r64_m
                if i.op0_register() == Register::RDX && i.memory_base() == Register::RIP =>
            {
                name = u32::try_from(i.memory_displacement64()).ok();
            }
            Code::Mov_r32_imm32 if i.op0_register() == Register::R8D => {
                len = usize::try_from(i.immediate32())
                    .ok()
                    .filter(|l| (1..64).contains(l));
            }
            _ => {}
        }
    }
    out
}

/// (name offset, type offset)
pub(crate) fn channel_layout(pe: &Pe) -> Result<(u32, u32), String> {
    let ft = FunctionTable::new(pe).ok_or("no function table")?;
    let (tva, code) = text(pe)?;
    let marks: HashSet<u32> = find_bytes(pe, MARKER, &[".rdata"])
        .into_iter()
        .map(|f| f.rva)
        .collect();
    let fns: BTreeSet<u32> = lea_refs(code, tva, &marks)
        .into_iter()
        .filter_map(|(site, _)| ft.function_start(site))
        .collect();
    let mut found = Vec::new();
    for f in fns {
        let fields = serialized_fields(pe, f, SERIALIZER_SPAN);
        if FIELDS.iter().all(|k| fields.contains_key(*k)) {
            found.push((fields["name"], fields["type"]));
        }
    }
    found.sort_unstable();
    found.dedup();
    match found.as_slice() {
        [one] => Ok(*one),
        [] => Err("Discord's channel serializer wasn't found".into()),
        many => Err(format!(
            "{} functions look like Discord's channel serializer; refusing to guess",
            many.len()
        )),
    }
}

/// map offset, lookup fn, entry array when the handler indexes it itself
pub(crate) type Found = (u32, u32, Option<Entries>);

/// after a lookup returning (found, index): cmp rax,1; cmp rdx,[state+LEN];
/// lea r,[rdx+rdx*K]; shl r,S; add r,[state+PTR]; then the type read at [r+kind]
fn indexed_entries(
    code: &[Instruction],
    c: usize,
    state: Register,
    map: u32,
    kind: u32,
) -> Option<Entries> {
    let after = &code[c + 1..(c + 12).min(code.len())];
    let found = after.iter().position(|x| {
        matches!(x.code(), Code::Cmp_rm64_imm8 | Code::Cmp_rm64_imm32)
            && x.op0_kind() == OpKind::Register
            && x.op0_register() == Register::RAX
            && x.immediate(1) == 1
    })?;
    let len = after.iter().skip(found).find_map(|x| {
        (x.code() == Code::Cmp_r64_rm64
            && x.op0_register() == Register::RDX
            && x.memory_base() == state
            && x.memory_index() == Register::None)
            .then(|| x.memory_displacement64())
    })?;
    let n = after.iter().position(|x| {
        x.code() == Code::Lea_r64_m
            && x.memory_base() == Register::RDX
            && x.memory_index() == Register::RDX
    })?;
    let (lea, shl, add) = (after.get(n)?, after.get(n + 1)?, after.get(n + 2)?);
    let r = lea.op0_register();
    let ok = shl.code() == Code::Shl_rm64_imm8
        && shl.op0_register() == r
        && add.code() == Code::Add_r64_rm64
        && add.op0_register() == r
        && add.memory_base() == state
        && add.memory_index() == Register::None;
    if !ok {
        return None;
    }
    let reads_kind = after.iter().skip(n + 3).take(4).any(|x| {
        (0..x.op_count()).any(|k| x.op_kind(k) == OpKind::Memory)
            && x.memory_base() == r
            && x.memory_displacement64() == kind as u64
            && x.memory_size() == MemorySize::UInt16
    });
    let ptr = add.memory_displacement64();
    if !reads_kind || ptr <= map as u64 || len <= map as u64 {
        return None;
    }
    Some(Entries {
        ptr: u32::try_from(ptr - map as u64).ok()?,
        len: u32::try_from(len - map as u64).ok()?,
        stride: (lea.memory_index_scale() + 1) << shl.immediate8(),
    })
}

pub(crate) fn channel_lookup(pe: &Pe, h: u32, kind: u32) -> Result<Found, String> {
    let code = decode(pe, h, HANDLER_SPAN);
    // the reg holding the state arg: first mov reg,rdx in the prologue
    let state = code
        .iter()
        .take(40)
        .find_map(|i| {
            (matches!(i.code(), Code::Mov_r64_rm64 | Code::Mov_rm64_r64)
                && i.op0_kind() == OpKind::Register
                && i.op1_kind() == OpKind::Register
                && i.op1_register() == Register::RDX)
                .then(|| i.op0_register())
        })
        .ok_or("can't tell where the handler keeps Discord's state")?;
    let mut found = BTreeSet::new();
    for (n, i) in code.iter().enumerate() {
        let lea_on_state = i.code() == Code::Lea_r64_m
            && i.op0_register() == Register::RCX
            && i.memory_base() == state
            && i.memory_index() == Register::None;
        if !lea_on_state {
            continue;
        }
        let Ok(map) = u32::try_from(i.memory_displacement64()) else {
            continue;
        };
        let Some((c, call)) = code
            .iter()
            .enumerate()
            .skip(n + 1)
            .take(6)
            .find(|(_, x)| x.is_call_near())
        else {
            continue;
        };
        let Ok(target) = u32::try_from(call.near_branch_target()) else {
            continue;
        };
        let reads_kind = code.iter().skip(c + 1).take(8).any(|x| {
            (0..x.op_count()).any(|k| x.op_kind(k) == OpKind::Memory)
                && x.memory_base() == Register::RAX
                && x.memory_displacement64() == kind as u64
                && x.memory_size() == MemorySize::UInt16
        });
        if reads_kind {
            found.insert((map, target, None));
        } else if let Some(e) = indexed_entries(&code, c, state, map, kind) {
            found.insert((map, target, Some(e)));
        }
    }
    // the lookup can be compiled twice (2.0.101652 had two identical copies),
    // fine if they share the map and the code
    let maps: BTreeSet<(u32, Option<Entries>)> = found.iter().map(|f| (f.0, f.2)).collect();
    let first = *found
        .iter()
        .next()
        .ok_or("Discord's channel lookup wasn't found in MESSAGE_CREATE")?;
    if maps.len() == 1 && found.iter().all(|&(_, f, _)| same_code(pe, f, first.1)) {
        return Ok(first);
    }
    Err(format!(
        "{} calls look like Discord's channel lookup (map, lookup: {found:x?}); refusing to guess",
        found.len()
    ))
}

/// same start? rip operands compared by target, local jumps by where they land
pub(crate) fn same_code(pe: &Pe, a: u32, b: u32) -> bool {
    const N: usize = 24;
    const LOCAL: u64 = 0x1000;
    let key = |start: u32, i: &Instruction| {
        let start = start as u64;
        let ops: Vec<(OpKind, Register, u64)> = (0..i.op_count())
            .map(|k| {
                let kind = i.op_kind(k);
                let value = match kind {
                    OpKind::Memory => i.memory_displacement64(),
                    OpKind::NearBranch64 => {
                        let t = i.near_branch_target();
                        if (start..start + LOCAL).contains(&t) {
                            (t - start) | 1 << 63
                        } else {
                            t
                        }
                    }
                    OpKind::Register => 0,
                    _ => i.immediate(k),
                };
                (kind, i.op_register(k), value)
            })
            .collect();
        (i.code(), i.memory_base(), i.memory_index(), ops)
    };
    let (x, y) = (decode(pe, a, 0x100), decode(pe, b, 0x100));
    x.len() >= N
        && y.len() >= N
        && x.iter()
            .take(N)
            .map(|i| key(a, i))
            .eq(y.iter().take(N).map(|i| key(b, i)))
}

pub(crate) fn locate(pe: &Pe, h: u32) -> Result<ChannelLookup, String> {
    let (name, kind) = channel_layout(pe)?;
    let (map, lookup, index) = channel_lookup(pe, h, kind)?;
    let ft = FunctionTable::new(pe).ok_or("no function table")?;
    if ft.function_start(lookup) != Some(lookup) {
        return Err("the channel lookup doesn't start a function".into());
    }
    Ok(ChannelLookup {
        map,
        lookup,
        name,
        kind,
        index,
    })
}

pub(crate) fn entries_of(pe: &Pe, c: &ChannelLookup) -> Result<Entries, String> {
    match c.index {
        Some(e) => Ok(e),
        None => entries_layout(pe, c.lookup),
    }
}

/// # Safety
/// discord's thread inside the MESSAGE_CREATE handler call (before it runs),
/// `state` = the handler's second arg, `lookup` resolved for this build
pub(crate) unsafe fn name_of(
    module_base: usize,
    l: &ChannelLookup,
    state: *const u8,
    id: u64,
) -> Option<String> {
    if state.is_null() || !readable(state, l.map as usize + 0x20) {
        return None;
    }
    let map = state.add(l.map as usize);
    let f = module_base + l.lookup as usize;
    let channel = match l.index {
        None => {
            let f: extern "win64" fn(*const u8, *const u64) -> *const u8 = std::mem::transmute(f);
            f(map, &id)
        }
        Some(e) => {
            // (1, index) when found, same check the handler does
            let mut out = [0u64; 2];
            cinder_channels_call_pair(f, map, &id, &mut out);
            entry(map, &e, out)?
        }
    };
    let fields = l.name.max(l.kind) as usize + 16;
    if channel.is_null() || !readable(channel, fields) {
        return None;
    }
    let p = std::ptr::read_unaligned(channel.add(l.name as usize) as *const *const u8);
    let len = std::ptr::read_unaligned(channel.add(l.name as usize + 8) as *const usize);
    if p.is_null() || len == 0 || len > MAX_NAME || !readable(p, ARC_HEADER + len) {
        return None;
    }
    let bytes = std::slice::from_raw_parts(p.add(ARC_HEADER), len);
    std::str::from_utf8(bytes).ok().map(str::to_string)
}

unsafe fn entry(map: *const u8, e: &Entries, [found, idx]: [u64; 2]) -> Option<*const u8> {
    let reach = e.ptr.max(e.len) as usize + 8;
    if found != 1 || !readable(map, reach) {
        return None;
    }
    let array = std::ptr::read_unaligned(map.add(e.ptr as usize) as *const *const u8);
    let count = std::ptr::read_unaligned(map.add(e.len as usize) as *const u64);
    if idx >= count || array.is_null() {
        return None;
    }
    Some(array.add(idx as usize * e.stride as usize))
}

// calls f(a, b) and stores rax, rdx (how rust returns a pair)
std::arch::global_asm!(
    ".text",
    ".globl cinder_channels_call_pair",
    ".p2align 4",
    "cinder_channels_call_pair:",
    ".seh_proc cinder_channels_call_pair",
    "push rbx",
    ".seh_pushreg rbx",
    "sub rsp, 0x20",
    ".seh_stackalloc 0x20",
    ".seh_endprologue",
    "mov rbx, r9",
    "mov rax, rcx",
    "mov rcx, rdx",
    "mov rdx, r8",
    "call rax",
    "mov [rbx], rax",
    "mov [rbx + 8], rdx",
    "add rsp, 0x20",
    "pop rbx",
    "ret",
    ".seh_endproc",
);

unsafe extern "win64" {
    fn cinder_channels_call_pair(f: usize, a: *const u8, b: *const u64, out: *mut [u64; 2]);
}

// every channel

/// an ordered map with its entries in one array: array + index * stride after a bounds check
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Entries {
    pub ptr: u32,
    pub len: u32,
    pub stride: u32,
}

/// from the lookup's code: mov rL,[map+LEN]; cmp rL,idx; jbe; lea r,[idx+idx*K];
/// shl r,S; add r,[map+PTR]
pub(crate) fn entries_layout(pe: &Pe, lookup: u32) -> Result<Entries, String> {
    let code = decode(pe, lookup, 0x400);
    for (n, add) in code.iter().enumerate() {
        if add.code() != Code::Add_r64_rm64 || add.op1_kind() != OpKind::Memory || n < 2 {
            continue;
        }
        let (r, map) = (add.op0_register(), add.memory_base());
        let (shl, lea) = (&code[n - 1], &code[n - 2]);
        let scaled = shl.code() == Code::Shl_rm64_imm8
            && shl.op0_register() == r
            && lea.code() == Code::Lea_r64_m
            && lea.op0_register() == r
            && lea.memory_base() == lea.memory_index()
            && lea.memory_displacement64() == 0;
        if !scaled || map == Register::None || add.memory_index() != Register::None {
            continue;
        }
        let idx = lea.memory_base();
        let stride = (lea.memory_index_scale() + 1) << shl.immediate8();
        let len = code[..n - 2].iter().rev().take(8).find_map(|i| {
            (i.code() == Code::Mov_r64_rm64
                && i.op1_kind() == OpKind::Memory
                && i.memory_base() == map
                && i.memory_index() == Register::None)
                .then(|| (i.op0_register(), i.memory_displacement64()))
        });
        let checked = code[..n - 2].iter().rev().take(8).any(|i| {
            matches!(i.code(), Code::Cmp_r64_rm64 | Code::Cmp_rm64_r64)
                && i.op0_kind() == OpKind::Register
                && i.op1_kind() == OpKind::Register
                && len.is_some_and(|(l, _)| {
                    (i.op0_register(), i.op1_register()) == (l, idx)
                        || (i.op0_register(), i.op1_register()) == (idx, l)
                })
        });
        if let (Some((_, len)), true) = (len, checked) {
            return Ok(Entries {
                ptr: u32::try_from(add.memory_displacement64()).map_err(|_| "bad offset")?,
                len: u32::try_from(len).map_err(|_| "bad offset")?,
                stride,
            });
        }
    }
    Err("the channel map's layout wasn't recognised".into())
}

/// server id offset, from the same serializer
pub(crate) fn guild_field(pe: &Pe) -> Result<u32, String> {
    let ft = FunctionTable::new(pe).ok_or("no function table")?;
    let (tva, code) = text(pe)?;
    let marks: HashSet<u32> = find_bytes(pe, MARKER, &[".rdata"])
        .into_iter()
        .map(|f| f.rva)
        .collect();
    let fns: BTreeSet<u32> = lea_refs(code, tva, &marks)
        .into_iter()
        .filter_map(|(site, _)| ft.function_start(site))
        .collect();
    let found: BTreeSet<u32> = fns
        .into_iter()
        .map(|f| serialized_fields(pe, f, SERIALIZER_SPAN))
        .filter(|fields| FIELDS.iter().all(|k| fields.contains_key(*k)))
        .filter_map(|fields| fields.get("guild_id").copied())
        .collect();
    match found.into_iter().collect::<Vec<_>>().as_slice() {
        [one] => Ok(*one),
        [] => Err("the channel's server field wasn't found".into()),
        _ => Err("more than one channel server field; refusing to guess".into()),
    }
}

/// fns naming a channel's fields: its serializer, its debug printer and a few others
fn naming(pe: &Pe) -> Result<BTreeSet<u32>, String> {
    let ft = FunctionTable::new(pe).ok_or("no function table")?;
    let (tva, code) = text(pe)?;
    let marks: HashSet<u32> = find_bytes(pe, MARKER, &[".rdata"])
        .into_iter()
        .map(|f| f.rva)
        .collect();
    Ok(lea_refs(code, tva, &marks)
        .into_iter()
        .filter_map(|(site, _)| ft.function_start(site))
        .collect())
}

/// the serializer leaves out a channel's position, the debug printer has it. it has to
/// agree with the serializer on the rest
pub(crate) fn position(pe: &Pe, written: &HashMap<String, u32>) -> Option<u32> {
    const SAME: [&str; 5] = ["id", "guild_id", "parent_id", "last_message_id", "nsfw"];
    let found: BTreeSet<u32> = naming(pe)
        .ok()?
        .into_iter()
        .map(|f| serialized_fields(pe, f, SERIALIZER_SPAN))
        .filter(|d| {
            SAME.iter()
                .all(|k| d.contains_key(*k) && d.get(*k) == written.get(*k))
                && d.get("kind") == written.get("type")
        })
        .filter_map(|d| d.get("position").copied())
        .collect();
    match found.into_iter().collect::<Vec<_>>().as_slice() {
        // 4 bytes of its own, so a plain number
        [one] if one % 4 == 0 && !written.values().any(|o| (one + 1..one + 4).contains(o)) => {
            Some(*one)
        }
        _ => None,
    }
}

/// the one fn writing a stored channel
pub(crate) fn serializer(pe: &Pe) -> Result<u32, String> {
    let found: BTreeSet<u32> = naming(pe)?
        .into_iter()
        .filter(|&f| {
            let fields = serialized_fields(pe, f, SERIALIZER_SPAN);
            FIELDS.iter().all(|k| fields.contains_key(*k)) && fields.contains_key("guild_id")
        })
        .collect();
    match found.into_iter().collect::<Vec<_>>().as_slice() {
        [one] => Ok(*one),
        many => Err(format!(
            "{} functions look like Discord's channel serializer",
            many.len()
        )),
    }
}

/// discord ids from the last ~10 years
fn snowflake(v: u64) -> bool {
    (1 << 50..1 << 63).contains(&v)
}

/// # Safety
/// discord's thread inside a gateway handler call (before it runs), `state` = its second arg
pub(crate) unsafe fn guild_ids(
    l: &ChannelLookup,
    e: &Entries,
    guild: u32,
    state: *const u8,
) -> Option<Vec<u64>> {
    const MAX: usize = 200_000;
    let reach = (e.ptr.max(e.len) + 8) as usize;
    if state.is_null() || !readable(state, l.map as usize + reach) {
        return None;
    }
    let map = state.add(l.map as usize);
    let array = std::ptr::read_unaligned(map.add(e.ptr as usize) as *const *const u8);
    let count = std::ptr::read_unaligned(map.add(e.len as usize) as *const usize);
    let stride = e.stride as usize;
    if count == 0 || count > MAX || (guild as usize) + 16 > stride {
        return Some(Vec::new());
    }
    if !readable(array, count * stride) {
        return None;
    }
    // stored bare (Option<NonZero>) or after a tag
    let read = |i: usize, at: usize| {
        std::ptr::read_unaligned(array.add(i * stride + guild as usize + at) as *const u64)
    };
    let mut ids = BTreeSet::new();
    for i in 0..count {
        let (a, b) = (read(i, 0), read(i, 8));
        if snowflake(a) {
            ids.insert(a);
        } else if a <= 1 && snowflake(b) {
            ids.insert(b);
        }
    }
    Some(ids.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "needs a Phoenix build; set CINDER_PHOENIX_EXE"]
    fn real_channel_entries() {
        let Some(path) = std::env::var_os("CINDER_PHOENIX_EXE") else {
            return;
        };
        let img = crate::page_area::tests::mapped(&std::fs::read(path).unwrap());
        let pe = Pe::parse(&img, cinder_locator::pe::Backing::Mapped).unwrap();
        let events = super::super::locate(&pe, pe.image_base).unwrap();
        let c = events.channels.unwrap();
        let e = entries_of(&pe, &c).unwrap();
        let g = guild_field(&pe).unwrap();
        println!("{e:x?}, guild_id at {g:#x}");
        assert!(g as usize + 8 <= e.stride as usize);
    }

    #[test]
    fn server_ids_come_from_every_channel() {
        // fake map: [pad; ptr; len] then 0x40 entries with the server id at 0x10 (bare, tagged, a dm)
        let mut entries = [0u8; 0x40 * 3];
        entries[0x10..0x18].copy_from_slice(&(1u64 << 60).to_le_bytes());
        entries[0x40 + 0x10..0x40 + 0x18].copy_from_slice(&1u64.to_le_bytes());
        entries[0x40 + 0x18..0x40 + 0x20].copy_from_slice(&((1u64 << 60) + 7).to_le_bytes());
        let mut state = [0u8; 0x40];
        state[0x28..0x30].copy_from_slice(&(entries.as_ptr() as u64).to_le_bytes());
        state[0x30..0x38].copy_from_slice(&3u64.to_le_bytes());
        let l = ChannelLookup {
            map: 0x20,
            lookup: 0,
            name: 0,
            kind: 0,
            index: None,
        };
        let e = Entries {
            ptr: 8,
            len: 0x10,
            stride: 0x40,
        };
        let ids = unsafe { guild_ids(&l, &e, 0x10, state.as_ptr()) }.unwrap();
        assert_eq!(ids, vec![1 << 60, (1 << 60) + 7]);
    }

    #[test]
    fn an_index_is_checked_against_the_count() {
        let entries = [0u8; 3 * 0xc0];
        let mut map = [0u8; 0x38];
        map[0x28..0x30].copy_from_slice(&(entries.as_ptr() as u64).to_le_bytes());
        map[0x30..0x38].copy_from_slice(&3u64.to_le_bytes());
        let e = Entries {
            ptr: 0x28,
            len: 0x30,
            stride: 0xc0,
        };
        unsafe {
            assert_eq!(
                entry(map.as_ptr(), &e, [1, 2]),
                Some(entries.as_ptr().add(0x180))
            );
            assert_eq!(entry(map.as_ptr(), &e, [1, 3]), None);
            assert_eq!(entry(map.as_ptr(), &e, [0, 0]), None);
        }
    }

    #[test]
    #[ignore = "needs a Phoenix build; set CINDER_PHOENIX_EXE"]
    fn real_channel_lookup() {
        let Some(path) = std::env::var_os("CINDER_PHOENIX_EXE") else {
            return;
        };
        let img = crate::page_area::tests::mapped(&std::fs::read(path).unwrap());
        let pe = Pe::parse(&img, cinder_locator::pe::Backing::Mapped).unwrap();
        let events = super::super::locate(&pe, pe.image_base).unwrap();
        let create = events
            .events
            .iter()
            .find(|f| f.name == "MESSAGE_CREATE")
            .unwrap()
            .handler;
        let t0 = std::time::Instant::now();
        let l = locate(&pe, create).unwrap();
        println!("{l:x?} ({} ms)", t0.elapsed().as_millis());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Keep {
    /// what the handler writes to its result slot on the way out ("Ok"), a skipped call writes the same
    pub ok: u64,
}

/// the delete handler's "Ok" + a check that its payload is { name (ptr, len), json (ptr, len) }
/// (it compares the name len with MESSAGE_DELETE_BULK's 19 at [payload+8])
pub(crate) fn keep(pe: &Pe, h: u32) -> Result<Keep, String> {
    const BULK_LEN: u64 = "MESSAGE_DELETE_BULK".len() as u64;
    let code = decode(pe, h, 0x8000);
    let arg = |src: Register| {
        code.iter().take(40).find_map(|i| {
            (matches!(i.code(), Code::Mov_r64_rm64 | Code::Mov_rm64_r64)
                && i.op0_kind() == OpKind::Register
                && i.op1_kind() == OpKind::Register
                && i.op1_register() == src)
                .then(|| i.op0_register())
        })
    };
    let (result, payload) = (
        arg(Register::RCX).ok_or("can't tell where the delete handler keeps its result")?,
        arg(Register::R8).ok_or("can't tell where the delete handler keeps its payload")?,
    );
    let checks_name = code.iter().any(|i| {
        i.code() == Code::Cmp_rm64_imm8
            && i.memory_base() == payload
            && i.memory_displacement64() == 8
            && i.immediate(1) == BULK_LEN
    });
    if !checks_name {
        return Err("the delete handler's payload isn't laid out as expected".into());
    }
    // mov qword [result],imm on the way out
    let oks: BTreeSet<u64> = code
        .iter()
        .take_while(|i| i.code() != Code::Retnq)
        .filter(|i| {
            i.code() == Code::Mov_rm64_imm32
                && i.memory_base() == result
                && i.memory_index() == Register::None
                && i.memory_displacement64() == 0
        })
        .map(|i| i.immediate(1))
        .collect();
    match oks.into_iter().collect::<Vec<_>>().as_slice() {
        [ok] => Ok(Keep { ok: *ok }),
        [] => Err("the delete handler's result wasn't found".into()),
        _ => Err("the delete handler writes more than one result; refusing to guess".into()),
    }
}

#[cfg(test)]
mod keep_tests {
    use super::*;

    #[test]
    #[ignore = "needs a Phoenix build; set CINDER_PHOENIX_EXE"]
    fn real_delete_handler_result() {
        let Some(path) = std::env::var_os("CINDER_PHOENIX_EXE") else {
            return;
        };
        let img = crate::page_area::tests::mapped(&std::fs::read(path).unwrap());
        let pe = Pe::parse(&img, cinder_locator::pe::Backing::Mapped).unwrap();
        let events = super::super::locate(&pe, pe.image_base).unwrap();
        let delete = events
            .events
            .iter()
            .find(|f| f.name == "MESSAGE_DELETE")
            .unwrap()
            .handler;
        let k = keep(&pe, delete).unwrap();
        println!("delete handler {delete:#x}: ok = {:#x}", k.ok);
        assert_eq!(k.ok, 0xFFFF_FFFF_FFFF_FFFE);
    }
}

// own deletes

/// /channels/{}/messages/{} as discord stores it (length before each literal, 0xC0 = a value)
const MESSAGE_ROUTE: &[u8] = b"\x0a/channels/\xc0\x0a/messages/\xc0\x00";
const DELETE_DIALOG: &[u8] = b"chat\\dialogs\\delete_message.rs";
const CALL_SPAN: usize = 0x3000;

fn records_of(pe: &Pe, ptr_base: u64, suffix: &[u8]) -> HashSet<u32> {
    let ends: HashSet<u64> = find_bytes(pe, suffix, &[".rdata"])
        .into_iter()
        .map(|f| ptr_base + f.rva as u64 + suffix.len() as u64)
        .collect();
    let mut out = HashSet::new();
    let Some(rdata) = pe.section_by_name(".rdata") else {
        return out;
    };
    let Some(bytes) = pe.section_bytes(rdata) else {
        return out;
    };
    let (words, _) = bytes.as_chunks::<8>();
    for (i, w) in words.iter().enumerate() {
        let ptr = u64::from_le_bytes(*w);
        let Some(len) = words.get(i + 1) else { break };
        let len = u64::from_le_bytes(*len);
        if (suffix.len() as u64..512).contains(&len) && ends.contains(&ptr.wrapping_add(len)) {
            out.insert(rdata.virtual_address + (i * 8) as u32);
        }
    }
    out
}

pub(crate) fn loaders(
    pe: &Pe,
    ft: &FunctionTable,
    want: &HashSet<u32>,
) -> Result<BTreeSet<u32>, String> {
    let (tva, code) = text(pe)?;
    Ok(lea_refs(code, tva, want)
        .into_iter()
        .filter_map(|(site, _)| ft.function_start(site))
        .collect())
}

fn callees(pe: &Pe, ft: &FunctionTable, f: u32) -> BTreeSet<u32> {
    calls_in(pe, ft, f, CALL_SPAN)
}

/// direct calls in the first `span` bytes. a jmp to another fn's start (tail call) counts
pub(crate) fn calls_in(pe: &Pe, ft: &FunctionTable, f: u32, span: usize) -> BTreeSet<u32> {
    decode(pe, f, span)
        .iter()
        .filter(|i| i.is_call_near() || i.is_jmp_near())
        .filter(|i| {
            u32::try_from(i.ip())
                .ok()
                .and_then(|ip| ft.function_start(ip))
                == Some(f)
        })
        .filter_map(|i| u32::try_from(i.near_branch_target()).ok())
        .filter(|&t| t != f && ft.function_start(t) == Some(t))
        .collect()
}

fn loads(pe: &Pe, f: u32, route: &[u8]) -> bool {
    let routes: HashSet<u32> = find_bytes(pe, route, &[".rdata"])
        .into_iter()
        .map(|x| x.rva)
        .collect();
    pe.read_to_section_end(f, CALL_SPAN)
        .is_some_and(|code| !lea_refs(code, f, &routes).is_empty())
}

pub(crate) fn loads_route(pe: &Pe, f: u32) -> bool {
    loads(pe, f, MESSAGE_ROUTE)
}

// own friend changes

/// /users/@me/relationships/{} (add, remove, block, nickname all go through it)
const RELATIONSHIP_ROUTE: &[u8] = b"\x19/users/@me/relationships/\xc0\x00";

/// every function building a request on that route
pub(crate) fn relationship_requests(pe: &Pe) -> Result<Vec<u32>, String> {
    let ft = FunctionTable::new(pe).ok_or("no function table")?;
    let routes: HashSet<u32> = find_bytes(pe, RELATIONSHIP_ROUTE, &[".rdata"])
        .into_iter()
        .map(|x| x.rva)
        .collect();
    if routes.is_empty() {
        return Err("Discord's relationships route isn't in this build".into());
    }
    let found: Vec<u32> = loaders(pe, &ft, &routes)?.into_iter().collect();
    if found.is_empty() {
        return Err("nothing builds requests on Discord's relationships route".into());
    }
    Ok(found)
}

pub(crate) fn loads_relationship_route(pe: &Pe, f: u32) -> bool {
    loads(pe, f, RELATIONSHIP_ROUTE)
}

/// the request behind deleting my own message: builds a request on the single-message
/// route and the delete dialog reaches it within two calls
pub(crate) fn local_delete(pe: &Pe, ptr_base: u64) -> Result<u32, String> {
    let ft = FunctionTable::new(pe).ok_or("no function table")?;
    let routes: HashSet<u32> = find_bytes(pe, MESSAGE_ROUTE, &[".rdata"])
        .into_iter()
        .map(|x| x.rva)
        .collect();
    if routes.is_empty() {
        return Err("Discord's message route isn't in this build".into());
    }
    let users = loaders(pe, &ft, &routes)?;
    let dialog = loaders(pe, &ft, &records_of(pe, ptr_base, DELETE_DIALOG))?;
    if dialog.is_empty() {
        return Err("Discord's delete dialog isn't in this build".into());
    }
    let mut found = BTreeSet::new();
    for d in dialog {
        for c in callees(pe, &ft, d) {
            if users.contains(&c) {
                found.insert(c);
            }
            for c2 in callees(pe, &ft, c) {
                if users.contains(&c2) {
                    found.insert(c2);
                }
            }
        }
    }
    match found.into_iter().collect::<Vec<_>>().as_slice() {
        [one] => Ok(*one),
        [] => Err("the request behind Discord's delete dialog wasn't found".into()),
        many => Err(format!(
            "{} requests look like Discord's message delete ({many:x?}); refusing to guess",
            many.len()
        )),
    }
}

#[cfg(test)]
mod local_delete_tests {
    use super::*;

    #[test]
    #[ignore = "needs a Phoenix build; set CINDER_PHOENIX_EXE"]
    fn real_local_delete() {
        let Some(path) = std::env::var_os("CINDER_PHOENIX_EXE") else {
            return;
        };
        let img = crate::page_area::tests::mapped(&std::fs::read(path).unwrap());
        let pe = Pe::parse(&img, cinder_locator::pe::Backing::Mapped).unwrap();
        let t0 = std::time::Instant::now();
        let f = local_delete(&pe, pe.image_base).unwrap();
        println!(
            "your deletes go through {f:#x} ({} ms)",
            t0.elapsed().as_millis()
        );
        assert!(loads_route(&pe, f));
    }

    #[test]
    #[ignore = "needs a Phoenix build; set CINDER_PHOENIX_EXE"]
    fn real_relationship_requests() {
        let Some(path) = std::env::var_os("CINDER_PHOENIX_EXE") else {
            return;
        };
        let img = crate::page_area::tests::mapped(&std::fs::read(path).unwrap());
        let pe = Pe::parse(&img, cinder_locator::pe::Backing::Mapped).unwrap();
        let ft = FunctionTable::new(&pe).unwrap();
        let fs = relationship_requests(&pe).unwrap();
        println!("relationship requests {fs:x?}");
        assert!((1..=6).contains(&fs.len()));
        for f in fs {
            assert_eq!(ft.function_start(f), Some(f));
            assert!(loads_relationship_route(&pe, f));
        }
    }
}
