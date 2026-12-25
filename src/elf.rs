//! Object files in memory, and reading and writing them as ELF64 x86-64.

pub type Res<T> = Result<T, String>;

pub const PROGBITS: u32 = 1;
pub const NOBITS: u32 = 8;
pub const WRITE: u64 = 1;
pub const ALLOC: u64 = 2;
pub const EXEC: u64 = 4;
pub const TLS: u64 = 0x400;

pub const R_64: u32 = 1;
pub const R_PC32: u32 = 2;
pub const R_PLT32: u32 = 4;
pub const R_GOTPCREL: u32 = 9;
pub const R_32: u32 = 10;
pub const R_32S: u32 = 11;
pub const R_16: u32 = 12;
pub const R_8: u32 = 14;
pub const R_PC64: u32 = 24;
pub const R_GOTPCRELX: u32 = 41;
pub const R_REX_GOTPCRELX: u32 = 42;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Place {
    Undef,
    Abs,
    Common,
    Sec(usize),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Bind {
    Local = 0,
    Global = 1,
    Weak = 2,
}

pub const NOTYPE: u8 = 0;
pub const OBJECT: u8 = 1;
pub const FUNC: u8 = 2;
pub const SECTION: u8 = 3;

pub struct Sym {
    pub name: String,
    pub place: Place,
    /// Offset in the section; the alignment for common symbols.
    pub value: u64,
    pub size: u64,
    pub bind: Bind,
    pub typ: u8,
}

pub struct Reloc {
    pub off: u64,
    pub typ: u32,
    pub sym: usize,
    pub add: i64,
}

pub struct Sec {
    pub name: String,
    pub typ: u32,
    pub flags: u64,
    pub align: u64,
    pub entsize: u64,
    /// Empty for NOBITS.
    pub data: Vec<u8>,
    pub size: u64,
    pub relocs: Vec<Reloc>,
}

pub struct Obj {
    pub name: String,
    pub secs: Vec<Sec>,
    pub syms: Vec<Sym>,
}

/// Little-endian byte building.
pub trait Put {
    fn p16(&mut self, v: u16);
    fn p32(&mut self, v: u32);
    fn p64(&mut self, v: u64);
}
impl Put for Vec<u8> {
    fn p16(&mut self, v: u16) {
        self.extend(v.to_le_bytes())
    }
    fn p32(&mut self, v: u32) {
        self.extend(v.to_le_bytes())
    }
    fn p64(&mut self, v: u64) {
        self.extend(v.to_le_bytes())
    }
}

#[derive(Default)]
pub struct Shdr {
    pub name: u32,
    pub typ: u32,
    pub flags: u64,
    pub addr: u64,
    pub off: u64,
    pub size: u64,
    pub link: u32,
    pub info: u32,
    pub align: u64,
    pub entsize: u64,
}

impl Shdr {
    pub fn put(&self, out: &mut Vec<u8>) {
        out.p32(self.name);
        out.p32(self.typ);
        out.p64(self.flags);
        out.p64(self.addr);
        out.p64(self.off);
        out.p64(self.size);
        out.p32(self.link);
        out.p32(self.info);
        out.p64(self.align);
        out.p64(self.entsize);
    }
}

pub struct Ehdr {
    pub typ: u16,
    pub entry: u64,
    pub phnum: u16,
    pub shoff: u64,
    pub shnum: u16,
}

impl Ehdr {
    /// The last section is always the section name table.
    pub fn bytes(&self) -> Vec<u8> {
        let mut o = b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0".to_vec();
        o.p16(self.typ);
        o.p16(62);
        o.p32(1);
        o.p64(self.entry);
        o.p64(if self.phnum > 0 { 64 } else { 0 });
        o.p64(self.shoff);
        o.p32(0);
        o.p16(64);
        o.p16(if self.phnum > 0 { 56 } else { 0 });
        o.p16(self.phnum);
        o.p16(64);
        o.p16(self.shnum);
        o.p16(self.shnum - 1);
        o
    }
}

/// A string table that hands out offsets.
pub struct StrTab(pub Vec<u8>);
impl StrTab {
    pub fn new() -> Self {
        StrTab(vec![0])
    }
    pub fn add(&mut self, s: &str) -> u32 {
        if s.is_empty() {
            return 0;
        }
        let at = self.0.len() as u32;
        self.0.extend(s.as_bytes());
        self.0.push(0);
        at
    }
}

pub fn put_sym(out: &mut Vec<u8>, name: u32, bind: Bind, typ: u8, shndx: u16, value: u64, size: u64) {
    out.p32(name);
    out.push((bind as u8) << 4 | typ);
    out.push(0);
    out.p16(shndx);
    out.p64(value);
    out.p64(size);
}

pub fn put_rela(out: &mut Vec<u8>, off: u64, sym: u32, typ: u32, add: i64) {
    out.p64(off);
    out.p64((sym as u64) << 32 | typ as u64);
    out.p64(add as u64);
}

pub fn pad(out: &mut Vec<u8>, align: u64) {
    out.resize((out.len() as u64).next_multiple_of(align.max(1)) as usize, 0);
}

pub fn write_obj(obj: &Obj) -> Vec<u8> {
    let mut out = vec![0; 64];
    let mut names = StrTab::new();
    let mut shdrs = vec![Shdr::default()];
    for s in &obj.secs {
        pad(&mut out, s.align);
        shdrs.push(Shdr {
            name: names.add(&s.name),
            typ: s.typ,
            flags: s.flags,
            off: out.len() as u64,
            size: s.size,
            align: s.align,
            entsize: s.entsize,
            ..Default::default()
        });
        out.extend(&s.data);
    }
    // ELF wants local symbols first.
    let mut order: Vec<usize> = (0..obj.syms.len()).collect();
    order.sort_by_key(|&i| obj.syms[i].bind != Bind::Local);
    let mut index = vec![0u32; obj.syms.len()];
    let (mut symtab, mut strtab) = (vec![0u8; 24], StrTab::new());
    for (n, &i) in order.iter().enumerate() {
        let s = &obj.syms[i];
        index[i] = n as u32 + 1;
        let shndx = match s.place {
            Place::Undef => 0,
            Place::Abs => 0xfff1,
            Place::Common => 0xfff2,
            Place::Sec(i) => i as u16 + 1,
        };
        put_sym(&mut symtab, strtab.add(&s.name), s.bind, s.typ, shndx, s.value, s.size);
    }
    let locals = obj.syms.iter().filter(|s| s.bind == Bind::Local).count() as u32 + 1;
    let with_relocs = obj.secs.iter().filter(|s| !s.relocs.is_empty()).count();
    let symtab_index = (1 + obj.secs.len() + with_relocs) as u32;
    let mut add = |out: &mut Vec<u8>, data: &[u8], h: Shdr| {
        pad(out, 8);
        shdrs.push(Shdr { off: out.len() as u64, size: data.len() as u64, align: 8, ..h });
        out.extend(data);
    };
    for (i, s) in obj.secs.iter().enumerate().filter(|(_, s)| !s.relocs.is_empty()) {
        let mut data = vec![];
        for r in &s.relocs {
            put_rela(&mut data, r.off, index[r.sym], r.typ, r.add);
        }
        let name = names.add(&format!(".rela{}", s.name));
        let h = Shdr { name, typ: 4, flags: 0x40, link: symtab_index, info: i as u32 + 1, entsize: 24, ..Default::default() };
        add(&mut out, &data, h);
    }
    let h = Shdr { name: names.add(".symtab"), typ: 2, link: symtab_index + 1, info: locals, entsize: 24, ..Default::default() };
    add(&mut out, &symtab, h);
    let h = Shdr { name: names.add(".strtab"), typ: 3, ..Default::default() };
    add(&mut out, &strtab.0, h);
    let h = Shdr { name: names.add(".shstrtab"), typ: 3, ..Default::default() };
    add(&mut out, &names.0.clone(), h);
    pad(&mut out, 8);
    let shoff = out.len() as u64;
    for h in &shdrs {
        h.put(&mut out);
    }
    let head = Ehdr { typ: 1, entry: 0, phnum: 0, shoff, shnum: shdrs.len() as u16 }.bytes();
    out[..64].copy_from_slice(&head);
    out
}

/// Bounds-checked reads from an ELF file.
pub struct Reader<'a>(pub &'a [u8]);
impl<'a> Reader<'a> {
    pub fn bytes(&self, off: u64, len: u64) -> Res<&'a [u8]> {
        let end = off.checked_add(len).filter(|&e| e <= self.0.len() as u64);
        end.map(|e| &self.0[off as usize..e as usize]).ok_or_else(|| "truncated ELF file".into())
    }
    pub fn u16(&self, off: u64) -> Res<u16> {
        Ok(u16::from_le_bytes(self.bytes(off, 2)?.try_into().unwrap()))
    }
    pub fn u32(&self, off: u64) -> Res<u32> {
        Ok(u32::from_le_bytes(self.bytes(off, 4)?.try_into().unwrap()))
    }
    pub fn u64(&self, off: u64) -> Res<u64> {
        Ok(u64::from_le_bytes(self.bytes(off, 8)?.try_into().unwrap()))
    }
    pub fn str(&self, off: u64) -> Res<String> {
        let rest = self.bytes(off, (self.0.len() as u64).saturating_sub(off))?;
        let len = rest.iter().position(|&b| b == 0).ok_or("unterminated string in ELF file")?;
        Ok(String::from_utf8_lossy(&rest[..len]).into_owned())
    }
    /// Section headers of a file of the given type (1 object, 3 shared library).
    pub fn sections(&self, typ: u16) -> Res<Vec<Shdr>> {
        if self.bytes(0, 6).ok() != Some(b"\x7fELF\x02\x01") || self.u16(18)? != 62 {
            return Err("not an x86-64 ELF file".into());
        }
        if self.u16(16)? != typ {
            return Err("wrong kind of ELF file".into());
        }
        let (off, n) = (self.u64(40)?, self.u16(60)? as u64);
        (0..n)
            .map(|i| {
                let h = off + i * 64;
                Ok(Shdr {
                    name: self.u32(h)?,
                    typ: self.u32(h + 4)?,
                    flags: self.u64(h + 8)?,
                    addr: self.u64(h + 16)?,
                    off: self.u64(h + 24)?,
                    size: self.u64(h + 32)?,
                    link: self.u32(h + 40)?,
                    info: self.u32(h + 44)?,
                    align: self.u64(h + 48)?,
                    entsize: self.u64(h + 56)?,
                })
            })
            .collect()
    }
}

pub fn read_obj(name: &str, file: &[u8]) -> Res<Obj> {
    let r = Reader(file);
    let sh = r.sections(1)?;
    let at = |i: u32| sh.get(i as usize).ok_or("bad section index in ELF file");
    let names = at(r.u16(62)? as u32)?.off;
    let mut obj = Obj { name: name.into(), secs: vec![], syms: vec![] };
    for h in &sh {
        obj.secs.push(Sec {
            name: r.str(names + h.name as u64)?,
            typ: h.typ,
            flags: h.flags,
            align: h.align.max(1),
            entsize: h.entsize,
            data: if h.typ == NOBITS { vec![] } else { r.bytes(h.off, h.size)?.to_vec() },
            size: h.size,
            relocs: vec![],
        });
    }
    for h in sh.iter().filter(|h| h.typ == 2) {
        let strings = at(h.link)?.off;
        for off in (h.off..h.off + h.size).step_by(24) {
            let (info, shndx) = (r.bytes(off + 4, 1)?[0], r.u16(off + 6)?);
            obj.syms.push(Sym {
                name: r.str(strings + r.u32(off)? as u64)?,
                place: match shndx {
                    0 => Place::Undef,
                    0xfff1 => Place::Abs,
                    0xfff2 => Place::Common,
                    i if (i as usize) < sh.len() => Place::Sec(i as usize),
                    _ => return Err("unsupported symbol section index".into()),
                },
                value: r.u64(off + 8)?,
                size: r.u64(off + 16)?,
                bind: match info >> 4 {
                    0 => Bind::Local,
                    2 => Bind::Weak,
                    _ => Bind::Global,
                },
                typ: info & 15,
            });
        }
    }
    for h in sh.iter().filter(|h| h.typ == 4) {
        for off in (h.off..h.off + h.size).step_by(24) {
            let info = r.u64(off + 8)?;
            let rel = Reloc { off: r.u64(off)?, typ: info as u32, sym: (info >> 32) as usize, add: r.u64(off + 16)? as i64 };
            if rel.sym >= obj.syms.len() {
                return Err("bad symbol index in relocation".into());
            }
            obj.secs.get_mut(h.info as usize).ok_or("bad relocation section")?.relocs.push(rel);
        }
    }
    Ok(obj)
}
