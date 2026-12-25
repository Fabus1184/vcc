//! The linker: objects in, a dynamically linked x86-64 executable out.
//! Fixed address, no lazy binding, only shared libraries (no .a files).
use crate::asm::assemble;
use crate::elf::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;

/// What crt1.o and libc_nonshared.a would provide.
const RUNTIME: &str = "
    .globl _start
    .type _start, @function
_start:
    xorl %ebp, %ebp
    movq %rdx, %r9
    popq %rsi
    movq %rsp, %rdx
    andq $-16, %rsp
    pushq %rax
    pushq %rsp
    xorl %r8d, %r8d
    xorl %ecx, %ecx
    movq $main, %rdi
    call __libc_start_main
    hlt
    .size _start, .-_start
    .weak atexit
    .type atexit, @function
atexit:
    xorl %edx, %edx
    xorl %esi, %esi
    jmp __cxa_atexit
    .size atexit, .-atexit
";

pub enum LinkError {
    /// Undefined symbols: object index (None for the runtime) and symbol name.
    Undefined(Vec<(Option<usize>, String)>),
    Duplicate { name: String, first: usize, second: usize },
    Other(String),
}
impl From<String> for LinkError {
    fn from(s: String) -> Self {
        LinkError::Other(s)
    }
}

impl LinkError {
    pub fn message(&self, objs: &[Obj]) -> String {
        match self {
            LinkError::Other(e) => e.clone(),
            LinkError::Duplicate { name, first, second } => format!("multiple definition of `{name}' in {} and {}", objs[*first].name, objs[*second].name),
            LinkError::Undefined(list) => {
                let show = |(obj, name): &(Option<usize>, String)| match obj {
                    Some(i) => format!("{}: undefined reference to `{name}'", objs[*i].name),
                    None => format!("undefined reference to `{name}'"),
                };
                let hint = match load_lib("m") {
                    Ok(m) if list.iter().all(|(_, n)| m.syms.contains_key(n)) => "\n(this is in the math library: add -lm)",
                    _ => "",
                };
                list.iter().map(show).collect::<Vec<_>>().join("\n") + hint
            }
        }
    }
}

struct LibSym {
    value: u64,
    size: u64,
    typ: u8,
    version: Option<String>,
}

pub struct Lib {
    soname: String,
    syms: HashMap<String, LibSym>,
    by_value: HashMap<u64, Vec<String>>,
}

/// Load `lib<name>.so`, stepping over the linker scripts some distributions put there.
pub fn load_lib(name: &str) -> Res<Lib> {
    let dirs = ["/usr/lib", "/usr/lib64", "/usr/lib/x86_64-linux-gnu", "/lib/x86_64-linux-gnu", "/lib64"];
    let file = format!("lib{name}.so");
    let mut found: Vec<PathBuf> = vec![];
    for d in dirs {
        found.push(PathBuf::from(d).join(&file));
        let mut versioned: Vec<PathBuf> = std::fs::read_dir(d)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().strip_prefix(&file).is_some_and(|r| r.starts_with('.')))
            .map(|e| e.path())
            .collect();
        versioned.sort();
        found.extend(versioned);
    }
    for p in found {
        if let Ok(b) = std::fs::read(&p) {
            if b.starts_with(b"\x7fELF") {
                return parse_lib(&b).map_err(|e| format!("{}: {e}", p.display()));
            }
        }
    }
    Err(format!("cannot find -l{name}"))
}

fn parse_lib(b: &[u8]) -> Res<Lib> {
    let r = Reader(b);
    let sh = r.sections(3)?;
    let get = |t: u32| sh.iter().find(|h| h.typ == t);
    let dynsym = get(11).ok_or("no dynamic symbols")?;
    let strings = sh.get(dynsym.link as usize).ok_or("no dynamic strings")?.off;
    let mut versions = HashMap::new();
    if let Some(d) = get(0x6fff_fffd) {
        let mut at = d.off;
        for _ in 0..d.info {
            versions.insert(r.u16(at + 4)?, r.str(strings + r.u32(at + r.u32(at + 12)? as u64)? as u64)?);
            at += r.u32(at + 16)? as u64;
        }
    }
    let mut lib = Lib { soname: String::new(), syms: HashMap::new(), by_value: HashMap::new() };
    let dynamic = get(6).ok_or("no dynamic section")?;
    for at in (dynamic.off..dynamic.off + dynamic.size).step_by(16) {
        if r.u64(at)? == 14 {
            lib.soname = r.str(strings + r.u64(at + 8)?)?;
        }
    }
    let versym = get(0x6fff_ffff).map(|h| h.off);
    for i in 1..dynsym.size / 24 {
        let at = dynsym.off + i * 24;
        let info = r.bytes(at + 4, 1)?[0];
        let ver = versym.map(|v| r.u16(v + i * 2)).transpose()?.unwrap_or(1);
        // Skip undefined, local, thread-local and superseded (hidden) versions.
        if r.u16(at + 6)? == 0 || info >> 4 == 0 || info & 15 == 6 || ver & 0x8000 != 0 {
            continue;
        }
        let name = r.str(strings + r.u32(at)? as u64)?;
        let version = if ver > 1 { versions.get(&ver).cloned() } else { None };
        let s = LibSym { value: r.u64(at + 8)?, size: r.u64(at + 16)?, typ: info & 15, version };
        lib.by_value.entry(s.value).or_default().push(name.clone());
        lib.syms.insert(name, s);
    }
    Ok(lib)
}

fn sysv_hash(s: &str) -> u32 {
    s.bytes().fold(0u32, |h, c| {
        let h = (h << 4).wrapping_add(c as u32);
        let g = h & 0xf000_0000;
        (h ^ g >> 24) & !g
    })
}

/// A section of the output file.
struct Out {
    name: &'static str,
    typ: u32,
    flags: u64,
    align: u64,
    entsize: u64,
    data: Vec<u8>,
    size: u64,
    addr: u64,
}

const NAMES: [(&str, u32, u64, u64, u64); 18] = [
    (".interp", 1, ALLOC, 1, 0),
    (".hash", 5, ALLOC, 8, 4),
    (".dynsym", 11, ALLOC, 8, 24),
    (".dynstr", 3, ALLOC, 1, 0),
    (".gnu.version", 0x6fff_ffff, ALLOC, 2, 2),
    (".gnu.version_r", 0x6fff_fffe, ALLOC, 8, 0),
    (".rela.dyn", 4, ALLOC, 8, 24),
    (".rela.plt", 4, ALLOC, 8, 24),
    (".rodata", 1, ALLOC, 1, 0),
    (".text", 1, ALLOC | EXEC, 16, 0),
    (".plt", 1, ALLOC | EXEC, 16, 16),
    (".init_array", 14, ALLOC | WRITE, 8, 8),
    (".fini_array", 15, ALLOC | WRITE, 8, 8),
    (".data", 1, ALLOC | WRITE, 1, 0),
    (".dynamic", 6, ALLOC | WRITE, 8, 16),
    (".got", 1, ALLOC | WRITE, 8, 8),
    (".got.plt", 1, ALLOC | WRITE, 8, 8),
    (".bss", 8, ALLOC | WRITE, 1, 0),
];
const INTERP: usize = 0;
const HASH: usize = 1;
const DYNSYM: usize = 2;
const DYNSTR: usize = 3;
const VERSYM: usize = 4;
const VERNEED: usize = 5;
const RELA_DYN: usize = 6;
const RELA_PLT: usize = 7;
const RODATA: usize = 8;
const TEXT: usize = 9;
const PLT: usize = 10;
const INIT: usize = 11;
const FINI: usize = 12;
const DATA: usize = 13;
const DYNAMIC: usize = 14;
const GOT: usize = 15;
const GOTPLT: usize = 16;
const BSS: usize = 17;

const BASE: u64 = 0x40_0000;
const PAGE: u64 = 0x1000;

/// Dynamic symbol: import, export, or both (copied data).
struct Dyn {
    name: String,
    lib: Option<usize>,
    kind: DynKind,
}
#[derive(PartialEq)]
enum DynKind {
    Import { canonical_plt: bool },
    Copy { at: u64, size: u64 },
    Export(usize, usize),
}

fn is_plt_type(t: u8) -> bool {
    t == FUNC || t == 10 // or an indirect function
}

pub fn link(input: &[Obj], libs: &[Lib]) -> Result<Vec<u8>, LinkError> {
    let user_objs = input.len();
    let runtime = assemble("runtime", RUNTIME)?;
    let objs: Vec<&Obj> = input.iter().chain([&runtime]).collect();

    // Global symbols: strong beats common beats weak.
    let mut globals: HashMap<String, (usize, usize)> = HashMap::new();
    let rank = |s: &Sym| match (s.place, s.bind) {
        (Place::Common, _) => 1,
        (_, Bind::Weak) => 0,
        _ => 2,
    };
    for (oi, o) in objs.iter().enumerate() {
        for (si, s) in o.syms.iter().enumerate() {
            if s.bind == Bind::Local || s.place == Place::Undef {
                continue;
            }
            if let Some(&(po, ps)) = globals.get(&s.name) {
                let old = &objs[po].syms[ps];
                if rank(old) == 2 && rank(s) == 2 {
                    return Err(LinkError::Duplicate { name: s.name.clone(), first: po, second: oi });
                }
                let bigger_common = rank(old) == 1 && rank(s) == 1 && s.size > old.size;
                if rank(s) <= rank(old) && !bigger_common {
                    continue;
                }
            }
            globals.insert(s.name.clone(), (oi, si));
        }
    }

    // Place input sections.
    let mut out: Vec<Out> = NAMES.iter().map(|&(name, typ, flags, align, entsize)| Out { name, typ, flags, align, entsize, data: vec![], size: 0, addr: 0 }).collect();
    let mut placed: HashMap<(usize, usize), (usize, u64)> = HashMap::new();
    for (oi, o) in objs.iter().enumerate() {
        for (si, s) in o.secs.iter().enumerate() {
            if s.flags & ALLOC == 0 || s.name == ".eh_frame" || s.name.starts_with(".note") {
                continue;
            }
            if s.flags & TLS != 0 {
                return Err(format!("{}: thread-local storage is not supported", o.name).into());
            }
            let to = match (s.typ, s.flags) {
                (14, _) => INIT,
                (15, _) => FINI,
                (NOBITS, _) => BSS,
                (_, f) if f & EXEC != 0 => TEXT,
                (_, f) if f & WRITE != 0 => DATA,
                _ => RODATA,
            };
            let t = &mut out[to];
            t.align = t.align.max(s.align);
            let at = t.size.next_multiple_of(s.align.max(1));
            t.size = at + s.size;
            if to != BSS {
                t.data.resize(at as usize, if to == TEXT { 0xcc } else { 0 });
                t.data.extend(&s.data);
            }
            placed.insert((oi, si), (to, at));
        }
    }
    let mut bss = |size: u64, align: u64| {
        let t = &mut out[BSS];
        t.align = t.align.max(align);
        let at = t.size.next_multiple_of(align.max(1));
        t.size = at + size;
        at
    };
    let mut commons: HashMap<(usize, usize), u64> = HashMap::new();
    for (oi, o) in objs.iter().enumerate() {
        for (si, s) in o.syms.iter().enumerate() {
            if s.place == Place::Common && (s.bind == Bind::Local || globals.get(&s.name) == Some(&(oi, si))) {
                commons.insert((oi, si), bss(s.size, s.value));
            }
        }
    }

    // Decide what every undefined symbol needs.
    let mut dyns: Vec<Dyn> = vec![];
    let mut dyn_index: HashMap<String, usize> = HashMap::new();
    let mut plt: BTreeMap<usize, u64> = BTreeMap::new(); // dyn symbol -> slot
    let mut got: Vec<(usize, usize)> = vec![]; // one slot per symbol, by a representative reference
    let mut got_slot: HashMap<String, u64> = HashMap::new();
    let mut undefined = vec![];
    let got_key = |oi: usize, si: usize, s: &Sym| if s.bind == Bind::Local { format!("\0{oi}/{si}") } else { s.name.clone() };
    for (oi, o) in objs.iter().enumerate() {
        for (sec, s) in o.secs.iter().enumerate() {
            if !placed.contains_key(&(oi, sec)) {
                continue;
            }
            for r in &s.relocs {
                let sym = &o.syms[r.sym];
                let via_got = matches!(r.typ, R_GOTPCREL | R_GOTPCRELX | R_REX_GOTPCRELX);
                if via_got {
                    got_slot.entry(got_key(oi, r.sym, sym)).or_insert_with(|| {
                        got.push((oi, r.sym));
                        got.len() as u64 - 1
                    });
                }
                if sym.bind == Bind::Local || globals.contains_key(&sym.name) {
                    continue;
                }
                let Some(lib) = libs.iter().position(|l| l.syms.contains_key(&sym.name)) else {
                    let entry = (if oi < user_objs { Some(oi) } else { None }, sym.name.clone());
                    if sym.bind != Bind::Weak && !undefined.contains(&entry) {
                        undefined.push(entry);
                    }
                    continue;
                };
                let def = &libs[lib].syms[&sym.name];
                let di = *dyn_index.entry(sym.name.clone()).or_insert_with(|| {
                    dyns.push(Dyn { name: sym.name.clone(), lib: Some(lib), kind: DynKind::Import { canonical_plt: false } });
                    dyns.len() - 1
                });
                if via_got {
                    continue;
                }
                if is_plt_type(def.typ) || r.typ == R_PLT32 {
                    let n = plt.len() as u64;
                    plt.entry(di).or_insert(n);
                    if r.typ != R_PLT32 {
                        dyns[di].kind = DynKind::Import { canonical_plt: true };
                    }
                } else if !matches!(dyns[di].kind, DynKind::Copy { .. }) {
                    // Library data gets copied into our .bss; every alias must follow it there.
                    let align = if def.size >= 32 { 32 } else { 16 };
                    let at = bss(def.size, align);
                    let names = libs[lib].by_value[&def.value].clone();
                    for name in names.iter().filter(|n| !globals.contains_key(*n) && libs[lib].syms[*n].typ == def.typ) {
                        let i = *dyn_index.entry(name.clone()).or_insert_with(|| {
                            dyns.push(Dyn { name: name.clone(), lib: Some(lib), kind: DynKind::Import { canonical_plt: false } });
                            dyns.len() - 1
                        });
                        dyns[i].kind = DynKind::Copy { at, size: def.size };
                    }
                }
            }
        }
    }
    if !undefined.is_empty() {
        return Err(LinkError::Undefined(undefined));
    }
    // Our definitions of names the libraries also use must be visible to them.
    let mut exports: Vec<_> = globals.iter().filter(|(n, _)| libs.iter().any(|l| l.syms.contains_key(*n))).collect();
    exports.sort();
    for (name, &(oi, si)) in exports {
        dyns.push(Dyn { name: name.clone(), lib: None, kind: DynKind::Export(oi, si) });
    }

    // Version requirements: numbered from 2, grouped by library.
    let mut dynstr = StrTab::new();
    let used: HashSet<usize> = dyns.iter().filter_map(|d| d.lib).collect();
    let mut version_ids: HashMap<(usize, &str), u16> = HashMap::new();
    let mut needs: Vec<(usize, Vec<&str>)> = vec![];
    for (li, lib) in libs.iter().enumerate() {
        let mut vs: Vec<&str> = dyns.iter().filter(|d| d.lib == Some(li)).filter_map(|d| lib.syms[&d.name].version.as_deref()).collect();
        vs.sort();
        vs.dedup();
        for v in &vs {
            version_ids.insert((li, v), version_ids.len() as u16 + 2);
        }
        if !vs.is_empty() {
            needs.push((li, vs));
        }
    }
    let mut verneed = vec![];
    for (n, (li, vs)) in needs.iter().enumerate() {
        verneed.p16(1);
        verneed.p16(vs.len() as u16);
        verneed.p32(dynstr.add(&libs[*li].soname));
        verneed.p32(16);
        verneed.p32(if n + 1 == needs.len() { 0 } else { 16 + 16 * vs.len() as u32 });
        for (i, v) in vs.iter().enumerate() {
            verneed.p32(sysv_hash(v));
            verneed.p16(0);
            verneed.p16(version_ids[&(*li, *v)]);
            verneed.p32(dynstr.add(v));
            verneed.p32(if i + 1 == vs.len() { 0 } else { 16 });
        }
    }
    let mut versym = vec![0, 0];
    for d in &dyns {
        let v = d.lib.and_then(|l| libs[l].syms[&d.name].version.as_deref().map(|v| version_ids[&(l, v)]));
        versym.p16(v.unwrap_or(1));
    }
    let mut hash = vec![];
    let (count, buckets) = (dyns.len() as u32 + 1, (dyns.len() as u32 / 2).max(1));
    let (mut heads, mut chain) = (vec![0u32; buckets as usize], vec![0u32; count as usize]);
    for (i, d) in dyns.iter().enumerate() {
        let b = (sysv_hash(&d.name) % buckets) as usize;
        chain[i + 1] = std::mem::replace(&mut heads[b], i as u32 + 1);
    }
    for v in [buckets, count].iter().chain(&heads).chain(&chain) {
        hash.p32(*v);
    }
    let names: Vec<u32> = dyns.iter().map(|d| dynstr.add(&d.name)).collect();
    let needed: Vec<u32> = (0..libs.len()).filter(|i| used.contains(i)).map(|i| dynstr.add(&libs[i].soname)).collect();

    // Everything has a size now.
    out[INTERP].data = b"/lib64/ld-linux-x86-64.so.2\0".to_vec();
    out[HASH].data = hash;
    out[DYNSYM].size = 24 * count as u64;
    out[DYNSTR].data = dynstr.0;
    out[VERSYM].data = versym;
    out[VERNEED].data = verneed;
    let imported = |oi: usize, si: usize| {
        let s = &objs[oi].syms[si];
        (s.bind != Bind::Local && !globals.contains_key(&s.name)).then(|| dyn_index.get(&s.name).copied()).flatten()
    };
    let copies: Vec<usize> = {
        let mut seen = HashSet::new();
        (0..dyns.len()).filter(|&i| matches!(dyns[i].kind, DynKind::Copy { at, .. } if seen.insert(at))).collect()
    };
    out[RELA_DYN].size = 24 * (got.iter().filter(|g| imported(g.0, g.1).is_some()).count() + copies.len()) as u64;
    out[RELA_PLT].size = 24 * plt.len() as u64;
    out[PLT].size = 16 * plt.len() as u64;
    out[GOT].size = 8 * got.len() as u64;
    out[GOTPLT].size = 8 * (3 + plt.len()) as u64;
    out[DYNAMIC].size = 16 * 28;
    for o in &mut out {
        o.size = o.size.max(o.data.len() as u64);
    }

    // Addresses. File offset = address - BASE; permissions change on page boundaries.
    let mut at = BASE + 64 + 56 * 7;
    let mut flags = ALLOC;
    for o in &mut out {
        if o.flags != flags {
            at = at.next_multiple_of(PAGE);
            flags = o.flags;
        }
        at = at.next_multiple_of(o.align);
        o.addr = at;
        at += o.size;
    }
    let addr: Vec<u64> = out.iter().map(|o| o.addr).collect();
    let mut plt_slots: Vec<(usize, u64)> = plt.iter().map(|(&d, &s)| (d, s)).collect();
    plt_slots.sort_by_key(|x| x.1);

    let local = |oi: usize, si: usize| -> u64 {
        let s = &objs[oi].syms[si];
        match s.place {
            Place::Sec(sec) => placed.get(&(oi, sec)).map_or(0, |&(o, off)| addr[o] + off + s.value),
            Place::Common => addr[BSS] + commons[&(oi, si)],
            Place::Abs => s.value,
            Place::Undef => 0,
        }
    };
    let resolve = |oi: usize, si: usize| -> u64 {
        let s = &objs[oi].syms[si];
        if s.bind == Bind::Local {
            return local(oi, si);
        }
        if let Some(&(o, i)) = globals.get(&s.name) {
            return local(o, i);
        }
        match dyn_index.get(&s.name) {
            Some(&d) => match dyns[d].kind {
                DynKind::Copy { at, .. } => addr[BSS] + at,
                _ => plt.get(&d).map_or(0, |n| addr[PLT] + 16 * n),
            },
            None => 0,
        }
    };

    // Generated contents.
    let mut dynsym = vec![0; 24];
    for (d, &name) in dyns.iter().zip(&names) {
        let (typ, shndx, value, size) = match d.kind {
            DynKind::Import { canonical_plt } => {
                let t = if is_plt_type(libs[d.lib.unwrap()].syms[&d.name].typ) { FUNC } else { NOTYPE };
                (t, 0, if canonical_plt { addr[PLT] + 16 * plt[&dyn_index[&d.name]] } else { 0 }, 0)
            }
            DynKind::Copy { at, size } => (OBJECT, BSS as u16 + 1, addr[BSS] + at, size),
            DynKind::Export(o, i) => {
                let s = &objs[o].syms[i];
                let shndx = match s.place {
                    Place::Sec(sec) => placed.get(&(o, sec)).map_or(0xfff1, |p| p.0 as u16 + 1),
                    Place::Common => BSS as u16 + 1,
                    _ => 0xfff1,
                };
                (s.typ, shndx, local(o, i), s.size)
            }
        };
        put_sym(&mut dynsym, name, Bind::Global, typ, shndx, value, size);
    }
    let (mut rela_dyn, mut rela_plt, mut got_data) = (vec![], vec![], vec![]);
    for (slot, &(oi, si)) in got.iter().enumerate() {
        match imported(oi, si) {
            Some(d) => {
                put_rela(&mut rela_dyn, addr[GOT] + 8 * slot as u64, d as u32 + 1, 6, 0); // GLOB_DAT
                got_data.p64(0);
            }
            None => got_data.p64(resolve(oi, si)),
        }
    }
    for d in copies {
        if let DynKind::Copy { at, .. } = dyns[d].kind {
            put_rela(&mut rela_dyn, addr[BSS] + at, d as u32 + 1, 5, 0);
        }
    }
    let (mut gotplt, mut plt_code) = (vec![], vec![]);
    gotplt.p64(addr[DYNAMIC]);
    gotplt.extend([0; 16]);
    for &(d, n) in &plt_slots {
        let slot = addr[GOTPLT] + 24 + 8 * n;
        put_rela(&mut rela_plt, slot, d as u32 + 1, 7, 0); // JUMP_SLOT
        gotplt.p64(0);
        plt_code.extend([0xff, 0x25]); // jmp *slot(%rip)
        plt_code.p32((slot as i64 - (addr[PLT] + 16 * n + 6) as i64) as u32);
        plt_code.extend([0xcc; 10]);
    }
    let mut dynamic = vec![];
    let mut tag = |t: u64, v: u64| {
        dynamic.p64(t);
        dynamic.p64(v);
    };
    needed.iter().for_each(|&n| tag(1, n as u64));
    for (t, v) in [(4, addr[HASH]), (5, addr[DYNSTR]), (6, addr[DYNSYM]), (10, out[DYNSTR].size), (11, 24), (21, 0)] {
        tag(t, v);
    }
    if !rela_dyn.is_empty() {
        [(7, addr[RELA_DYN]), (8, out[RELA_DYN].size), (9, 24)].into_iter().for_each(|(t, v)| tag(t, v));
    }
    if !rela_plt.is_empty() {
        [(3, addr[GOTPLT]), (23, addr[RELA_PLT]), (2, out[RELA_PLT].size), (20, 7)].into_iter().for_each(|(t, v)| tag(t, v));
    }
    if !needs.is_empty() {
        [(0x6fff_fff0, addr[VERSYM]), (0x6fff_fffe, addr[VERNEED]), (0x6fff_ffff, needs.len() as u64)].into_iter().for_each(|(t, v)| tag(t, v));
    }
    for (sec, t) in [(INIT, 25), (FINI, 26)] {
        if out[sec].size > 0 {
            tag(t, addr[sec]);
            tag(t + 2, out[sec].size);
        }
    }
    tag(30, 8); // BIND_NOW
    tag(0x6fff_fffb, 1);
    if dynamic.len() as u64 > out[DYNAMIC].size - 16 {
        return Err("too many shared libraries".to_string().into());
    }
    dynamic.resize(out[DYNAMIC].size as usize, 0);
    for (i, d) in [(DYNSYM, dynsym), (RELA_DYN, rela_dyn), (RELA_PLT, rela_plt), (GOT, got_data), (GOTPLT, gotplt), (PLT, plt_code), (DYNAMIC, dynamic)] {
        out[i].data = d;
    }

    // Relocate.
    for (oi, o) in objs.iter().enumerate() {
        for (sec, s) in o.secs.iter().enumerate() {
            let Some(&(to, base)) = placed.get(&(oi, sec)) else { continue };
            for r in &s.relocs {
                let sym = &o.syms[r.sym];
                let fail = |m: &str| LinkError::Other(format!("{}: {m} (symbol `{}', {}+{:#x})", o.name, sym.name, s.name, r.off));
                let place = addr[to] + base + r.off;
                let target = match r.typ {
                    R_GOTPCREL | R_GOTPCRELX | R_REX_GOTPCRELX => addr[GOT] + 8 * got_slot[&got_key(oi, r.sym, sym)],
                    _ => resolve(oi, r.sym),
                } as i64;
                let v = target + r.add;
                let rel = v - place as i64;
                let (v, size, ok) = match r.typ {
                    R_64 => (v, 8, true),
                    R_PC64 => (rel, 8, true),
                    R_PC32 | R_PLT32 | R_GOTPCREL | R_GOTPCRELX | R_REX_GOTPCRELX => (rel, 4, i32::try_from(rel).is_ok()),
                    R_32 => (v, 4, u32::try_from(v).is_ok()),
                    R_32S => (v, 4, i32::try_from(v).is_ok()),
                    R_16 => (v, 2, u16::try_from(v).is_ok()),
                    R_8 => (v, 1, u8::try_from(v).is_ok()),
                    t => return Err(fail(&format!("unsupported relocation type {t}"))),
                };
                if !ok {
                    return Err(fail("relocation does not fit"));
                }
                let at = (base + r.off) as usize;
                let field = out[to].data.get_mut(at..at + size).ok_or_else(|| fail("relocation outside its section"))?;
                field.copy_from_slice(&v.to_le_bytes()[..size]);
            }
        }
    }

    let entry = globals["_start"];
    Ok(write_exe(&out, local(entry.0, entry.1), &objs, &placed, &local))
}

fn write_exe(out: &[Out], entry: u64, objs: &[&Obj], placed: &HashMap<(usize, usize), (usize, u64)>, local: &dyn Fn(usize, usize) -> u64) -> Vec<u8> {
    let mut phdrs: Vec<u8> = vec![];
    let mut ph = |typ: u32, flags: u32, addr: u64, file: u64, mem: u64, align: u64| {
        phdrs.p32(typ);
        phdrs.p32(flags);
        for v in [if addr == 0 { 0 } else { addr - BASE }, addr, addr, file, mem, align] {
            phdrs.p64(v);
        }
    };
    let end = |i: usize| out[i].addr + out[i].size;
    ph(6, 4, BASE + 64, 56 * 7, 56 * 7, 8);
    ph(3, 4, out[INTERP].addr, out[INTERP].size, out[INTERP].size, 1);
    ph(1, 4, BASE, end(RODATA) - BASE, end(RODATA) - BASE, PAGE);
    let text = out[TEXT].addr;
    ph(1, 5, text, end(PLT) - text, end(PLT) - text, PAGE);
    let data = out[INIT].addr;
    ph(1, 6, data, end(GOTPLT) - data, end(BSS) - data, PAGE);
    ph(2, 6, out[DYNAMIC].addr, out[DYNAMIC].size, out[DYNAMIC].size, 8);
    ph(0x6474_e551, 6, 0, 0, 0, 16); // non-executable stack

    let mut file = vec![0; 64];
    file.extend(phdrs);
    let mut names = StrTab::new();
    let mut shdrs = vec![Shdr::default()];
    for o in out {
        if o.typ != NOBITS {
            file.resize((o.addr - BASE) as usize, 0);
            file.extend(&o.data);
        }
        let (link, info) = match o.name {
            ".hash" | ".gnu.version" | ".rela.dyn" => (DYNSYM + 1, 0),
            ".rela.plt" => (DYNSYM + 1, GOTPLT + 1),
            ".dynsym" => (DYNSTR + 1, 1),
            ".dynamic" => (DYNSTR + 1, 0),
            ".gnu.version_r" => (DYNSTR + 1, (o.size > 0) as usize),
            _ => (0, 0),
        };
        shdrs.push(Shdr {
            name: names.add(o.name),
            typ: o.typ,
            flags: o.flags,
            addr: o.addr,
            off: o.addr - BASE,
            size: o.size,
            link: link as u32,
            info: info as u32,
            align: o.align,
            entsize: o.entsize,
        });
    }
    // Symbols for debuggers and disassemblers.
    let (mut symtab, mut strtab, mut locals) = (vec![0; 24], StrTab::new(), 1);
    for want_local in [true, false] {
        for (oi, o) in objs.iter().enumerate() {
            for (si, s) in o.syms.iter().enumerate() {
                let Place::Sec(sec) = s.place else { continue };
                let Some(p) = placed.get(&(oi, sec)) else { continue };
                if s.name.is_empty() || (s.bind == Bind::Local) != want_local {
                    continue;
                }
                put_sym(&mut symtab, strtab.add(&s.name), s.bind, s.typ, p.0 as u16 + 1, local(oi, si), s.size);
                locals += want_local as u32;
            }
        }
    }
    let link = shdrs.len() as u32 + 1;
    for (name, typ, data, info) in [(".symtab", 2, symtab, locals), (".strtab", 3, strtab.0, 0), (".shstrtab", 3, vec![], 0)] {
        pad(&mut file, 8);
        let id = names.add(name);
        let data = if name == ".shstrtab" { names.0.clone() } else { data };
        let sym = typ == 2;
        shdrs.push(Shdr { name: id, typ, off: file.len() as u64, size: data.len() as u64, link: if sym { link } else { 0 }, info, align: 8, entsize: if sym { 24 } else { 0 }, ..Default::default() });
        file.extend(data);
    }
    pad(&mut file, 8);
    let shoff = file.len() as u64;
    shdrs.iter().for_each(|h| h.put(&mut file));
    file[..64].copy_from_slice(&Ehdr { typ: 2, entry, phnum: 7, shoff, shnum: shdrs.len() as u16 }.bytes());
    file
}
