//! A console wave64 program as a wave32 one, two console lanes a thread: thread t holds
//! console lanes t (the first copy) and t + 32 (the second). On a host of 32-lane waves
//! one host wave is then one console wave, with no exchange between host waves.
//!
//! The pass works on registers, before they get their SSA values ([`super::rename`]):
//! - a vector instruction is there twice; the second copy's VGPRs are `vgprs` further on,
//!   and where the first uses the low half of a lane mask it uses the high half;
//! - a 64-bit scalar operation on a mask (or any pair) is its two 32-bit halves, with SCC
//!   set from both;
//! - a branch on EXEC or VCC asks both halves, through SCC.
//!
//! The second copy runs under EXEC_HI. The rest of the translator knows one EXEC, so after
//! the renaming that register is called EXEC in the instructions of the second copy
//! ([`relabel`]): their values are the high half's.
//!
//! What it cannot do exactly it refuses. Not done yet: operations across lanes, LDS
//! operations that return a value, the thread ids of the second copy.

use super::{Block, EXEC, Exit, Inst, NONE, Program, Reg, VCC, effects, liveness, members, reverse_postorder};
use crate::ShaderError;
use crate::gfx10::{self, Encoding, Fields, Instruction, NULL, Operand};

/// Where the instructions of the second copy are: block and place in it.
pub(super) type Second = Vec<(usize, usize)>;

/// Tests only (`PAIRS_LAX=1`): what is refused is named and left as it is, to see all of it.
fn lax(i: &Inst) -> bool {
    let on = cfg!(test) && std::env::var_os("PAIRS_LAX").is_some();
    if on {
        eprintln!("LAX {:#x} {}", i.machine.offset, i.name());
    }
    on
}

fn refuse(inst: &Inst) -> ShaderError {
    ShaderError::Unsupported {
        offset: inst.machine.offset,
        what: inst.machine.name().unwrap_or("unknown opcode"),
    }
}

/// The 64-bit scalar operations made of two 32-bit ones, bit by bit.
const BITWISE: [&str; 10] = [
    "s_and_b64", "s_or_b64", "s_xor_b64", "s_andn2_b64", "s_orn2_b64", "s_nand_b64", "s_nor_b64",
    "s_xnor_b64", "s_not_b64", "s_mov_b64",
];

/// Operand `op` of a 64-bit scalar operation, as its low or high 32 bits.
fn half(op: &Operand, high: bool) -> Option<Operand> {
    Some(match *op {
        Operand::Scalar { code: NULL, .. } => Operand::Scalar { code: NULL, dwords: 1 },
        Operand::Scalar { code, .. } => Operand::Scalar { code: code + u8::from(high), dwords: 1 },
        // 0 to 64: the high half is 0. -1 to -16: it is -1.
        Operand::Const(c @ 128..=192) => Operand::Const(if high { 128 } else { c }),
        Operand::Const(c @ 193..=208) => Operand::Const(if high { 193 } else { c }),
        _ => return None,
    })
}

fn scalar(code: u8) -> Operand {
    Operand::Scalar { code, dwords: 1 }
}

fn inst(like: &Instruction, encoding: Encoding, name: &'static str, dst: Operand, src: Vec<Operand>) -> Option<Inst> {
    let opcode = gfx10::scalar_opcode(encoding, name)?;
    let machine = Instruction::new(like.offset, encoding, opcode, like.words.clone());
    let fields = Fields::Sop { dst: Some(dst), src, imm: None };
    made(machine, fields).ok()
}

/// An instruction with its register effects as a wave32 program has them.
fn made(machine: Instruction, fields: Fields) -> Result<Inst, ShaderError> {
    let name = machine.name().unwrap_or("");
    let offset = machine.offset;
    let Some((mut reads, writes)) = effects(&machine, &fields, name, 1, 256)? else {
        return Err(ShaderError::Unsupported { offset, what: "an instruction without effects" });
    };
    for w in writes.iter().filter(|w| matches!(w, Reg::V(_))) {
        if !reads.contains(w) {
            reads.push(*w);
        }
    }
    let unset = |regs: Vec<Reg>| regs.into_iter().map(|r| (r, NONE)).collect();
    Ok(Inst { machine, fields, reads: unset(reads), writes: unset(writes) })
}

/// EXEC in `i` becomes EXEC_HI: the second copy's.
fn under_high(i: &mut Inst) {
    for r in i.reads.iter_mut().chain(&mut i.writes) {
        if r.0 == Reg::S(EXEC) {
            r.0 = Reg::S(EXEC + 1);
        }
    }
}

/// SCC = whether `lo` or `hi` has a bit set.
fn either(like: &Instruction, lo: u8, hi: u8) -> Option<Inst> {
    inst(like, Encoding::Sop2, "s_or_b32", scalar(NULL), vec![scalar(lo), scalar(hi)])
}

/// The second copy of vector operand `op`; `mask`: a lane mask, its high half.
fn second(op: &mut Operand, vgprs: u16, mask: bool) -> Option<()> {
    match op {
        Operand::Vector { reg, dwords } => {
            let to = u16::from(*reg) + vgprs;
            if u16::from(*reg) + u16::from(*dwords) > vgprs || to + u16::from(*dwords) > 256 {
                return None;
            }
            *reg = to as u8;
        }
        Operand::Scalar { code, .. } if mask && *code != NULL => *code += 1,
        // vccz, execz, scc, lds_direct
        Operand::Const(251..=254) => return None,
        _ => {}
    }
    Some(())
}

/// `fields` (decoded as wave32) for the second copy; `wide` is the same instruction decoded
/// as wave64: an operand of one dword here and two there is a lane mask.
fn second_fields(fields: &mut Fields, wide: &Fields, vgprs: u16) -> Option<()> {
    let is_mask = |n: &Operand, w: &Operand| {
        matches!((n, w), (Operand::Scalar { dwords: 1, .. }, Operand::Scalar { dwords: 2, .. }))
    };
    match (fields, wide) {
        (Fields::Valu(v), Fields::Valu(w)) => {
            for (n, w) in v.src.iter_mut().zip(&w.src) {
                let m = is_mask(n, w);
                second(n, vgprs, m)?;
            }
            for (n, w) in [(&mut v.dst, &w.dst), (&mut v.carry, &w.carry)] {
                if let (Some(n), Some(w)) = (n, w) {
                    let m = is_mask(n, w);
                    second(n, vgprs, m)?;
                }
            }
        }
        (Fields::Ds { dst, addr, data, .. }, _) => {
            for op in dst.iter_mut().chain(addr).chain(data) {
                second(op, vgprs, false)?;
            }
        }
        (Fields::Buffer { data, addr, .. }, _) => {
            for op in data.iter_mut().chain([addr]) {
                second(op, vgprs, false)?;
            }
        }
        _ => return None,
    }
    Some(())
}

/// Whether the vector instruction can be there once for each copy with nothing between them.
fn twice(i: &Inst) -> bool {
    let name = i.name();
    match &i.fields {
        Fields::Valu(v) => {
            v.dpp.is_none()
                && !name.contains("lane")
                && !["v_mbcnt", "v_movrel", "v_swaprel", "v_perm", "v_interp"].iter().any(|n| name.starts_with(n))
        }
        Fields::Ds { gds: false, .. } => ["ds_read", "ds_write"].iter().any(|n| name.starts_with(n)),
        Fields::Buffer { lds: false, tfe: false, .. } => !name.contains("atomic"),
        _ => false,
    }
}

/// Splits the blocks of a wave64 program (see the module); `vgprs` is its VGPR count.
pub(super) fn split(blocks: &mut [Block], vgprs: u16) -> Result<Second, ShaderError> {
    if 2 * vgprs > 256 {
        return Err(ShaderError::Unsupported { offset: 0, what: "two copies of more than 128 VGPRs" });
    }
    let order = reverse_postorder(blocks);
    let (_, live_out) = liveness(blocks, &order);
    let mut at = Second::new();
    for (b, block) in blocks.iter_mut().enumerate() {
        let scc_live = members(&live_out[b]).any(|r| r == Reg::Scc);
        let mut out: Vec<Inst> = Vec::with_capacity(2 * block.insts.len());
        for i in std::mem::take(&mut block.insts) {
            let no = refuse(&i);
            let name = i.name();
            match &i.fields {
                Fields::Sop { dst, src, .. } if name.ends_with("_b64") => {
                    let narrow = format!("{}_b32", name.trim_end_matches("_b64"));
                    let save = name.ends_with("_saveexec_b64");
                    if !save && !BITWISE.contains(&name) {
                        if lax(&i) {
                            out.push(i);
                            continue;
                        }
                        return Err(no);
                    }
                    let encoding = i.machine.encoding;
                    let op = gfx10::scalar_opcode(encoding, &narrow).ok_or_else(|| refuse(&i))?;
                    let dst = dst.as_ref().ok_or_else(|| refuse(&i))?;
                    for high in [false, true] {
                        let h = |o: &Operand| half(o, high).ok_or_else(|| refuse(&i));
                        let fields = Fields::Sop {
                            dst: Some(h(dst)?),
                            src: src.iter().map(h).collect::<Result<_, _>>()?,
                            imm: None,
                        };
                        let machine = Instruction::new(i.machine.offset, encoding, op, i.machine.words.clone());
                        let mut n = made(machine, fields)?;
                        // (a saveexec names EXEC by itself: the high half's is EXEC_HI)
                        if save && high {
                            under_high(&mut n);
                            at.push((b, out.len()));
                        }
                        out.push(n);
                    }
                    if name != "s_mov_b64" {
                        let (lo, hi) = match *dst {
                            _ if save => (EXEC, EXEC + 1),
                            Operand::Scalar { code, .. } if code != NULL => (code, code + 1),
                            _ => return Err(no),
                        };
                        out.push(either(&i.machine, lo, hi).ok_or(no)?);
                    }
                }
                Fields::Sopp { .. } if name.starts_with("s_cbranch_exec") || name.starts_with("s_cbranch_vcc") => {
                    // SCC is the question's here: it must not be one the code still wants.
                    if scc_live || !matches!(block.exit, Exit::Branch { .. }) {
                        if lax(&i) {
                            out.push(i);
                            continue;
                        }
                        return Err(no);
                    }
                    let lo = if name.contains("exec") { EXEC } else { VCC };
                    out.push(either(&i.machine, lo, lo + 1).ok_or_else(|| refuse(&i))?);
                    // s_cbranch_scc0 (4) and s_cbranch_scc1 (5)
                    let op = if name.ends_with("nz") { 5 } else { 4 };
                    let machine = Instruction::new(i.machine.offset, Encoding::Sopp, op, i.machine.words.clone());
                    out.push(made(machine, i.fields.clone())?);
                }
                Fields::Sop { .. } | Fields::Sopp { .. } | Fields::Smem { .. } => {
                    // Once, as it is: a scalar operation of no 64-bit mask.
                    if name.contains("b64") || name.contains("wrexec") || name.contains("saveexec") {
                        if lax(&i) {
                            out.push(i);
                            continue;
                        }
                        return Err(no);
                    }
                    out.push(i);
                }
                _ if twice(&i) => {
                    let (narrow, wide) = (i.machine.fields(false), i.machine.fields(true));
                    let mut high = narrow.clone();
                    second_fields(&mut high, &wide, vgprs).ok_or(no)?;
                    out.push(made(i.machine.clone(), narrow)?);
                    let mut n = made(i.machine, high)?;
                    under_high(&mut n);
                    at.push((b, out.len()));
                    out.push(n);
                }
                _ => {
                    if lax(&i) {
                        out.push(i);
                        continue;
                    }
                    return Err(no);
                }
            }
        }
        block.insts = out;
    }
    Ok(at)
}

/// Calls EXEC_HI by the name EXEC in the instructions of the second copy.
pub(super) fn relabel(p: &mut Program, second: &Second) {
    for &(b, i) in second {
        let inst = &mut p.blocks[b].insts[i];
        for r in inst.reads.iter_mut().chain(&mut inst.writes) {
            if r.0 == Reg::S(EXEC + 1) {
                r.0 = Reg::S(EXEC);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S_ENDPGM: u32 = 0xBF81_0000;

    fn split_words(words: &[u32]) -> Result<Program, ShaderError> {
        let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        crate::ir::build_pairs(&code, 8)
    }

    fn names(p: &Program, b: usize) -> Vec<&'static str> {
        p.blocks[b].insts.iter().map(|i| i.name()).collect()
    }

    /// v_cmp_gt_u32 vcc, 5, v0; s_and_saveexec_b64 s[2:3], vcc; s_cbranch_execz +1;
    /// v_mov_b32 v1, 7; s_endpgm
    const GUARDED: [u32; 5] = [0x7D88_0085, 0xBE82_246A, 0xBF88_0001, 0x7E02_0287, S_ENDPGM];

    #[test]
    fn a_guarded_move_is_there_twice_under_its_own_half_of_exec() {
        let p = split_words(&GUARDED).unwrap();
        assert!(!p.wave64);
        assert_eq!(
            names(&p, 0),
            [
                "v_cmp_gt_u32", "v_cmp_gt_u32", "s_and_saveexec_b32", "s_and_saveexec_b32", "s_or_b32", "s_or_b32",
                "s_cbranch_scc0",
            ]
        );
        assert_eq!(names(&p, 1), ["v_mov_b32", "v_mov_b32"]);
        let [first, second] = &p.blocks[1].insts[..] else { panic!() };
        // v1, and v1 of the second copy
        assert!(first.write(Reg::V(1)).is_some() && second.write(Reg::V(9)).is_some());
        // each under what its half of the saveexec left in EXEC
        let exec = |i: &Inst| i.read(Reg::S(EXEC)).unwrap();
        assert_ne!(exec(first), exec(second));
        assert_eq!(exec(first), p.blocks[0].insts[2].write(Reg::S(EXEC)).unwrap());
        assert_eq!(exec(second), p.blocks[0].insts[3].write(Reg::S(EXEC)).unwrap());
        // the compares ask v0 and the second copy's v0
        assert!(p.blocks[0].insts[0].read(Reg::V(0)).is_some());
        assert!(p.blocks[0].insts[1].read(Reg::V(8)).is_some());
    }

    #[test]
    fn the_structure_pass_takes_the_split_program() {
        let p = split_words(&GUARDED).unwrap();
        let st = crate::structure::structure(&p).unwrap();
        // The branch is one on a lane mask (either copy's bit); the moves keep their own guards.
        assert!(st.wave_any[0].is_some());
        let guards = &st.guards[1];
        assert_ne!(guards[0], guards[1]);
    }

    /// `PAIRS_FILE=<container>`: the programs of a shader container, split.
    #[test]
    #[ignore = "needs a container of the title's (PAIRS_FILE)"]
    fn a_container_splits() {
        let bytes = std::fs::read(std::env::var("PAIRS_FILE").unwrap()).unwrap();
        let c = crate::Container::parse(&bytes).unwrap();
        let dxil = c.part(crate::FourCC::DXIL).unwrap();
        for n in crate::native_programs(dxil.data).unwrap() {
            match crate::ir::build_pairs(&n.patched_code(), n.vgprs) {
                Ok(p) => {
                    let insts: usize = p.blocks.iter().map(|b| b.insts.len()).sum();
                    let st = crate::structure::structure(&p);
                    eprintln!("split: {} blocks, {insts} instructions; structure: {:?}", p.blocks.len(), st.as_ref().map(|_| "ok"));
                }
                Err(e) => eprintln!("refused: {e}"),
            }
        }
    }
}
