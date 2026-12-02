//! A wave64 compute program run instruction by instruction, as the console's ISA says: a
//! reference for the forms `emit` gives such programs on hosts of 32-lane waves. It knows the
//! instructions of the decal heap's defragmenter and refuses any other.
//!
//! The waves of the group take turns of random length (`seed`); lanes of one instruction go in
//! lane order. Buffers are numbered by the 32-byte table entry their descriptor is loaded from.

use crate::gfx10::{self, Fields, NULL, Operand};

pub(super) struct Buffer {
    pub dwords: Vec<u32>,
    /// Bytes an index counts.
    pub stride: usize,
}

#[derive(PartialEq, Clone, Copy)]
enum State {
    Runs,
    Waits,
    Ended,
}

struct Wave {
    s: [u32; 256],
    v: Vec<[u32; 64]>,
    scc: bool,
    pc: usize,
    state: State,
}

const EXEC: usize = 126;

impl Wave {
    fn s64(&self, c: usize) -> u64 {
        u64::from(self.s[c]) | u64::from(self.s[c + 1]) << 32
    }
    fn set64(&mut self, c: usize, x: u64) {
        (self.s[c], self.s[c + 1]) = (x as u32, (x >> 32) as u32);
    }
    fn exec(&self) -> u64 {
        self.s64(EXEC)
    }
    fn scalar(&self, op: &Operand) -> u32 {
        match *op {
            Operand::Scalar { code: NULL, .. } => 0,
            Operand::Scalar { code, .. } => self.s[usize::from(code)],
            Operand::Const(c @ 128..=192) => u32::from(c) - 128,
            Operand::Const(c @ 193..=208) => (192 - i32::from(c)) as u32,
            Operand::Literal(x) => x,
            ref o => panic!("scalar operand {o:?}"),
        }
    }
    fn wide(&self, op: &Operand) -> u64 {
        match *op {
            Operand::Scalar { code, .. } => self.s64(usize::from(code)),
            ref o => self.scalar(o) as i32 as i64 as u64,
        }
    }
    fn lane(&self, op: &Operand, lane: usize) -> u32 {
        match *op {
            Operand::Vector { reg, .. } => self.v[usize::from(reg)][lane],
            ref o => self.scalar(o),
        }
    }
}

fn code(op: &Option<Operand>) -> usize {
    match op {
        Some(Operand::Scalar { code, .. }) => usize::from(*code),
        o => panic!("scalar result {o:?}"),
    }
}

fn vreg(op: &Operand) -> usize {
    match op {
        Operand::Vector { reg, .. } => usize::from(*reg),
        o => panic!("vector operand {o:?}"),
    }
}

/// Runs one group of `threads` (along x). `user`: (SGPR, value) at the entry. Returns the
/// number of instructions run; panics past `most`.
pub(super) fn run(
    program: &[u8],
    threads: usize,
    lds_dwords: usize,
    user: &[(usize, u32)],
    buffers: &mut [Buffer],
    mut seed: u64,
    most: usize,
) -> usize {
    let list = gfx10::decode(program).expect("decode");
    let decoded: Vec<Fields> = list.iter().map(|i| i.fields(true)).collect();
    let at = |offset: i64| list.iter().position(|i| i.offset as i64 == offset).expect("branch target");
    let mut lds = vec![0xDEAD_0000u32; lds_dwords];
    let mut waves: Vec<Wave> = (0..threads.div_ceil(64))
        .map(|w| {
            let mut wave = Wave { s: [0; 256], v: vec![[0xBAD0_0000; 64]; 256], scc: false, pc: 0, state: State::Runs };
            for &(r, x) in user {
                wave.s[r] = x;
            }
            for l in 0..64 {
                wave.v[0][l] = (64 * w + l) as u32;
            }
            wave.set64(EXEC, !0);
            wave
        })
        .collect();
    let mut steps = 0;
    while waves.iter().any(|w| w.state != State::Ended) {
        if waves.iter().all(|w| w.state != State::Runs) {
            waves.iter_mut().filter(|w| w.state == State::Waits).for_each(|w| w.state = State::Runs);
        }
        for w in &mut waves {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            for _ in 0..1 + seed % 40 {
                if w.state != State::Runs {
                    break;
                }
                steps += 1;
                assert!(steps < most, "the program does not end");
                step(w, &list, &decoded, &at, &mut lds, buffers);
            }
        }
    }
    steps
}

fn step(
    w: &mut Wave,
    list: &[gfx10::Instruction],
    decoded: &[Fields],
    at: &dyn Fn(i64) -> usize,
    lds: &mut [u32],
    buffers: &mut [Buffer],
) {
    let (inst, fields) = (&list[w.pc], &decoded[w.pc]);
    let name = inst.name().unwrap_or("?");
    w.pc += 1;
    let exec = w.exec();
    let on = |l: usize| exec >> l & 1 != 0;
    if name.starts_with("s_waitcnt") || name.starts_with("s_nop") || name == "s_inst_prefetch" {
        return; // every access is done when its instruction is
    }
    match fields {
        Fields::Sopp { imm } => {
            let take = match name {
                "s_barrier" => return w.state = State::Waits,
                "s_endpgm" => return w.state = State::Ended,
                "s_branch" => true,
                "s_cbranch_scc0" => !w.scc,
                "s_cbranch_scc1" => w.scc,
                "s_cbranch_vccz" => w.s64(106) == 0,
                "s_cbranch_vccnz" => w.s64(106) != 0,
                "s_cbranch_execz" => exec == 0,
                "s_cbranch_execnz" => exec != 0,
                _ => panic!("{name}"),
            };
            if take {
                w.pc = at(inst.offset as i64 + 4 + 4 * i64::from(*imm as i16));
            }
        }
        Fields::Sop { dst, src, .. } if name.ends_with("_b64") && name != "s_bcnt1_i32_b64" => {
            let a = w.wide(&src[0]);
            let b = src.get(1).map(|b| w.wide(b));
            let d = code(dst);
            let x = match (name, b) {
                ("s_mov_b64", _) => return w.set64(d, a),
                ("s_and_b64", Some(b)) => a & b,
                ("s_or_b64", Some(b)) => a | b,
                ("s_xor_b64", Some(b)) => a ^ b,
                ("s_andn2_b64", Some(b)) => a & !b,
                ("s_and_saveexec_b64", _) => {
                    w.set64(d, exec);
                    w.set64(EXEC, a & exec);
                    w.scc = a & exec != 0;
                    return;
                }
                _ => panic!("{name}"),
            };
            w.set64(d, x);
            w.scc = x != 0;
        }
        Fields::Sop { dst, src, .. } => {
            if name == "s_bcnt1_i32_b64" {
                let n = w.wide(&src[0]).count_ones();
                w.s[code(dst)] = n;
                w.scc = n != 0;
                return;
            }
            let a = w.scalar(&src[0]);
            let b = src.get(1).map_or(0, |b| w.scalar(b));
            let (x, scc) = match name {
                "s_mov_b32" => (a, w.scc),
                "s_and_b32" => (a & b, a & b != 0),
                "s_lshl_b32" => (a << (b & 31), a << (b & 31) != 0),
                "s_add_i32" => (a.wrapping_add(b), (a as i32).checked_add(b as i32).is_none()),
                "s_cmp_eq_u32" => return w.scc = a == b,
                _ => panic!("{name}"),
            };
            w.s[code(dst)] = x;
            w.scc = scc;
        }
        Fields::Smem { data, base, offset, .. } => {
            let d = code(data);
            if name.starts_with("s_load_dword") {
                // a descriptor of the table: which entry it is
                assert_eq!(name, "s_load_dwordx4");
                assert_eq!(offset % 32, 0);
                w.s[d] = 0x4000_0000 | (*offset as u32 / 32);
                (1..4).for_each(|i| w.s[d + i] = 0);
            } else {
                let n = if name.ends_with("x4") { 4 } else { 1 };
                let buffer = &buffers[(w.scalar(base) & 0xFF) as usize];
                for i in 0..n {
                    w.s[d + i] = buffer.dwords.get(*offset as usize / 4 + i).copied().unwrap_or(0);
                }
            }
        }
        Fields::Valu(v) => {
            assert!(v.neg == 0 && v.abs == 0 && v.sdwa.is_none() && v.dpp.is_none(), "{name} modifiers");
            let src = &v.src;
            if name == "v_nop" {
                return;
            }
            if name == "v_readfirstlane_b32" {
                let l = if exec == 0 { 0 } else { exec.trailing_zeros() as usize };
                w.s[code(&v.dst)] = w.lane(&src[0], l);
                return;
            }
            if name == "v_readlane_b32" {
                w.s[code(&v.dst)] = w.lane(&src[0], (w.scalar(&src[1]) & 63) as usize);
                return;
            }
            if let Some(rest) = name.strip_prefix("v_cmp") {
                let (x, kind) = match rest.strip_prefix("x_") {
                    Some(k) => (true, k),
                    None => (false, &rest[1..]),
                };
                let mut m = 0u64;
                for l in (0..64).filter(|&l| on(l)) {
                    let (a, b) = (w.lane(&src[0], l), w.lane(&src[1], l));
                    let (i, j) = (a as i32, b as i32);
                    let yes = match kind {
                        "eq_u32" => a == b,
                        "ne_u32" => a != b,
                        "lt_u32" => a < b,
                        "gt_u32" => a > b,
                        "ge_u32" => a >= b,
                        "lt_i32" => i < j,
                        "gt_i32" => i > j,
                        _ => panic!("{name}"),
                    };
                    m |= u64::from(yes) << l;
                }
                let d = if x { EXEC } else { code(&v.dst) };
                return w.set64(d, m);
            }
            let d = vreg(v.dst.as_ref().expect("result"));
            let mask = (name == "v_cndmask_b32").then(|| w.wide(&src[2]));
            let mut out = w.v[d];
            for l in (0..64).filter(|&l| on(l)) {
                let a = w.lane(&src[0], l);
                let b = src.get(1).map_or(0, |b| w.lane(b, l));
                let c = src.get(2).filter(|_| mask.is_none()).map_or(0, |c| w.lane(c, l));
                out[l] = match name {
                    "v_mov_b32" => a,
                    "v_not_b32" => !a,
                    "v_add_nc_u32" => a.wrapping_add(b),
                    "v_sub_nc_u32" => a.wrapping_sub(b),
                    "v_subrev_nc_u32" => b.wrapping_sub(a),
                    "v_lshlrev_b32" => b << (a & 31),
                    "v_ashrrev_i32" => (b as i32 >> (a & 31)) as u32,
                    "v_and_b32" => a & b,
                    "v_min_u32" => a.min(b),
                    "v_or3_b32" => a | b | c,
                    "v_add3_u32" => a.wrapping_add(b).wrapping_add(c),
                    "v_cndmask_b32" => {
                        if mask.unwrap_or(0) >> l & 1 != 0 { b } else { a }
                    }
                    "v_mbcnt_lo_u32_b32" => {
                        let m = if l < 32 { (1u32 << l) - 1 } else { !0 };
                        (a & m).count_ones() + b
                    }
                    "v_mbcnt_hi_u32_b32" => {
                        let m = if l < 32 { 0 } else { ((1u64 << (l - 32)) - 1) as u32 };
                        (a & m).count_ones() + b
                    }
                    _ => panic!("{name}"),
                };
            }
            w.v[d] = out;
        }
        Fields::Ds { dst, addr, data, offset0, offset1, .. } => {
            let addr = addr.as_ref().expect("address");
            let (o0, o1) = (usize::from(*offset0), usize::from(*offset1));
            let one = o0 | o1 << 8;
            let pair = |scale: usize| [o0 * scale, o1 * scale];
            let mut lane_of = |f: &mut dyn FnMut(&mut Wave, usize, usize, &mut [u32])| {
                for l in (0..64).filter(|&l| on(l)) {
                    let a = w.lane(addr, l) as usize;
                    f(w, l, a, lds);
                }
            };
            let dword = |a: usize| {
                assert_eq!(a % 4, 0, "{name} at {a:#x}");
                a / 4
            };
            let d = dst.as_ref().map(vreg);
            match name {
                "ds_read_b32" => lane_of(&mut |w, l, a, m| w.v[d.unwrap()][l] = m.get(dword(a + one)).copied().unwrap_or(0)),
                "ds_read2_b32" | "ds_read2st64_b32" => {
                    let o = pair(if name.contains("st64") { 256 } else { 4 });
                    lane_of(&mut |w, l, a, m| {
                        for i in 0..2 {
                            w.v[d.unwrap() + i][l] = m.get(dword(a + o[i])).copied().unwrap_or(0);
                        }
                    });
                }
                "ds_write_b32" => lane_of(&mut |w, l, a, m| {
                    let x = w.lane(&data[0], l);
                    if let Some(p) = m.get_mut(dword(a + one)) { *p = x }
                }),
                "ds_write2_b32" | "ds_write2st64_b32" => {
                    let o = pair(if name.contains("st64") { 256 } else { 4 });
                    lane_of(&mut |w, l, a, m| {
                        for i in 0..2 {
                            let x = w.lane(&data[i], l);
                            if let Some(p) = m.get_mut(dword(a + o[i])) { *p = x }
                        }
                    });
                }
                "ds_add_rtn_u32" => lane_of(&mut |w, l, a, m| {
                    let x = w.lane(&data[0], l);
                    let p = &mut m[dword(a + one)];
                    w.v[d.unwrap()][l] = *p;
                    *p = p.wrapping_add(x);
                }),
                "ds_cmpst_rtn_b32" => lane_of(&mut |w, l, a, m| {
                    // DATA is what is compared, DATA2 what is stored
                    let (c, x) = (w.lane(&data[0], l), w.lane(&data[1], l));
                    let p = &mut m[dword(a + one)];
                    w.v[d.unwrap()][l] = *p;
                    if *p == c { *p = x }
                }),
                _ => panic!("{name}"),
            }
        }
        Fields::Buffer { data, addr, rsrc, soffset, offset, offen, idxen, .. } => {
            let id = (w.scalar(rsrc) & 0xFF) as usize;
            assert_eq!(w.scalar(rsrc) >> 24, 0x40, "{name}: no descriptor in {rsrc:?}");
            let n = match name {
                "buffer_load_dword" | "buffer_store_dword" => 1,
                "buffer_store_dwordx2" => 2,
                "buffer_store_dwordx3" => 3,
                _ => panic!("{name}"),
            };
            let reg = vreg(data.as_ref().expect("data"));
            let base = usize::from(*offset) + w.scalar(soffset) as usize;
            for l in (0..64).filter(|&l| on(l)) {
                let a = match (offen, idxen) {
                    (true, false) => w.lane(addr, l) as usize,
                    (false, true) => w.lane(addr, l) as usize * buffers[id].stride,
                    (false, false) => 0,
                    _ => panic!("{name} with index and offset"),
                } + base;
                for i in 0..n {
                    let p = buffers[id].dwords.get_mut(a / 4 + i);
                    if name.contains("load") {
                        w.v[reg + i][l] = p.map_or(0, |p| *p);
                    } else if let Some(p) = p {
                        *p = w.v[reg + i][l];
                    }
                }
            }
        }
        _ => panic!("{name}"),
    }
}

/// A heap of `blocks` (allocated or not, units of 16 bytes) as the title's boundary tags have
/// it, and the constants the defragmenter takes of it.
fn heap(blocks: &[(bool, u32)]) -> (Vec<u32>, Vec<u32>) {
    let mut h = Vec::new();
    for (n, &(used, units)) in blocks.iter().enumerate() {
        let tag = u32::from(used) << 31 | u32::from(used) << 24 | units;
        h.extend([tag, 0x1000 + n as u32]);
        h.extend((0..4 * units).map(|i| if used { (n as u32 + 1) << 20 | i } else { 0 }));
        h.extend([tag, 0x1000 + n as u32]);
    }
    let end = 4 * h.len() as u32 - 8;
    let constants = vec![end - 8, 0x10, 0xF, 4, 1, 8, 0, end, 0x80, 0x400, 0x579, 1];
    (h, constants)
}

/// The heaps the defragmenter is compared on.
fn heaps() -> Vec<(&'static str, Vec<(bool, u32)>)> {
    let mut x = 0x9E37_79B9_7F4A_7C15u64;
    let mut random = |n: usize, most: u32, used: u64| -> Vec<(bool, u32)> {
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                (x % 100 < used, 2 + (x >> 32) as u32 % most)
            })
            .collect()
    };
    vec![
        ("one free block", vec![(false, 4000)]),
        ("one used block", vec![(true, 4000)]),
        ("a gap before one block", vec![(false, 40), (true, 10), (false, 4000)]),
        ("a gap the size of the block", vec![(false, 10), (true, 10), (false, 4000)]),
        ("a small gap, large blocks", vec![(false, 2), (true, 30), (true, 31), (false, 9), (true, 8), (false, 400)]),
        ("40 blocks, half used", random(40, 30, 50)),
        ("90 blocks, half used", random(90, 30, 50)),
        ("300 blocks, half used", random(300, 12, 50)),
        ("300 blocks, mostly used", random(300, 12, 85)),
        ("300 blocks, mostly free", random(300, 12, 15)),
    ]
}

/// What every result must hold, whatever the order of the waves: the heap's blocks tile it, each
/// with equal tags at both ends; the blocks in use are those before and one more for each
/// relocation, of the moved block's size (the old place stays in use: what copies the data
/// frees it); and each relocation takes a block that was in use to room that was free, no two
/// to the same.
/// Units in bytes: a block at `p` has its tag at `p`, its data at `p + 8` and its end tag behind.
fn check(before: &[u32], out: &[Buffer]) -> Result<(), String> {
    let walk = |h: &[u32]| -> Result<Vec<(usize, bool, usize)>, String> {
        let (mut p, mut all) = (0usize, Vec::new());
        while p < 4 * h.len() {
            let tag = h[p / 4];
            let bytes = 16 * (tag & 0xFF_FFFF) as usize;
            let end = p + 8 + bytes;
            if h.get(end / 4).copied().map(|t| (t >> 31, t & 0xFF_FFFF)) != Some((tag >> 31, tag & 0xFF_FFFF)) {
                return Err(format!("the block at {p:#x} ({tag:#x}) has {:x?} at its end", h.get(end / 4)));
            }
            all.push((p, tag >> 31 != 0, bytes));
            p = end + 8;
        }
        (p == 4 * h.len()).then_some(all).ok_or(format!("the last block ends at {p:#x}"))
    };
    let (was, is) = (walk(before)?, walk(&out[0].dwords)?);
    let sizes = |b: &[(usize, bool, usize)]| -> Vec<usize> { b.iter().filter(|b| b.1).map(|b| b.2).collect() };
    let n = out[1].dwords[0] as usize;
    if n > 128 {
        return Err(format!("{n} relocations"));
    }
    let mut want = sizes(&was);
    let mut to = Vec::new();
    let mut from = std::collections::HashSet::new();
    for r in out[2].dwords[..2 * n].chunks(2) {
        let (old, new) = (r[0] as usize, r[1] as usize);
        let Some(b) = was.iter().find(|b| b.1 && b.0 + 8 == old) else {
            return Err(format!("{old:#x} is no block in use"));
        };
        if !from.insert(old) {
            return Err(format!("{old:#x} twice"));
        }
        // (room that is too small to be a block of its own goes with the moved one)
        let Some(now) = is.iter().find(|i| i.0 + 8 == new && i.1 && i.2 >= b.2 && i.2 < b.2 + 16 * 4) else {
            return Err(format!("{new:#x}: no block in use of {} bytes there afterwards", b.2));
        };
        if !was.iter().any(|f| !f.1 && f.0 + 8 <= new && new + b.2 <= f.0 + 8 + f.2) {
            return Err(format!("{new:#x}: not in room that was free"));
        }
        to.push((new, new + b.2));
        want.push(now.2);
    }
    let mut have = sizes(&is);
    want.sort_unstable();
    have.sort_unstable();
    if want != have {
        return Err(format!("{} blocks in use afterwards, {} expected, or other sizes", have.len(), want.len()));
    }
    to.sort_unstable();
    match to.windows(2).find(|w| w[0].1 > w[1].0) {
        Some(w) => Err(format!("{w:x?} overlap")),
        None => Ok(()),
    }
}

fn program() -> Option<(Vec<u8>, crate::NativeProgram)> {
    let Ok(path) = std::env::var("DEFRAG_FILE") else {
        eprintln!("DEFRAG_FILE is not set: not run");
        return None;
    };
    let bytes = std::fs::read(path).expect("DEFRAG_FILE");
    let c = crate::Container::parse(&bytes).expect("container");
    let native = crate::native_programs(c.part(crate::FourCC::DXIL).expect("DXIL").data).expect("native").remove(0);
    Some((bytes, native))
}

fn reference(native: &crate::NativeProgram, blocks: &[(bool, u32)], seed: u64) -> Vec<Buffer> {
    let (h, constants) = heap(blocks);
    let mut b = vec![
        Buffer { dwords: h, stride: 1 },
        Buffer { dwords: vec![0; 8], stride: 12 },
        Buffer { dwords: vec![0; 256], stride: 8 },
        Buffer { dwords: constants, stride: 1 },
    ];
    run(&native.patched_code(), 128, 4224, &[(5, 0)], &mut b, seed, 4_000_000);
    b
}

/// What the reference gives does not depend on how the waves take turns, or it is said on
/// which heaps it does.
#[test]
fn the_reference_runs_the_defragmenter() {
    let Some((_, native)) = program() else { return };
    for (name, blocks) in heaps() {
        let first = reference(&native, &blocks, 1);
        let moved = first[1].dwords[0];
        let changed = first[0].dwords.iter().zip(&heap(&blocks).0).filter(|(a, b)| a != b).count();
        let before = heap(&blocks).0;
        let (mut least, mut most, mut bad) = (u32::MAX, 0, Vec::new());
        for seed in 1..=400 {
            let r = reference(&native, &blocks, seed);
            (least, most) = (least.min(r[1].dwords[0]), most.max(r[1].dwords[0]));
            if let Err(e) = check(&before, &r) {
                bad.push(e);
            }
        }
        eprintln!("  400 orders: {least} to {most} relocations; {} break the rules {:?}", bad.len(), bad.first());
        let same = (2..40).all(|seed| {
            let r = reference(&native, &blocks, seed);
            r[0].dwords == first[0].dwords && r[1].dwords == first[1].dwords && r[2].dwords == first[2].dwords
        });
        eprintln!(
            "{name}: {} blocks, arguments {:?}, relocations (first 3) {:x?}, {changed} heap dwords changed, {moved} in dword 0; {}",
            blocks.len(),
            &first[1].dwords[..3],
            &first[2].dwords[..6],
            if same { "the same for 39 orders of the waves" } else { "DEPENDS on the order of the waves" }
        );
    }
}

/// The defragmenter as `translate` gives it for a host of 32-lane waves (two console lanes a
/// thread unless `VICTORY_WAVE_PAIRS` says otherwise), run on the card on the same heaps.
/// Where the reference's result does not depend on how the waves take turns the card's must
/// be it; elsewhere it must be one of those 400 orders give.
#[cfg(windows)]
#[test]
fn the_defragmenter_on_the_card_gives_what_the_reference_gives() {
    use super::host::{Dispatch, Host, Root, View};
    let Some((bytes, native)) = program() else { return };
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    super::set_host_max_wave(32);
    let shader = super::translate(&bytes).expect("translate");
    let Ok(host) = Host::new(false) else {
        eprintln!("no SM 6.6 hardware device: not run");
        return;
    };
    let (root, pso) = host.compute_pipeline(&shader).expect("pipeline");
    let mut wrong = 0;
    for (name, blocks) in heaps() {
        let (h, constants) = heap(&blocks);
        let orders: Vec<Vec<Buffer>> = (1..=400).map(|seed| reference(&native, &blocks, seed)).collect();
        let same = |a: &[Buffer], b: &[Buffer]| (0..3).all(|i| a[i].dwords == b[i].dwords);
        let fixed = orders.iter().all(|o| same(o, &orders[0]));
        for turn in 0..8 {
            let ud = vec![0u32; shader.user_data_dwords().max(1) as usize];
            let out = host
                .dispatch(
                    &root,
                    &pso,
                    &Dispatch {
                        roots: vec![(0, Root::Constants(ud))],
                        views: &[
                            View::RawUavOf(&h),
                            View::RawUavOf(&[0; 8]),
                            View::RawUavOf(&[0; 256]),
                            View::Cbv(&constants),
                        ],
                        samplers: &[],
                        groups: [1, 1, 1],
                    },
                )
                .unwrap_or_else(|e| panic!("dispatch failed: {e}"));
            let got: Vec<Buffer> = out.into_iter().map(|dwords| Buffer { dwords, stride: 0 }).collect();
            let found = orders.iter().position(|o| same(o, &got));
            let rules = check(&h, &got);
            eprintln!("  run {turn}: {} relocations, rules {rules:?}", got[1].dwords[0]);
            if turn == 0 || found.is_none() {
                eprintln!(
                    "{name}, run {turn}: {} (reference {}; arguments {:?}, reference {:?})",
                    match found {
                        Some(_) => "AS THE REFERENCE",
                        None => "NOT one of the reference's results",
                    },
                    if fixed { "has one result" } else { "has several" },
                    &got[1].dwords[..3],
                    &orders[0][1].dwords[..3],
                );
            }
            if found.is_none() && !fixed && rules.is_ok() {
                continue; // an order the 400 did not hit, by the rules right
            }
            if found.is_none() {
                wrong += 1;
                if fixed {
                    for i in 0..3 {
                        let (g, w) = (&got[i].dwords, &orders[0][i].dwords);
                        if let Some(n) = (0..w.len()).find(|&n| g[n] != w[n]) {
                            eprintln!("  buffer {i} dword {n:#x}: {:#x}, the reference {:#x}", g[n], w[n]);
                        }
                    }
                }
                break;
            }
        }
    }
    assert_eq!(wrong, 0, "heaps on which the card's result is none of the reference's");
}
