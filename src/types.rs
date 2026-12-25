//! C types: sizes, layouts, the calling convention, and printing them as C.
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Clone)]
pub struct Ty {
    pub k: Rc<K>,
    pub konst: bool,
}

pub enum K {
    Void,
    Bool,
    Int { size: u8, signed: bool, rank: u8, name: &'static str },
    Float(u8),
    Ptr(Ty),
    /// None: length not known (yet).
    Array(Ty, Option<u64>),
    Func(Func),
    Rec(Rc<Record>),
}

pub struct Func {
    pub ret: Ty,
    pub params: Vec<(Option<Rc<str>>, Ty)>,
    pub variadic: bool,
    /// False for `f()`, which says nothing about its parameters.
    pub proto: bool,
}

pub struct Record {
    /// With the keyword: `struct node`.
    pub name: String,
    pub union: bool,
    pub body: RefCell<Option<Layout>>,
}

#[derive(Clone)]
pub struct Layout {
    pub size: u64,
    pub align: u64,
    pub fields: Vec<Field>,
}

#[derive(Clone)]
pub struct Field {
    pub name: Option<Rc<str>>,
    pub ty: Ty,
    pub off: u64,
    /// First bit within the storage unit at `off`, and width.
    pub bits: Option<(u32, u32)>,
}

pub fn ty(k: K) -> Ty {
    Ty { k: Rc::new(k), konst: false }
}
fn int(size: u8, signed: bool, rank: u8, name: &'static str) -> Ty {
    ty(K::Int { size, signed, rank, name })
}
pub fn char_() -> Ty {
    int(1, true, 1, "char")
}
pub fn schar() -> Ty {
    int(1, true, 1, "signed char")
}
pub fn uchar() -> Ty {
    int(1, false, 1, "unsigned char")
}
pub fn short(s: bool) -> Ty {
    int(2, s, 2, if s { "short" } else { "unsigned short" })
}
pub fn int_(s: bool) -> Ty {
    int(4, s, 3, if s { "int" } else { "unsigned int" })
}
pub fn long(s: bool) -> Ty {
    int(8, s, 4, if s { "long" } else { "unsigned long" })
}
pub fn llong(s: bool) -> Ty {
    int(8, s, 5, if s { "long long" } else { "unsigned long long" })
}
pub fn float(n: u8) -> Ty {
    ty(K::Float(n))
}
pub fn ptr(t: Ty) -> Ty {
    ty(K::Ptr(t))
}
pub fn void() -> Ty {
    ty(K::Void)
}

impl Ty {
    pub fn size(&self) -> Option<u64> {
        Some(match &*self.k {
            K::Void | K::Func(_) => return None,
            K::Bool => 1,
            K::Int { size, .. } | K::Float(size) => *size as u64,
            K::Ptr(_) => 8,
            K::Array(t, n) => t.size()?.checked_mul((*n)?)?,
            K::Rec(r) => r.body.borrow().as_ref()?.size,
        })
    }
    pub fn align(&self) -> u64 {
        match &*self.k {
            K::Array(t, _) => t.align(),
            K::Rec(r) => r.body.borrow().as_ref().map_or(1, |l| l.align),
            _ => self.size().unwrap_or(1),
        }
    }
    pub fn is_int(&self) -> bool {
        matches!(*self.k, K::Int { .. } | K::Bool)
    }
    pub fn is_float(&self) -> bool {
        matches!(*self.k, K::Float(_))
    }
    pub fn is_arith(&self) -> bool {
        self.is_int() || self.is_float()
    }
    pub fn is_scalar(&self) -> bool {
        self.is_arith() || self.pointee().is_some()
    }
    pub fn is_void(&self) -> bool {
        matches!(*self.k, K::Void)
    }
    pub fn is_signed(&self) -> bool {
        matches!(*self.k, K::Int { signed: true, .. })
    }
    pub fn pointee(&self) -> Option<&Ty> {
        if let K::Ptr(t) = &*self.k { Some(t) } else { None }
    }
    pub fn record(&self) -> Option<&Rc<Record>> {
        if let K::Rec(r) = &*self.k { Some(r) } else { None }
    }
    pub fn func(&self) -> Option<&Func> {
        if let K::Func(f) = &*self.k { Some(f) } else { None }
    }
    pub fn unqual(&self) -> Ty {
        Ty { k: self.k.clone(), konst: false }
    }

    /// Compatible, ignoring qualifiers.
    pub fn compat(&self, o: &Ty) -> bool {
        match (&*self.k, &*o.k) {
            (K::Void, K::Void) | (K::Bool, K::Bool) => true,
            // Enums are plain integers here, so signedness alone is no conflict for int.
            (K::Int { rank: a, signed: s, .. }, K::Int { rank: b, signed: t, .. }) => a == b && (s == t || *a == 3),
            (K::Float(a), K::Float(b)) => a == b,
            (K::Ptr(a), K::Ptr(b)) => a.compat(b),
            (K::Array(a, n), K::Array(b, m)) => a.compat(b) && (n.is_none() || m.is_none() || n == m),
            (K::Rec(a), K::Rec(b)) => Rc::ptr_eq(a, b),
            (K::Func(a), K::Func(b)) => {
                let same = || a.variadic == b.variadic && a.params.len() == b.params.len() && a.params.iter().zip(&b.params).all(|(x, y)| x.1.compat(&y.1));
                a.ret.compat(&b.ret) && (!a.proto || !b.proto || same())
            }
            _ => false,
        }
    }

    /// The type as a C declaration of `name`, with all typedefs resolved.
    pub fn decl(&self, name: &str) -> String {
        let c = if self.konst { "const " } else { "" };
        let base = |s: &str| if name.is_empty() { format!("{c}{s}") } else { format!("{c}{s} {name}") };
        match &*self.k {
            K::Void => base("void"),
            K::Bool => base("_Bool"),
            K::Int { name, .. } => base(name),
            K::Float(4) => base("float"),
            K::Float(8) => base("double"),
            K::Float(_) => base("long double"),
            K::Rec(r) => base(&r.name),
            K::Ptr(t) => {
                let inner = format!("*{c}{name}");
                if matches!(*t.k, K::Array(..) | K::Func(_)) { t.decl(&format!("({inner})")) } else { t.decl(&inner) }
            }
            K::Array(t, n) => t.decl(&format!("{name}[{}]", n.map_or(String::new(), |n| n.to_string()))),
            K::Func(f) => {
                let mut p: Vec<String> = f.params.iter().map(|(n, t)| t.decl(n.as_deref().unwrap_or(""))).collect();
                if f.variadic {
                    p.push("...".into());
                }
                let p = if p.is_empty() && f.proto { "void".into() } else { p.join(", ") };
                f.ret.decl(&format!("{name}({p})"))
            }
        }
    }
}

impl Record {
    /// Offset, type and bits of a member, looking through anonymous structs and unions.
    /// Also the index of the direct field that contains it.
    pub fn find(&self, name: &str) -> Option<(usize, Field)> {
        let body = self.body.borrow();
        for (i, f) in body.as_ref()?.fields.iter().enumerate() {
            if f.name.as_deref() == Some(name) {
                return Some((i, f.clone()));
            }
            if let (None, Some(r)) = (&f.name, f.ty.record()) {
                if let Some((_, inner)) = r.find(name) {
                    return Some((i, Field { off: f.off + inner.off, ..inner }));
                }
            }
        }
        None
    }

    /// Size, offsets and how values are passed, as text for the model.
    pub fn describe(&self) -> String {
        let body = self.body.borrow();
        let Some(l) = body.as_ref() else { return format!("{}: incomplete", self.name) };
        let mut s = format!("{}: {} bytes, align {}\n", self.name, l.size, l.align);
        l.describe(0, &mut s);
        s
    }
}

impl Layout {
    /// Members of nameless structs and unions are used like the record's own, so they are listed like them.
    fn describe(&self, base: u64, s: &mut String) {
        for f in &self.fields {
            if let (None, K::Rec(r)) = (&f.name, &*f.ty.k) {
                if let Some(inner) = r.body.borrow().as_ref() {
                    inner.describe(base + f.off, s);
                    continue;
                }
            }
            let (off, decl) = (base + f.off, f.ty.decl(f.name.as_deref().unwrap_or("")));
            *s += &match f.bits {
                Some((at, w)) => format!("  offset {off}: {decl} : {w}, bits {at} to {} of the {}-byte unit there\n", at + w - 1, f.ty.size().unwrap_or(0)),
                None if matches!(*f.ty.k, K::Array(..)) => format!("  offset {off}: {decl}  (an array: its value is its address, leaq)\n"),
                None => format!("  offset {off}: {decl}\n"),
            };
        }
    }
}

/// Lay out a struct or union. Fields come with `off` unset and `bits` as (0, width).
pub fn layout(union: bool, mut fields: Vec<Field>, packed: bool, min_align: u64) -> Layout {
    let (mut bit, mut align, mut size) = (0u64, min_align.max(1), 0u64);
    for f in &mut fields {
        let (fs, fa) = (f.ty.size().unwrap_or(0), if packed { 1 } else { f.ty.align() });
        if union {
            bit = 0;
        }
        match f.bits {
            Some((_, 0)) => {
                bit = bit.next_multiple_of(fs * 8);
                continue;
            }
            Some((_, w)) => {
                let unit = fs * 8;
                if bit / unit != (bit + w as u64 - 1) / unit {
                    bit = bit.next_multiple_of(unit);
                }
                f.off = bit / unit * fs;
                f.bits = Some(((bit % unit) as u32, w));
                bit += w as u64;
            }
            None => {
                bit = bit.next_multiple_of(fa * 8);
                f.off = bit / 8;
                bit += fs * 8;
            }
        }
        if f.name.is_some() || f.bits.is_none() {
            align = align.max(fa);
        }
        size = size.max(bit.div_ceil(8));
    }
    fields.retain(|f| !(f.bits.is_some() && f.name.is_none()));
    Layout { size: size.next_multiple_of(align), align, fields }
}

/// Register class of each eightbyte (true: SSE), or None if passed in memory.
pub fn classes(t: &Ty) -> Option<Vec<bool>> {
    fn walk(t: &Ty, off: u64, out: &mut [Option<bool>]) -> bool {
        match &*t.k {
            K::Rec(r) => r.body.borrow().as_ref().is_some_and(|l| l.fields.iter().all(|f| walk(&f.ty, off + f.off, out))),
            K::Array(e, Some(n)) => (0..*n).all(|i| walk(e, off + i * e.size().unwrap_or(0), out)),
            K::Array(_, None) => true,
            K::Float(16) => false,
            _ if off % t.align() != 0 => false,
            _ => {
                let c = &mut out[(off / 8) as usize];
                *c = Some(c.unwrap_or(true) && t.is_float());
                true
            }
        }
    }
    let size = t.size()?;
    if size > 16 {
        return None;
    }
    let mut out = vec![None; size.div_ceil(8) as usize];
    walk(t, 0, &mut out).then(|| out.into_iter().map(|c| c.unwrap_or(true)).collect())
}

/// A register by its 64-bit name, at another width.
pub fn sub_reg(r: &str, size: u64) -> String {
    match (r.strip_prefix(|c: char| c == 'r').unwrap(), size) {
        (_, 8) => format!("%{r}"),
        ("8" | "9", 4) => format!("%{r}d"),
        ("8" | "9", 2) => format!("%{r}w"),
        ("8" | "9", _) => format!("%{r}b"),
        (n, 4) => format!("%e{n}"),
        (n, 2) => format!("%{n}"),
        (n, _) if n.ends_with('i') => format!("%{n}l"),
        (n, _) => format!("%{}l", &n[..1]),
    }
}

/// How a parameter arrives: in registers by their 64-bit names, or at an offset from %rbp.
pub enum Arrival {
    Regs(Vec<String>),
    Stack(u64),
}

pub const INT_REGS: [&str; 6] = ["rdi", "rsi", "rdx", "rcx", "r8", "r9"];

/// Where the arguments and the result of a function travel (System V ABI),
/// as seen by the function itself or by its caller.
pub fn convention(f: &Func, caller: bool) -> (String, Vec<Arrival>) {
    let mut arrivals = vec![];
    let (mut ints, mut sses, mut stack) = (0, 0, if caller { 0u64 } else { 16 });
    let mut out = String::new();
    let ret = match &*f.ret.k {
        K::Void => "nothing".into(),
        K::Float(_) => "in %xmm0".into(),
        K::Rec(_) => match classes(&f.ret) {
            Some(c) => {
                let (mut i, mut s) = (["%rax", "%rdx"].iter(), ["%xmm0", "%xmm1"].iter());
                let parts: Vec<String> = c.iter().enumerate().map(|(n, &sse)| format!("bytes {} to {} in {}", n * 8, n * 8 + 7, if sse { s.next() } else { i.next() }.unwrap())).collect();
                parts.join(", ")
            }
            None => {
                ints = 1;
                if caller { "in memory: pass the address of the space for it in %rdi; the address comes back in %rax" } else { "by copying it to the space whose address is in its slot (see below)" }.into()
            }
        },
        _ => if f.ret.size() == Some(8) { "in %rax" } else { "in %eax" }.into(),
    };
    for (n, (name, t)) in f.params.iter().enumerate() {
        let size = t.size().unwrap_or(8);
        let place = match classes(t) {
            Some(c) if ints + c.iter().filter(|c| !**c).count() <= 6 && sses + c.iter().filter(|c| **c).count() <= 8 => {
                let mut take = |sse: bool| {
                    let n = if sse { &mut sses } else { &mut ints };
                    *n += 1;
                    if sse { format!("xmm{}", *n - 1) } else { INT_REGS[*n - 1].to_string() }
                };
                let regs: Vec<String> = c.iter().map(|&sse| take(sse)).collect();
                let show = |r: &String| if r.starts_with('x') || t.record().is_some() || size == 8 { format!("%{r}") } else { sub_reg(r, 4) };
                let text = format!("in {}", regs.iter().map(show).collect::<Vec<_>>().join(" and "));
                arrivals.push(Arrival::Regs(regs));
                text
            }
            _ => {
                stack = stack.next_multiple_of(8);
                let at = stack;
                stack += size.next_multiple_of(8);
                arrivals.push(Arrival::Stack(at));
                if caller { format!("on the stack, at {at}(%rsp) when the call instruction runs") } else { format!("on the stack, at {at}(%rbp)") }
            }
        };
        out += &format!("  {}: {place}\n", name.as_deref().map_or(format!("argument {}", n + 1), String::from));
    }
    out += &format!("  returns {ret}\n");
    if f.variadic && !caller {
        out += &format!(
            "  va_start sets gp_offset = {}, fp_offset = {}, overflow_arg_area = the address {}(%rbp), reg_save_area = the address of the register save area\n",
            ints * 8,
            48 + sses * 16,
            stack.next_multiple_of(8)
        );
    }
    (out, arrivals)
}

/// The members of a struct or union, down to the innermost: path, offset, bits.
pub fn members(t: &Ty) -> Vec<(String, u64, Option<(u32, u32)>)> {
    if let K::Array(e, Some(1)) = &*t.k {
        return members(e);
    }
    let Some(r) = t.record() else { return vec![] };
    let body = r.body.borrow();
    let mut out = vec![];
    for f in body.iter().flat_map(|l| &l.fields) {
        let path = f.name.as_ref().map_or(String::new(), |n| format!(".{n}"));
        if f.name.is_some() {
            out.push((path.clone(), f.off, f.bits));
        }
        out.extend(members(&f.ty).into_iter().map(|(p, o, b)| (path.clone() + &p, f.off + o, b)));
    }
    out
}
