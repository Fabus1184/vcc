//! x86-64 instruction encoding: integer instructions, SSE2 and x87, no AVX.
use crate::asm::*;
use crate::elf::Res;

pub fn prefix(mn: &str) -> Option<u8> {
    Some(match mn {
        "lock" => 0xf0,
        "rep" | "repe" | "repz" => 0xf3,
        "repne" | "repnz" => 0xf2,
        "notrack" => 0x3e,
        _ => return None,
    })
}

fn cond(s: &str) -> Option<u8> {
    const CC: [&str; 16] = [
        "o", "no", "b c nae", "nb nc ae", "e z", "ne nz", "be na", "a nbe", "s", "ns", "p pe", "np po", "l nge", "ge nl", "le ng", "g nle",
    ];
    CC.iter().position(|n| n.split(' ').any(|x| x == s)).map(|i| i as u8)
}

fn suffix_size(c: char) -> Option<u8> {
    Some(match c {
        'b' => 1,
        'w' => 2,
        'l' => 4,
        'q' => 8,
        _ => return None,
    })
}

const FIXED: &[(&str, &[u8])] = &[
    ("ret", &[0xc3]), ("retq", &[0xc3]), ("leave", &[0xc9]), ("leaveq", &[0xc9]), ("nop", &[0x90]), ("hlt", &[0xf4]),
    ("ud2", &[0x0f, 0x0b]), ("int3", &[0xcc]), ("syscall", &[0x0f, 5]), ("cpuid", &[0x0f, 0xa2]), ("rdtsc", &[0x0f, 0x31]),
    ("endbr64", &[0xf3, 0x0f, 0x1e, 0xfa]), ("pause", &[0xf3, 0x90]), ("mfence", &[0x0f, 0xae, 0xf0]),
    ("lfence", &[0x0f, 0xae, 0xe8]), ("sfence", &[0x0f, 0xae, 0xf8]), ("cld", &[0xfc]), ("std", &[0xfd]),
    ("clc", &[0xf8]), ("stc", &[0xf9]), ("cmc", &[0xf5]), ("sahf", &[0x9e]), ("lahf", &[0x9f]), ("pushfq", &[0x9c]), ("popfq", &[0x9d]),
    ("cltq", &[0x48, 0x98]), ("cdqe", &[0x48, 0x98]), ("cwtl", &[0x98]), ("cwde", &[0x98]), ("cbtw", &[0x66, 0x98]), ("cbw", &[0x66, 0x98]),
    ("cqto", &[0x48, 0x99]), ("cqo", &[0x48, 0x99]), ("cltd", &[0x99]), ("cdq", &[0x99]), ("cwtd", &[0x66, 0x99]), ("cwd", &[0x66, 0x99]),
    ("movsb", &[0xa4]), ("movsw", &[0x66, 0xa5]), ("movsl", &[0xa5]), ("movsd", &[0xa5]), ("movsq", &[0x48, 0xa5]),
    ("cmpsb", &[0xa6]), ("cmpsw", &[0x66, 0xa7]), ("cmpsl", &[0xa7]), ("cmpsq", &[0x48, 0xa7]),
    ("stosb", &[0xaa]), ("stosw", &[0x66, 0xab]), ("stosl", &[0xab]), ("stosq", &[0x48, 0xab]),
    ("lodsb", &[0xac]), ("lodsw", &[0x66, 0xad]), ("lodsl", &[0xad]), ("lodsq", &[0x48, 0xad]),
    ("scasb", &[0xae]), ("scasw", &[0x66, 0xaf]), ("scasl", &[0xaf]), ("scasq", &[0x48, 0xaf]),
];

/// `op xmm/mem, xmm`: name, mandatory prefix (0 for none), opcode after 0f.
const SSE: &[(&str, u8, u8)] = &[
    ("ucomiss", 0, 0x2e), ("ucomisd", 0x66, 0x2e), ("comiss", 0, 0x2f), ("comisd", 0x66, 0x2f),
    ("cvtss2sd", 0xf3, 0x5a), ("cvtsd2ss", 0xf2, 0x5a), ("cvtps2pd", 0, 0x5a), ("cvtpd2ps", 0x66, 0x5a),
    ("cvtdq2pd", 0xf3, 0xe6), ("cvtdq2ps", 0, 0x5b), ("cvttps2dq", 0xf3, 0x5b), ("cvtps2dq", 0x66, 0x5b), ("cvttpd2dq", 0x66, 0xe6), ("cvtpd2dq", 0xf2, 0xe6),
    ("andps", 0, 0x54), ("andpd", 0x66, 0x54), ("andnps", 0, 0x55), ("andnpd", 0x66, 0x55),
    ("orps", 0, 0x56), ("orpd", 0x66, 0x56), ("xorps", 0, 0x57), ("xorpd", 0x66, 0x57),
    ("unpcklps", 0, 0x14), ("unpcklpd", 0x66, 0x14), ("unpckhps", 0, 0x15), ("unpckhpd", 0x66, 0x15),
    ("punpcklbw", 0x66, 0x60), ("punpcklwd", 0x66, 0x61), ("punpckldq", 0x66, 0x62), ("punpcklqdq", 0x66, 0x6c),
    ("punpckhbw", 0x66, 0x68), ("punpckhwd", 0x66, 0x69), ("punpckhdq", 0x66, 0x6a), ("punpckhqdq", 0x66, 0x6d),
    ("packsswb", 0x66, 0x63), ("packssdw", 0x66, 0x6b), ("packuswb", 0x66, 0x67),
    ("pcmpgtb", 0x66, 0x64), ("pcmpgtw", 0x66, 0x65), ("pcmpgtd", 0x66, 0x66), ("pcmpeqb", 0x66, 0x74), ("pcmpeqw", 0x66, 0x75), ("pcmpeqd", 0x66, 0x76),
    ("paddb", 0x66, 0xfc), ("paddw", 0x66, 0xfd), ("paddd", 0x66, 0xfe), ("paddq", 0x66, 0xd4),
    ("psubb", 0x66, 0xf8), ("psubw", 0x66, 0xf9), ("psubd", 0x66, 0xfa), ("psubq", 0x66, 0xfb),
    ("pmullw", 0x66, 0xd5), ("pmulhw", 0x66, 0xe5), ("pmulhuw", 0x66, 0xe4), ("pmuludq", 0x66, 0xf4), ("pmaddwd", 0x66, 0xf5),
    ("pand", 0x66, 0xdb), ("pandn", 0x66, 0xdf), ("por", 0x66, 0xeb), ("pxor", 0x66, 0xef),
    ("pmaxub", 0x66, 0xde), ("pminub", 0x66, 0xda), ("pmaxsw", 0x66, 0xee), ("pminsw", 0x66, 0xea),
    ("pavgb", 0x66, 0xe0), ("pavgw", 0x66, 0xe3), ("psadbw", 0x66, 0xf6), ("sqrtps", 0, 0x51), ("sqrtpd", 0x66, 0x51),
];

/// Moves with a load and a store opcode.
const SSE_MOV: &[(&str, u8, u8, u8)] = &[
    ("movss", 0xf3, 0x10, 0x11), ("movsd", 0xf2, 0x10, 0x11), ("movups", 0, 0x10, 0x11), ("movupd", 0x66, 0x10, 0x11),
    ("movaps", 0, 0x28, 0x29), ("movapd", 0x66, 0x28, 0x29), ("movdqa", 0x66, 0x6f, 0x7f), ("movdqu", 0xf3, 0x6f, 0x7f),
    ("movlps", 0, 0x12, 0x13), ("movlpd", 0x66, 0x12, 0x13), ("movhps", 0, 0x16, 0x17), ("movhpd", 0x66, 0x16, 0x17),
];

/// Shifts: by xmm opcode, by immediate opcode and /digit.
const SSE_SHIFT: &[(&str, u8, u8, u8)] = &[
    ("psllw", 0xf1, 0x71, 6), ("pslld", 0xf2, 0x72, 6), ("psllq", 0xf3, 0x73, 6), ("psrlw", 0xd1, 0x71, 2), ("psrld", 0xd2, 0x72, 2),
    ("psrlq", 0xd3, 0x73, 2), ("psraw", 0xe1, 0x71, 4), ("psrad", 0xe2, 0x72, 4), ("pslldq", 0, 0x73, 7), ("psrldq", 0, 0x73, 3),
];

const ALU: [&str; 8] = ["add", "or", "adc", "sbb", "and", "sub", "xor", "cmp"];
const SHIFT: [&str; 8] = ["rol", "ror", "rcl", "rcr", "shl", "shr", "sal", "sar"];

/// Immediate operand of an instruction, as the bytes that follow the address.
enum Imm<'a> {
    None,
    Byte(i64),
    /// Value and field size; a symbol gets a relocation.
    Wide(&'a Expr, u8, bool),
}

/// The register or opcode extension in the ModRM reg field.
#[derive(Clone, Copy)]
enum Field {
    Ext(u8),
    Reg(Reg),
}

struct Code<'a> {
    pre: u8,
    w: bool,
    op: &'a [u8],
}

/// Emit one instruction with a ModRM byte.
fn modrm(a: &mut Asm, c: Code, reg: Field, rm: &Op, imm: Imm) -> Res<()> {
    let mut out = vec![];
    let mut rex = if c.w { 0x48 } else { 0 };
    let mut high = false;
    let mut byte_reg = |r: &Reg, rex: &mut u8| {
        if r.class == Class::High {
            high = true;
        }
        if r.class == Class::Gp(1) && (4..8).contains(&r.num) {
            *rex |= 0x40;
        }
    };
    let field = match reg {
        Field::Ext(n) => n,
        Field::Reg(r) => {
            byte_reg(&r, &mut rex);
            if r.num > 7 {
                rex |= 0x44;
            }
            r.num & 7
        }
    } << 3;
    match rm {
        Op::Reg(r) => {
            byte_reg(r, &mut rex);
            if r.num > 7 {
                rex |= 0x41;
            }
        }
        Op::Mem(m) => {
            if m.base.is_some_and(|b| b.num > 7) {
                rex |= 0x41;
            }
            if m.index.is_some_and(|b| b.num > 7) {
                rex |= 0x42;
            }
            if let Some(s) = m.seg {
                out.push([0x26, 0x2e, 0x36, 0x3e, 0x64, 0x65][s as usize]);
            }
        }
        Op::Imm(_) => return Err("an immediate cannot be used here".into()),
    }
    if high && rex != 0 {
        return Err("%ah, %bh, %ch and %dh cannot be combined with registers that need a REX prefix".into());
    }
    if c.pre != 0 {
        out.push(c.pre);
    }
    if rex != 0 {
        out.push(rex);
    }
    out.extend(c.op);
    let trail = match imm {
        Imm::None => 0,
        Imm::Byte(_) => 1,
        Imm::Wide(_, n, _) => n,
    };
    match rm {
        Op::Reg(r) => {
            out.push(0xc0 | field | r.num & 7);
            a.bytes(&out);
        }
        Op::Mem(m) => {
            let sib = |i: Option<Reg>, base: u8| (m.scale.trailing_zeros() as u8) << 6 | i.map_or(4, |r| r.num & 7) << 3 | base;
            let k = m.disp.constant();
            let fits = |k: i64| i32::try_from(k).map(|_| ()).map_err(|_| format!("displacement {k} does not fit in 32 bits"));
            if let Some(k) = k {
                fits(k)?;
            }
            match m.base {
                Some(b) if b.class == Class::Rip => {
                    out.push(field | 5);
                    a.bytes(&out);
                    a.fix(&m.disp, FixKind::Pc { trail });
                }
                None => {
                    out.extend([field | 4, sib(m.index, 5)]);
                    a.bytes(&out);
                    a.fix(&m.disp, FixKind::Abs { size: 4, signed: true });
                }
                Some(b) => {
                    let low = b.num & 7;
                    let mode = match k {
                        Some(0) if low != 5 => 0,
                        Some(k) if i8::try_from(k).is_ok() => 0x40,
                        _ => 0x80,
                    };
                    if m.index.is_some() || low == 4 {
                        out.extend([mode | field | 4, sib(m.index, low)]);
                    } else {
                        out.push(mode | field | low);
                    }
                    if mode == 0x40 {
                        out.push(k.unwrap() as u8);
                    }
                    a.bytes(&out);
                    if mode == 0x80 {
                        a.fix(&m.disp, FixKind::Abs { size: 4, signed: true });
                    }
                }
            }
        }
        Op::Imm(_) => unreachable!(),
    }
    put_imm(a, imm);
    Ok(())
}

fn put_imm(a: &mut Asm, imm: Imm) {
    match imm {
        Imm::None => {}
        Imm::Byte(k) => a.bytes(&[k as u8]),
        Imm::Wide(e, n, signed) => match e.constant() {
            Some(k) => a.bytes(&k.to_le_bytes()[..n as usize]),
            None => a.fix(e, FixKind::Abs { size: n, signed }),
        },
    }
}

/// An immediate normalised to the operand size, with range checks. None for symbols.
fn imm_value(e: &Expr, size: u8) -> Res<Option<i64>> {
    let Some(k) = e.constant() else { return Ok(None) };
    let ok = match size {
        1 => (-0x80..=0xff).contains(&k),
        2 => (-0x8000..=0xffff).contains(&k),
        4 => (-0x8000_0000..=0xffff_ffff).contains(&k),
        _ => true,
    };
    if !ok {
        return Err(format!("immediate {k} does not fit in {size} byte(s)"));
    }
    Ok(Some(match size {
        1 => k as i8 as i64,
        2 => k as i16 as i64,
        4 => k as i32 as i64,
        _ => k,
    }))
}

fn pre(size: u8) -> u8 {
    if size == 2 { 0x66 } else { 0 }
}

fn gp_size(o: &Op) -> Option<u8> {
    match o {
        Op::Reg(Reg { class: Class::Gp(n), .. }) => Some(*n),
        Op::Reg(Reg { class: Class::High, .. }) => Some(1),
        _ => None,
    }
}

/// Operand size from the suffix and the general registers, which must agree.
fn size_of(suffix: Option<u8>, ops: &[&Op]) -> Res<u8> {
    let mut size = suffix;
    for o in ops {
        if let Op::Reg(r) = o {
            let n = gp_size(o).ok_or("wrong kind of register for this instruction")?;
            if *size.get_or_insert(n) != n {
                return Err(format!("register {:?} does not match the operand size of {} bytes", r, size.unwrap()));
            }
        }
    }
    size.ok_or_else(|| "no size suffix and no register operand to infer the size from".into())
}

fn xmm(o: &Op) -> Option<Reg> {
    match o {
        Op::Reg(r) if r.class == Class::Xmm => Some(*r),
        _ => None,
    }
}

fn is_mem(o: &Op) -> bool {
    matches!(o, Op::Mem(_))
}

const BAD: &str = "operand combination not supported by this instruction";

/// Try each interpretation of the mnemonic: as written, then with a size suffix.
pub fn encode(a: &mut Asm, mn: &str, ops: &[Op], star: bool) -> Res<()> {
    if star && !(mn.starts_with("jmp") || mn.starts_with("call")) {
        return Err("`*' is only for indirect jmp and call".into());
    }
    if ops.is_empty() {
        if let Some((_, b)) = FIXED.iter().find(|f| f.0 == mn) {
            a.bytes(b);
            return Ok(());
        }
    }
    if let Some(r) = sse(a, mn, ops) {
        return r;
    }
    if let Some(r) = x87(a, mn, ops) {
        return r;
    }
    if let Some(r) = extend(a, mn, ops) {
        return r;
    }
    if let Some(r) = integer(a, mn, None, ops, star) {
        return r;
    }
    if let Some(size) = mn.chars().last().and_then(suffix_size) {
        if let Some(r) = integer(a, &mn[..mn.len() - 1], Some(size), ops, star) {
            return r;
        }
    }
    Err(format!("unknown instruction `{mn}' (this assembler knows integer instructions, SSE2 and x87, not AVX)"))
}

/// x87 without operands: the second byte after d9.
const X87: &[(&str, u8)] = &[
    ("fnop", 0xd0), ("fchs", 0xe0), ("fabs", 0xe1), ("ftst", 0xe4), ("fxam", 0xe5), ("fld1", 0xe8), ("fldl2t", 0xe9), ("fldl2e", 0xea),
    ("fldpi", 0xeb), ("fldlg2", 0xec), ("fldln2", 0xed), ("fldz", 0xee), ("f2xm1", 0xf0), ("fyl2x", 0xf1), ("fptan", 0xf2), ("fpatan", 0xf3),
    ("fxtract", 0xf4), ("fprem1", 0xf5), ("fdecstp", 0xf6), ("fincstp", 0xf7), ("fprem", 0xf8), ("fyl2xp1", 0xf9), ("fsqrt", 0xfa),
    ("fsincos", 0xfb), ("frndint", 0xfc), ("fscale", 0xfd), ("fsin", 0xfe), ("fcos", 0xff),
];

/// x87 with memory: opcode and /digit.
const X87_MEM: &[(&str, u8, u8)] = &[
    ("flds", 0xd9, 0), ("fldl", 0xdd, 0), ("fldt", 0xdb, 5), ("fsts", 0xd9, 2), ("fstl", 0xdd, 2), ("fstps", 0xd9, 3), ("fstpl", 0xdd, 3), ("fstpt", 0xdb, 7),
    ("filds", 0xdf, 0), ("fildl", 0xdb, 0), ("fildq", 0xdf, 5), ("fildll", 0xdf, 5), ("fists", 0xdf, 2), ("fistl", 0xdb, 2),
    ("fistps", 0xdf, 3), ("fistpl", 0xdb, 3), ("fistpq", 0xdf, 7), ("fistpll", 0xdf, 7),
    ("fisttps", 0xdf, 1), ("fisttpl", 0xdb, 1), ("fisttpq", 0xdd, 1), ("fisttpll", 0xdd, 1),
    ("fldcw", 0xd9, 5), ("fnstcw", 0xd9, 7), ("fnstsw", 0xdd, 7),
];

/// x87 with %st(i): the operand comes first, alone, or last.
const X87_REG: &[(&str, u8, u8)] = &[
    ("fld", 0xd9, 0xc0), ("fxch", 0xd9, 0xc8), ("fst", 0xdd, 0xd0), ("fstp", 0xdd, 0xd8), ("ffree", 0xdd, 0xc0),
    ("fucom", 0xdd, 0xe0), ("fucomp", 0xdd, 0xe8), ("fcom", 0xd8, 0xd0), ("fcomp", 0xd8, 0xd8),
    ("fucomi", 0xdb, 0xe8), ("fcomi", 0xdb, 0xf0), ("fucomip", 0xdf, 0xe8), ("fcomip", 0xdf, 0xf0),
    ("fcmovb", 0xda, 0xc0), ("fcmove", 0xda, 0xc8), ("fcmovbe", 0xda, 0xd0), ("fcmovu", 0xda, 0xd8),
    ("fcmovnb", 0xdb, 0xc0), ("fcmovne", 0xdb, 0xc8), ("fcmovnbe", 0xdb, 0xd0), ("fcmovnu", 0xdb, 0xd8),
];

fn x87(a: &mut Asm, mn: &str, ops: &[Op]) -> Option<Res<()>> {
    if !mn.starts_with('f') {
        return None;
    }
    let st = |o: &Op| if let Op::Reg(Reg { class: Class::St, num }) = o { Some(*num) } else { None };
    // fstcw and the like are their fn... with a wait before it.
    let (wait, mn) = match mn {
        "fstcw" => (true, "fnstcw"),
        "fstsw" => (true, "fnstsw"),
        "finit" => (true, "fninit"),
        "fclex" => (true, "fnclex"),
        _ => (false, mn),
    };
    let start: &[u8] = if wait { &[0x9b] } else { &[] };
    let memory = |a: &mut Asm, op: u8, digit: u8, m: &Op| {
        a.bytes(start);
        Some(modrm(a, Code { pre: 0, w: false, op: &[op] }, Field::Ext(digit), m, Imm::None))
    };
    if let [m] = ops {
        if let Some(&(_, op, digit)) = X87_MEM.iter().find(|x| x.0 == mn).filter(|_| is_mem(m)) {
            return memory(a, op, digit, m);
        }
    }
    // Arithmetic. The digits of fsub and fsubr, fdiv and fdivr are swapped when the result is not
    // in %st: AT&T syntax has kept this mistake of an old assembler.
    let (int, name) = match mn.strip_prefix("fi") {
        Some(r) => (true, r),
        None => (false, &mn[1..]),
    };
    let digit = |n: &str| ["add", "mul", "com", "comp", "sub", "subr", "div", "divr"].iter().position(|x| *x == n).map(|i| i as u8);
    if let [m @ Op::Mem(_)] = ops {
        let d = digit(name.get(..name.len().wrapping_sub(1))?)?;
        let op = match (int, name.chars().last()?) {
            (false, 's') => 0xd8,
            (false, 'l') => 0xdc,
            (true, 's') => 0xde,
            (true, 'l') => 0xda,
            _ => return None,
        };
        return memory(a, op, d, m);
    }
    let mut put = |b: &[u8]| {
        a.bytes(start);
        a.bytes(b);
        Some(Ok(()))
    };
    if ops.is_empty() {
        if let Some(&(_, b)) = X87.iter().find(|x| x.0 == mn) {
            return put(&[0xd9, b]);
        }
        match mn {
            "fninit" => return put(&[0xdb, 0xe3]),
            "fnclex" => return put(&[0xdb, 0xe2]),
            "fwait" => return put(&[0x9b]),
            "fucompp" => return put(&[0xda, 0xe9]),
            "fcompp" => return put(&[0xde, 0xd9]),
            _ => {}
        }
    }
    if let ("fnstsw", [Op::Reg(Reg { class: Class::Gp(2), num: 0 })]) = (mn, ops) {
        return put(&[0xdf, 0xe0]);
    }
    if let Some(&(_, op, base)) = X87_REG.iter().find(|x| x.0 == mn) {
        let two = mn.contains("comi") || mn.starts_with("fcmov");
        return match ops {
            [] if !["fld", "fst", "fstp", "ffree"].contains(&mn) && !mn.starts_with("fcmov") => put(&[op, base + 1]),
            [i] if !two || mn.contains("comi") => match st(i) {
                Some(i) => put(&[op, base + i]),
                None => Some(Err(BAD.into())),
            },
            [i, top] if two && st(top) == Some(0) && st(i).is_some() => put(&[op, base + st(i).unwrap()]),
            _ => Some(Err(BAD.into())),
        };
    }
    if int {
        return None;
    }
    let (d, pop) = match digit(name) {
        Some(d) => (d, false),
        None => (digit(name.strip_suffix('p')?)?, true),
    };
    if name.starts_with("com") {
        return None;
    }
    match ops {
        [] if pop => put(&[0xde, 0xc0 + d * 8 + 1]),
        [i] if pop && st(i).is_some() => put(&[0xde, 0xc0 + d * 8 + st(i)?]),
        [i] if st(i).is_some() => put(&[0xd8, 0xc0 + d * 8 + st(i)?]),
        [s, i] if pop && st(s) == Some(0) && st(i).is_some() => put(&[0xde, 0xc0 + d * 8 + st(i)?]),
        [i, s] if !pop && st(s) == Some(0) && st(i).is_some() => put(&[0xd8, 0xc0 + d * 8 + st(i)?]),
        [s, i] if !pop && st(s) == Some(0) && st(i).is_some() => put(&[0xdc, 0xc0 + d * 8 + st(i)?]),
        _ => Some(Err(BAD.into())),
    }
}

/// movz* and movs*, where source and destination sizes differ.
fn extend(a: &mut Asm, mn: &str, ops: &[Op]) -> Option<Res<()>> {
    let (signed, rest) = match (mn.strip_prefix("movz"), mn.strip_prefix("movs")) {
        (Some(r), _) => (false, r),
        (_, Some(r)) => (true, r),
        _ => return None,
    };
    let [src, dst @ Op::Reg(d)] = ops else { return None };
    let sizes: Vec<Option<u8>> = rest.chars().map(suffix_size).collect();
    let (from, to) = match sizes[..] {
        [Some(f), Some(t)] => (f, t),
        [Some(f)] => (f, gp_size(dst)?),
        _ if rest == "x" || rest == "xd" => (gp_size(src).unwrap_or(4), gp_size(dst)?),
        _ => return None,
    };
    Some((|| {
        if gp_size(dst) != Some(to) || !is_mem(src) && gp_size(src) != Some(from) || from >= to {
            return Err(BAD.into());
        }
        let op: &[u8] = match (from, signed) {
            (1, false) => &[0x0f, 0xb6],
            (2, false) => &[0x0f, 0xb7],
            (1, true) => &[0x0f, 0xbe],
            (2, true) => &[0x0f, 0xbf],
            (4, true) => &[0x63],
            _ => return Err("there is no zero extension from 32 bits: a movl to a 32-bit register already does it".into()),
        };
        modrm(a, Code { pre: pre(to), w: to == 8, op }, Field::Reg(*d), src, Imm::None)
    })())
}

fn sse(a: &mut Asm, mn: &str, ops: &[Op]) -> Option<Res<()>> {
    let bad = || Some(Err(BAD.to_string()));
    let code = |pre, op| Code { pre, w: false, op };
    // Arithmetic: one opcode, the ending picks the prefix.
    const ARITH: &[(&str, u8)] = &[("add", 0x58), ("mul", 0x59), ("sub", 0x5c), ("min", 0x5d), ("div", 0x5e), ("max", 0x5f), ("sqrt", 0x51)];
    let ending = |s: &str| match s {
        "ss" => Some(0xf3),
        "sd" => Some(0xf2),
        "ps" => Some(0),
        "pd" => Some(0x66),
        _ => None,
    };
    let simple = SSE.iter().find(|e| e.0 == mn).map(|e| (e.1, e.2)).or_else(|| {
        let (stem, end) = mn.split_at_checked(mn.len().checked_sub(2)?)?;
        Some((ending(end)?, ARITH.iter().find(|x| x.0 == stem)?.1))
    });
    if let Some((p, op)) = simple {
        let [src, dst] = ops else { return bad() };
        let Some(d) = xmm(dst) else { return bad() };
        if !is_mem(src) && xmm(src).is_none() {
            return bad();
        }
        return Some(modrm(a, code(p, &[0x0f, op]), Field::Reg(d), src, Imm::None));
    }
    if let Some(&(_, p, load, store)) = SSE_MOV.iter().find(|e| e.0 == mn) {
        let [src, dst] = ops else { return bad() };
        return match (xmm(src), xmm(dst)) {
            (Some(_), Some(_)) if [0x12, 0x16].contains(&load) => bad(),
            (_, Some(d)) if is_mem(src) || xmm(src).is_some() => Some(modrm(a, code(p, &[0x0f, load]), Field::Reg(d), src, Imm::None)),
            (Some(s), None) if is_mem(dst) => Some(modrm(a, code(p, &[0x0f, store]), Field::Reg(s), dst, Imm::None)),
            _ => bad(),
        };
    }
    if let Some(&(_, by_reg, by_imm, ext)) = SSE_SHIFT.iter().find(|e| e.0 == mn) {
        let [src, dst] = ops else { return bad() };
        let Some(d) = xmm(dst) else { return bad() };
        return match src {
            Op::Imm(e) => match e.constant() {
                Some(k) => Some(modrm(a, code(0x66, &[0x0f, by_imm]), Field::Ext(ext), dst, Imm::Byte(k))),
                None => bad(),
            },
            _ if by_reg != 0 && (is_mem(src) || xmm(src).is_some()) => Some(modrm(a, code(0x66, &[0x0f, by_reg]), Field::Reg(d), src, Imm::None)),
            _ => bad(),
        };
    }
    // Two operands plus an immediate byte.
    let shuffle: Option<(u8, &[u8])> = match mn {
        "pshufd" => Some((0x66, &[0x0f, 0x70])),
        "pshuflw" => Some((0xf2, &[0x0f, 0x70])),
        "pshufhw" => Some((0xf3, &[0x0f, 0x70])),
        "shufps" => Some((0, &[0x0f, 0xc6])),
        "shufpd" => Some((0x66, &[0x0f, 0xc6])),
        "cmpss" => Some((0xf3, &[0x0f, 0xc2])),
        "cmpsd" => Some((0xf2, &[0x0f, 0xc2])),
        "cmpps" => Some((0, &[0x0f, 0xc2])),
        "cmppd" => Some((0x66, &[0x0f, 0xc2])),
        "roundss" => Some((0x66, &[0x0f, 0x3a, 0x0a])),
        "roundsd" => Some((0x66, &[0x0f, 0x3a, 0x0b])),
        _ => None,
    };
    if let Some((p, op)) = shuffle {
        let [Op::Imm(e), src, dst] = ops else { return bad() };
        let (Some(k), Some(d)) = (e.constant(), xmm(dst)) else { return bad() };
        if !is_mem(src) && xmm(src).is_none() {
            return bad();
        }
        return Some(modrm(a, code(p, op), Field::Reg(d), src, Imm::Byte(k)));
    }
    if let Some((pred, end)) = mn.strip_prefix("cmp").and_then(|r| r.split_at_checked(r.len().checked_sub(2)?)) {
        let k = ["eq", "lt", "le", "unord", "neq", "nlt", "nle", "ord"].iter().position(|&p| p == pred);
        if let (Some(k), Some(p), [src, dst]) = (k, ending(end), ops) {
            let Some(d) = xmm(dst) else { return bad() };
            return Some(modrm(a, code(p, &[0x0f, 0xc2]), Field::Reg(d), src, Imm::Byte(k as i64)));
        }
    }
    match (mn, ops) {
        ("movhlps" | "movlhps", [src, dst]) => {
            let (Some(_), Some(d)) = (xmm(src), xmm(dst)) else { return bad() };
            Some(modrm(a, code(0, &[0x0f, if mn == "movhlps" { 0x12 } else { 0x16 }]), Field::Reg(d), src, Imm::None))
        }
        ("movmskps" | "movmskpd" | "pmovmskb", [src, Op::Reg(d)]) if xmm(src).is_some() => {
            let (p, op) = match mn {
                "movmskps" => (0, 0x50),
                "movmskpd" => (0x66, 0x50),
                _ => (0x66, 0xd7),
            };
            Some(modrm(a, code(p, &[0x0f, op]), Field::Reg(*d), src, Imm::None))
        }
        ("movd" | "movq", [src, dst]) => {
            let wide = |o: &Op| gp_size(o) == Some(8) || mn == "movq";
            match (xmm(src), xmm(dst)) {
                (None, None) => None,
                (_, Some(d)) if mn == "movq" && (is_mem(src) || xmm(src).is_some()) => Some(modrm(a, code(0xf3, &[0x0f, 0x7e]), Field::Reg(d), src, Imm::None)),
                (Some(s), _) if mn == "movq" && is_mem(dst) => Some(modrm(a, code(0x66, &[0x0f, 0xd6]), Field::Reg(s), dst, Imm::None)),
                (None, Some(d)) if is_mem(src) || matches!(gp_size(src), Some(4 | 8)) && !(mn == "movq" && gp_size(src) == Some(4)) => {
                    Some(modrm(a, Code { pre: 0x66, w: wide(src), op: &[0x0f, 0x6e] }, Field::Reg(d), src, Imm::None))
                }
                (Some(s), None) if is_mem(dst) || matches!(gp_size(dst), Some(4 | 8)) && !(mn == "movq" && gp_size(dst) == Some(4)) => {
                    Some(modrm(a, Code { pre: 0x66, w: wide(dst), op: &[0x0f, 0x7e] }, Field::Reg(s), dst, Imm::None))
                }
                _ => bad(),
            }
        }
        _ if mn.starts_with("cvt") => {
            let (stem, suffix) = match mn.strip_suffix(['l', 'q']) {
                Some(s) => (s, mn.chars().last().and_then(suffix_size)),
                None => (mn, None),
            };
            let (p, op) = match stem {
                "cvtsi2sd" => (0xf2, 0x2a),
                "cvtsi2ss" => (0xf3, 0x2a),
                "cvttsd2si" => (0xf2, 0x2c),
                "cvttss2si" => (0xf3, 0x2c),
                "cvtsd2si" => (0xf2, 0x2d),
                "cvtss2si" => (0xf3, 0x2d),
                _ => return None,
            };
            let [src, dst @ Op::Reg(d)] = ops else { return bad() };
            let int = if op == 0x2a { src } else { dst };
            let size = gp_size(int).or(suffix).unwrap_or(4);
            let other_ok = if op == 0x2a { xmm(dst).is_some() } else { is_mem(src) || xmm(src).is_some() };
            if !other_ok || size < 4 || suffix.is_some_and(|s| s != size) || !is_mem(int) && gp_size(int).is_none() {
                return bad();
            }
            Some(modrm(a, Code { pre: p, w: size == 8, op: &[0x0f, op] }, Field::Reg(*d), src, Imm::None))
        }
        _ => None,
    }
}

fn integer(a: &mut Asm, mn: &str, suffix: Option<u8>, ops: &[Op], star: bool) -> Option<Res<()>> {
    let refs: Vec<&Op> = ops.iter().collect();
    let done = |r: Res<()>| Some(r);
    let bad = || Some(Err(BAD.to_string()));
    let sized = |size: u8, op: u8| (Code { pre: pre(size), w: size == 8, op: &[] }, [if size == 1 { op } else { op + 1 }]);
    macro_rules! size {
        ($($o:expr),*) => { match size_of(suffix, &[$($o),*]) { Ok(s) => s, Err(e) => return Some(Err(e)) } };
    }
    macro_rules! imm {
        ($e:expr, $s:expr) => { match imm_value($e, $s) { Ok(v) => v, Err(e) => return Some(Err(e)) } };
    }
    macro_rules! emit {
        ($size:expr, $op:expr, $reg:expr, $rm:expr, $imm:expr) => { done(modrm(a, Code { pre: pre($size), w: $size == 8, op: $op }, $reg, $rm, $imm)) };
    }
    // 64-bit operations take a sign-extended 32-bit immediate.
    let field = |s: u8| s.min(4);
    let fits32 = |s: u8, k: Option<i64>| s < 8 || k.is_none_or(|k| i32::try_from(k).is_ok());
    const TOO_WIDE: &str = "immediate does not fit in 32 bits; load it into a register with movabsq first";

    if let Some(n) = ALU.iter().position(|&x| x == mn) {
        let n = n as u8;
        let [src, dst] = ops else { return bad() };
        let s = size!(src, dst);
        let base = n << 3 | (s != 1) as u8;
        return match (src, dst) {
            (Op::Imm(e), _) => {
                let k = imm!(e, s);
                if !fits32(s, k) {
                    return Some(Err(TOO_WIDE.into()));
                }
                match k.filter(|&k| i8::try_from(k).is_ok() && s != 1) {
                    Some(k) => emit!(s, &[0x83], Field::Ext(n), dst, Imm::Byte(k)),
                    None if matches!(dst, Op::Reg(r) if r.num == 0 && r.class != Class::High) => {
                        if s == 2 {
                            a.bytes(&[0x66]);
                        }
                        if s == 8 {
                            a.bytes(&[0x48]);
                        }
                        a.bytes(&[base | 4]);
                        put_imm(a, Imm::Wide(e, field(s), s == 8));
                        Some(Ok(()))
                    }
                    None => emit!(s, &[0x80 | (s != 1) as u8], Field::Ext(n), dst, Imm::Wide(e, field(s), s == 8)),
                }
            }
            (Op::Reg(r), _) if !matches!(dst, Op::Imm(_)) => emit!(s, &[base], Field::Reg(*r), dst, Imm::None),
            (Op::Mem(_), Op::Reg(r)) => emit!(s, &[base | 2], Field::Reg(*r), src, Imm::None),
            _ => bad(),
        };
    }
    if let Some(n) = SHIFT.iter().position(|&x| x == mn) {
        let ext = if n == 6 { 4 } else { n as u8 };
        let (count, dst) = match ops {
            [dst] => (None, dst),
            [c, dst] => (Some(c), dst),
            _ => return bad(),
        };
        let s = size!(dst);
        let (_, [op]) = sized(s, 0xd0);
        return match count {
            None => emit!(s, &[op], Field::Ext(ext), dst, Imm::None),
            Some(Op::Reg(Reg { class: Class::Gp(1), num: 1 })) => emit!(s, &[op | 2], Field::Ext(ext), dst, Imm::None),
            Some(Op::Imm(e)) => match e.constant() {
                Some(1) => emit!(s, &[op], Field::Ext(ext), dst, Imm::None),
                Some(k) if (-128..256).contains(&k) => emit!(s, &[op & 0x0f | 0xc0], Field::Ext(ext), dst, Imm::Byte(k)),
                _ => bad(),
            },
            _ => Some(Err("shift counts must be an immediate or %cl".into())),
        };
    }
    if let Some((ext, op)) = Some(match mn {
        "inc" => (0, 0xfe),
        "dec" => (1, 0xfe),
        "not" => (2, 0xf6),
        "neg" => (3, 0xf6),
        "mul" => (4, 0xf6),
        "imul" if ops.len() == 1 => (5, 0xf6),
        "div" => (6, 0xf6),
        "idiv" => (7, 0xf6),
        _ => (9, 0),
    })
    .filter(|x| x.1 != 0)
    {
        let [dst] = ops else { return bad() };
        let s = size!(dst);
        let (_, op) = sized(s, op);
        return emit!(s, &op, Field::Ext(ext), dst, Imm::None);
    }
    if let Some(c) = mn.strip_prefix("cmov").and_then(cond) {
        let [src, Op::Reg(d)] = ops else { return bad() };
        let s = size!(src, &ops[1]);
        return if s == 1 { bad() } else { emit!(s, &[0x0f, 0x40 | c], Field::Reg(*d), src, Imm::None) };
    }
    if let Some(c) = mn.strip_prefix("set").and_then(cond) {
        let [dst] = ops else { return bad() };
        return match gp_size(dst) {
            None if !is_mem(dst) => bad(),
            Some(2..) => Some(Err("setcc needs an 8-bit register or memory".into())),
            _ => emit!(1, &[0x0f, 0x90 | c], Field::Ext(0), dst, Imm::None),
        };
    }
    if suffix.is_none() || mn == "jmp" || mn == "call" {
        let direct = |m: &Mem| m.base.is_none() && m.index.is_none() && m.seg.is_none();
        let jcc = mn.strip_prefix('j').and_then(cond);
        if mn == "jmp" || mn == "call" || jcc.is_some() {
            return match ops {
                [t] if star => {
                    if jcc.is_some() || !is_mem(t) && gp_size(t) != Some(8) {
                        return bad();
                    }
                    emit!(4, &[0xff], Field::Ext(if mn == "call" { 2 } else { 4 }), t, Imm::None)
                }
                [Op::Mem(m)] if direct(m) => {
                    if mn == "call" {
                        a.bytes(&[0xe8]);
                        a.fix(&m.disp, FixKind::Plt);
                    } else {
                        a.jump(jcc, m.disp.clone());
                    }
                    Some(Ok(()))
                }
                _ => Some(Err("the target must be a label, or `*' and a register or memory operand".into())),
            };
        }
    }
    // One operand size for all operands from here on.
    match (mn, ops) {
        ("mov", [Op::Imm(e), dst]) => {
            let s = size!(dst);
            let k = imm!(e, s);
            match dst {
                Op::Reg(r) if s == 8 && fits32(8, k) => {
                    let _ = r;
                    emit!(8, &[0xc7], Field::Ext(0), dst, Imm::Wide(e, 4, true))
                }
                Op::Reg(r) => {
                    let mut out = vec![];
                    if s == 2 {
                        out.push(0x66);
                    }
                    let rex = if s == 8 { 0x48 } else { 0 } | if r.num > 7 { 0x41 } else { 0 } | if s == 1 && r.class != Class::High && (4..8).contains(&r.num) { 0x40 } else { 0 };
                    if rex != 0 {
                        out.push(rex);
                    }
                    out.push(if s == 1 { 0xb0 } else { 0xb8 } | r.num & 7);
                    a.bytes(&out);
                    put_imm(a, Imm::Wide(e, s, false));
                    Some(Ok(()))
                }
                _ if !fits32(s, k) => Some(Err(TOO_WIDE.into())),
                _ => {
                    let (_, op) = sized(s, 0xc6);
                    emit!(s, &op, Field::Ext(0), dst, Imm::Wide(e, field(s), s == 8))
                }
            }
        }
        ("movabs", [Op::Imm(e), Op::Reg(r)]) if gp_size(&ops[1]) == Some(8) => {
            a.bytes(&[if r.num > 7 { 0x49 } else { 0x48 }, 0xb8 | r.num & 7]);
            put_imm(a, Imm::Wide(e, 8, false));
            Some(Ok(()))
        }
        ("mov", [Op::Reg(r), dst]) if !matches!(dst, Op::Imm(_)) => {
            let s = size!(&ops[0], dst);
            let (_, op) = sized(s, 0x88);
            emit!(s, &op, Field::Reg(*r), dst, Imm::None)
        }
        ("mov", [src @ Op::Mem(_), Op::Reg(r)]) => {
            let s = size!(&ops[1]);
            let (_, op) = sized(s, 0x8a);
            emit!(s, &op, Field::Reg(*r), src, Imm::None)
        }
        ("mov", [Op::Mem(_), Op::Mem(_)]) => Some(Err("mov cannot have two memory operands".into())),
        ("lea", [src @ Op::Mem(_), Op::Reg(r)]) => {
            let s = size!(&ops[1]);
            if s == 1 { bad() } else { emit!(s, &[0x8d], Field::Reg(*r), src, Imm::None) }
        }
        ("test", [Op::Imm(e), dst]) => {
            let s = size!(dst);
            let k = imm!(e, s);
            if !fits32(s, k) {
                return Some(Err(TOO_WIDE.into()));
            }
            if matches!(dst, Op::Reg(r) if r.num == 0 && r.class != Class::High) {
                match s {
                    2 => a.bytes(&[0x66]),
                    8 => a.bytes(&[0x48]),
                    _ => {}
                }
                a.bytes(&[if s == 1 { 0xa8 } else { 0xa9 }]);
                put_imm(a, Imm::Wide(e, field(s), s == 8));
                return Some(Ok(()));
            }
            let (_, op) = sized(s, 0xf6);
            emit!(s, &op, Field::Ext(0), dst, Imm::Wide(e, field(s), s == 8))
        }
        ("test" | "xchg", [x, y]) if !matches!((x, y), (Op::Mem(_), Op::Mem(_)) | (_, Op::Imm(_))) => {
            let s = size!(x, y);
            if let (true, Op::Reg(r), Op::Reg(q)) = (mn == "xchg" && s > 1, x, y) {
                if (r.num == 0) != (q.num == 0) {
                    let o = if r.num == 0 { q } else { r };
                    let rex = if s == 8 { 0x48 } else { 0 } | if o.num > 7 { 0x41 } else { 0 };
                    let b: Vec<u8> = [pre(s), rex, 0x90 | o.num & 7].into_iter().filter(|&b| b != 0).collect();
                    a.bytes(&b);
                    return Some(Ok(()));
                }
            }
            let (_, op) = sized(s, if mn == "test" { 0x84 } else { 0x86 });
            let (r, rm) = if let Op::Reg(r) = x { (r, y) } else if let Op::Reg(r) = y { (r, x) } else { return bad() };
            emit!(s, &op, Field::Reg(*r), rm, Imm::None)
        }
        ("imul", [src, Op::Reg(d)]) if !matches!(src, Op::Imm(_)) => {
            let s = size!(src, &ops[1]);
            if s == 1 { bad() } else { emit!(s, &[0x0f, 0xaf], Field::Reg(*d), src, Imm::None) }
        }
        ("imul", [Op::Imm(e), .., Op::Reg(d)]) if ops.len() <= 3 => {
            let src = &ops[ops.len() - 2];
            let src = if ops.len() == 2 { &ops[1] } else { src };
            let s = size!(src, &ops[ops.len() - 1]);
            let k = imm!(e, s);
            if s == 1 || !fits32(s, k) {
                return bad();
            }
            match k.filter(|&k| i8::try_from(k).is_ok()) {
                Some(k) => emit!(s, &[0x6b], Field::Reg(*d), src, Imm::Byte(k)),
                None => emit!(s, &[0x69], Field::Reg(*d), src, Imm::Wide(e, field(s), s == 8)),
            }
        }
        ("push", [Op::Imm(e)]) => {
            match imm!(e, 8) {
                Some(k) if i8::try_from(k).is_ok() => a.bytes(&[0x6a, k as u8]),
                k if fits32(8, k) => {
                    a.bytes(&[0x68]);
                    put_imm(a, Imm::Wide(e, 4, true));
                }
                _ => return Some(Err(TOO_WIDE.into())),
            }
            Some(Ok(()))
        }
        ("push" | "pop", [o]) => {
            if suffix.unwrap_or(8) != 8 || !is_mem(o) && gp_size(o) != Some(8) {
                return Some(Err(format!("{mn} needs a 64-bit operand")));
            }
            match o {
                Op::Reg(r) => {
                    if r.num > 7 {
                        a.bytes(&[0x41]);
                    }
                    a.bytes(&[if mn == "push" { 0x50 } else { 0x58 } | r.num & 7]);
                    Some(Ok(()))
                }
                _ if mn == "push" => emit!(4, &[0xff], Field::Ext(6), o, Imm::None),
                _ => emit!(4, &[0x8f], Field::Ext(0), o, Imm::None),
            }
        }
        ("nop", [o]) => {
            let s = size!(o);
            emit!(s, &[0x0f, 0x1f], Field::Ext(0), o, Imm::None)
        }
        ("ret", [Op::Imm(e)]) => {
            a.bytes(&[0xc2]);
            put_imm(a, Imm::Wide(e, 2, false));
            Some(Ok(()))
        }
        ("int", [Op::Imm(e)]) => match e.constant() {
            Some(3) => {
                a.bytes(&[0xcc]);
                Some(Ok(()))
            }
            Some(k) if (0..256).contains(&k) => {
                a.bytes(&[0xcd, k as u8]);
                Some(Ok(()))
            }
            _ => bad(),
        },
        ("bswap", [Op::Reg(r)]) => {
            let s = size!(&ops[0]);
            if s < 4 {
                return bad();
            }
            let rex = if s == 8 { 0x48 } else { 0 } | if r.num > 7 { 0x41 } else { 0 };
            if rex != 0 {
                a.bytes(&[rex]);
            }
            a.bytes(&[0x0f, 0xc8 | r.num & 7]);
            Some(Ok(()))
        }
        ("bsf" | "bsr" | "tzcnt" | "lzcnt" | "popcnt", [src, Op::Reg(d)]) => {
            let s = size!(src, &ops[1]);
            if s == 1 {
                return bad();
            }
            let op = match mn {
                "bsf" | "tzcnt" => 0xbc,
                "bsr" | "lzcnt" => 0xbd,
                _ => 0xb8,
            };
            if !mn.starts_with("bs") {
                if s == 2 {
                    a.bytes(&[0x66]);
                }
                return done(modrm(a, Code { pre: 0xf3, w: s == 8, op: &[0x0f, op] }, Field::Reg(*d), src, Imm::None));
            }
            emit!(s, &[0x0f, op], Field::Reg(*d), src, Imm::None)
        }
        ("bt" | "bts" | "btr" | "btc", [src, dst]) => {
            let n = ["bt", "bts", "btr", "btc"].iter().position(|&x| x == mn).unwrap() as u8;
            let s = size!(src, dst);
            match src {
                _ if s == 1 => bad(),
                Op::Imm(e) => match e.constant() {
                    Some(k) => emit!(s, &[0x0f, 0xba], Field::Ext(4 + n), dst, Imm::Byte(k)),
                    None => bad(),
                },
                Op::Reg(r) => emit!(s, &[0x0f, 0xa3 | n << 3], Field::Reg(*r), dst, Imm::None),
                _ => bad(),
            }
        }
        ("shld" | "shrd", [c, Op::Reg(r), dst]) => {
            let s = size!(&ops[1], dst);
            let op = if mn == "shld" { 0xa4 } else { 0xac };
            match c {
                _ if s == 1 => bad(),
                Op::Imm(e) => match e.constant() {
                    Some(k) => emit!(s, &[0x0f, op], Field::Reg(*r), dst, Imm::Byte(k)),
                    None => bad(),
                },
                Op::Reg(Reg { class: Class::Gp(1), num: 1 }) => emit!(s, &[0x0f, op + 1], Field::Reg(*r), dst, Imm::None),
                _ => bad(),
            }
        }
        ("cmpxchg" | "xadd", [Op::Reg(r), dst]) if !matches!(dst, Op::Imm(_)) => {
            let s = size!(refs[0], dst);
            let (_, [op]) = sized(s, if mn == "xadd" { 0xc0 } else { 0xb0 });
            emit!(s, &[0x0f, op], Field::Reg(*r), dst, Imm::None)
        }
        ("mov" | "movabs" | "lea" | "test" | "xchg" | "imul" | "push" | "pop" | "bswap" | "cmpxchg" | "xadd" | "bt" | "bts" | "btr" | "btc" | "shld" | "shrd", _) => bad(),
        _ => None,
    }
}
