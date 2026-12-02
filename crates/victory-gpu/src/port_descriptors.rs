use std::sync::atomic::{
    AtomicPtr, AtomicU8, AtomicU64, AtomicUsize,
    Ordering::{AcqRel, Acquire, Relaxed, Release},
};

/// What the patched stores read (`victory_loader::descriptor_sites`,
/// `MARKS_LEN` bytes): the heap's first byte, its length (0: none), the map
/// of slots, the map of chunks of [`CHUNK`] slots.
#[repr(C)]
pub(crate) struct Marks {
    start: AtomicU64,
    len: AtomicU64,
    slots: AtomicPtr<AtomicU8>,
    chunks: AtomicPtr<AtomicU8>,
    /// A copy of the heap in the PC's memory, as long as the heap (null:
    /// none), that everything that writes records writes too: our own reads
    /// of them go there, whatever memory the heap itself is in.
    shadow: AtomicPtr<u8>,
}

const _: () = assert!(size_of::<Marks>() == 40);

pub(crate) static MARKS: Marks = Marks {
    start: AtomicU64::new(0),
    len: AtomicU64::new(0),
    slots: AtomicPtr::new(std::ptr::null_mut()),
    chunks: AtomicPtr::new(std::ptr::null_mut()),
    shadow: AtomicPtr::new(std::ptr::null_mut()),
};

/// The title's table copies that were patched besides its stores
/// (`victory_loader::descriptor_sites::apply_copies`): the copy of the heap is
/// kept only if all writers known write it too.
static TABLE_COPIES: AtomicUsize = AtomicUsize::new(0);

pub fn copies_hooked(patched: usize) {
    TABLE_COPIES.store(patched, Relaxed);
}

/// With [`checking`], per part of the heap: slots read, records of the heap the
/// copy has otherwise or not, records only the copy has.
static PARTS: [[AtomicU64; 3]; 3] = [const { [const { AtomicU64::new(0) }; 3] }; 3];

/// `VICTORY_RECORD_SHADOW=check`: the copy is kept and every record read is
/// compared with it. The part of the title's frame allocator on the card
/// (`VICTORY_UM_CARVED_CARD=1`, [`on_card`]) needs the copy too.
fn shadow_wanted() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("VICTORY_RECORD_SHADOW").as_deref() == Ok("check")
            || std::env::var("VICTORY_UM_CARVED_CARD").as_deref() == Ok("1")
    })
}

fn checking() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_RECORD_SHADOW").as_deref() == Ok("check"))
}

/// The part of the title's memory that lies on the card and holds records our
/// reads go to the copy for: its first byte, its length (0: none).
static ON_CARD: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Whether the copy can stand for the heap's records: every writer known is
/// patched to write it too.
pub fn all_writers_patched() -> bool {
    IMAGE[2].load(Relaxed) == 6 && TABLE_COPIES.load(Relaxed) == 3
}

/// Title memory `[at, at + len)` went to the card: our reads of records there
/// go to the copy of the heap.
pub fn on_card(at: usize, len: usize) {
    let (at, len) = (at as u64, len as u64);
    let (was, had) = (ON_CARD[0].load(Relaxed), ON_CARD[1].load(Relaxed));
    // The parts follow each other: one range of them. (Made before anything
    // reads records there.)
    let (at, len) = if had != 0 && was + had == at {
        (was, had + len)
    } else if had != 0 && at + len == was {
        (at, len + had)
    } else {
        (at, len)
    };
    ON_CARD[1].store(0, Release);
    ON_CARD[0].store(at, Release);
    ON_CARD[1].store(len, Release);
}

/// The part on the card that holds nothing but records (0x1404; the check run
/// found no slot there where the copy had a record and the heap had none): its
/// first byte, its length.
static RECORDS_ONLY: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Title memory `[at, at + len)` on the card holds records only.
pub fn records_only(at: usize, len: usize) {
    RECORDS_ONLY[0].store(at as u64, Relaxed);
    RECORDS_ONLY[1].store(len as u64, Release);
}

/// Copies `n` bytes of records from `from` to `to` if `to` lies on the card
/// (else false, nothing done): there looking at what is there costs far more
/// than writing it. In the part that holds records only the copy of the heap
/// says what is there, and the same bytes are not written again: the card
/// keeps what it has of them. One writer of a stretch at a time there, so that
/// the copy and the heap take two writes in the same order.
pub(crate) unsafe fn copy_to_card(to: *mut u8, from: *const u8, n: usize) -> bool {
    let at = to as u64;
    if !lies_on_card(at, n as u64) {
        return false;
    }
    let (start, len) = (RECORDS_ONLY[0].load(Relaxed), RECORDS_ONLY[1].load(Acquire));
    let shadow = seen(at);
    if at.wrapping_sub(start) >= len || at - start + n as u64 > len || shadow == at {
        // SAFETY: the caller's.
        unsafe { std::ptr::copy(from, to, n) };
        copy_shadowed(to, from, n);
        return true;
    }
    const STRIPES: usize = 64;
    static LOCKS: [std::sync::Mutex<()>; STRIPES] = [const { std::sync::Mutex::new(()) }; STRIPES];
    let _one = LOCKS[(at >> 12) as usize % STRIPES].lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: the caller's; the copy has as many bytes there (checked: the
    // part is whole within the heap).
    unsafe {
        let had = std::slice::from_raw_parts(shadow as *const u8, n);
        if had != std::slice::from_raw_parts(from, n) {
            std::ptr::copy(from, to, n);
            std::ptr::copy(from, shadow as *mut u8, n);
        }
    }
    true
}

/// Whether a byte of `[at, at + len)` lies in title memory that went to the
/// card as [`on_card`] says.
pub(crate) fn lies_on_card(at: u64, len: u64) -> bool {
    let had = ON_CARD[1].load(Acquire);
    let start = ON_CARD[0].load(Relaxed);
    had != 0 && at < start + had && at.saturating_add(len) > start
}

/// Where the bytes at `handle` are read: the copy's, if they lie in the part of
/// the heap that is on the card and there is one.
#[inline]
pub(crate) fn seen(handle: u64) -> u64 {
    if handle.wrapping_sub(ON_CARD[0].load(Relaxed)) >= ON_CARD[1].load(Acquire) {
        return handle;
    }
    let at = handle.wrapping_sub(MARKS.start.load(Relaxed));
    let shadow = MARKS.shadow.load(Relaxed);
    if at >= MARKS.len.load(Acquire) || shadow.is_null() {
        return handle;
    }
    shadow as u64 + at
}

/// The first 16 bytes of the record at `handle`.
#[inline]
pub(crate) fn words(handle: u64) -> [u32; 4] {
    // SAFETY: the handle is a descriptor slot of the title's, or the copy's.
    let read = |at: u64| unsafe { (at as *const [u32; 4]).read_volatile() };
    if checking() {
        check(handle, &read);
    }
    read(seen(handle))
}

#[cold]
fn check(handle: u64, read: &dyn Fn(u64) -> [u32; 4]) {
    let at = handle.wrapping_sub(MARKS.start.load(Relaxed));
    let shadow = MARKS.shadow.load(Relaxed);
    if at >= MARKS.len.load(Acquire) || shadow.is_null() {
        return;
    }
    // The part of the heap: the cached 10 MB, the 1 MB and the 27 MB after it
    // (the title's 0x1004, 0x1404 and 0x8404 parts).
    let slot = at / 32;
    let part = usize::from(slot >= 327_680) + usize::from(slot >= 360_448);
    PARTS[part][0].fetch_add(1, Relaxed);
    let tag = crate::descriptor::VIEW_TAG;
    let mut pair = ([0; 4], [0; 4]);
    for _ in 0..4 {
        pair = (read(handle), read(shadow as u64 + at));
        if pair.0 == pair.1 || (pair.0[0] != tag && pair.1[0] != tag) {
            return;
        }
        // Between the store into the heap and the one into the copy.
        (0..200).for_each(|_| std::hint::spin_loop());
    }
    // 1: the heap has a record, the copy another or none; 2: only the copy has one.
    let what = if pair.0[0] == tag { 1 } else { 2 };
    let n = PARTS[part][what].fetch_add(1, Relaxed) + 1;
    if n <= 12 || n.is_power_of_two() {
        tracing::warn!(
            slot,
            part,
            what,
            n,
            heap = format_args!("{:x?}", pair.0),
            copy = format_args!("{:x?}", pair.1),
            "renderer port 2: a record whose copy is another"
        );
    }
}

/// What `n` bytes written at `to` in the heap are, also in the copy; before
/// the slots are marked. `from` as it was when the title's copy was made.
fn shadowed(to: u64, n: u64, write: impl FnOnce(*mut u8, usize, usize)) {
    let len = MARKS.len.load(Acquire);
    let shadow = MARKS.shadow.load(Relaxed);
    if len == 0 || n == 0 || shadow.is_null() {
        return;
    }
    let start = MARKS.start.load(Relaxed);
    let (lo, hi) = (to.max(start), to.saturating_add(n).min(start + len));
    if lo < hi {
        // SAFETY: inside the copy, which is as long as the heap.
        write(unsafe { shadow.add((lo - start) as usize) }, (lo - to) as usize, (hi - lo) as usize);
    }
}

/// Our own write of a record's first 16 bytes.
pub(crate) fn record_written(handle: u64, words: &[u32; 4]) {
    shadowed(handle, 16, |to, skip, n| {
        // SAFETY: the part of the 16 bytes that lies in the heap.
        unsafe { std::ptr::copy_nonoverlapping(words.as_ptr().cast::<u8>().add(skip), to, n) }
    });
}

/// Slots a byte of the map of chunks stands for (4 KiB of records).
const CHUNK: usize = 128;

/// Where the stores' cells are, for `descriptor_sites::apply`.
pub fn marks_address() -> usize {
    std::ptr::from_ref(&MARKS) as usize
}

/// The title's image (base, size) and how many of its stores were patched.
static IMAGE: [AtomicUsize; 3] = [const { AtomicUsize::new(0) }; 3];

/// Told by the launcher: `patched` of the title's record stores in the image
/// at `base` (`size` bytes) mark their slots.
pub fn hooked(base: usize, size: usize, patched: usize) {
    IMAGE[0].store(base, Relaxed);
    IMAGE[1].store(size, Relaxed);
    IMAGE[2].store(patched, Relaxed);
}

/// Whether [`take`] stands for the heap's changed pages: the switch is on and
/// the stores were patched.
fn working() -> bool {
    IMAGE[2].load(Relaxed) > 0
}

/// The heap whose slots are marked: its slots, and the places in the title's
/// code that last faulted on each of its 64 KiB blocks.
struct Adopted {
    start: u64,
    count: usize,
    slots: &'static [AtomicU8],
    chunks: &'static [AtomicU8],
    writers: &'static [AtomicUsize],
    spans: std::sync::Mutex<std::collections::BTreeMap<u32, u32>>,
}

static ADOPTED: std::sync::RwLock<Option<Adopted>> = std::sync::RwLock::new(None);

/// A placed shader-visible view heap of `count` records at `start`: the
/// first such is the one whose slots are marked. Whether it is.
pub(crate) fn adopt(start: u64, count: u32) -> bool {
    working() && adopt_now(start, count)
}

fn adopt_now(start: u64, count: u32) -> bool {
    let mut adopted = ADOPTED.write().unwrap_or_else(|e| e.into_inner());
    if adopted.is_some() {
        tracing::info!(
            start = format_args!("{start:#x}"),
            count,
            "renderer port 2: another placed view heap, looked at by its pages as before"
        );
        return false;
    }
    let count = count as usize;
    let leak =
        |n: usize| -> &'static [AtomicU8] { Box::leak((0..n).map(|_| AtomicU8::new(0)).collect()) };
    // (Never freed: a store of the title's may be marking while the heap
    // goes; a few MB at most.)
    let slots = leak(count);
    let chunks = leak(count.div_ceil(CHUNK));
    let writers: &'static [AtomicUsize] = Box::leak(
        (0..(count * 32).div_ceil(1 << 16))
            .map(|_| AtomicUsize::new(0))
            .collect(),
    );
    // (Empty, as the heap's memory is when it is made; never freed, as the maps.)
    if shadow_wanted() && all_writers_patched() {
        let copy: &'static mut [u8] = Box::leak(vec![0u8; count * 32].into_boxed_slice());
        MARKS.shadow.store(copy.as_mut_ptr(), Release);
        tracing::info!(
            mb = (count * 32) >> 20,
            checking = checking(),
            "renderer port 2: a copy of the view heap in the PC's memory, which our reads go to"
        );
    } else if shadow_wanted() {
        tracing::error!("renderer port 2: no copy of the view heap: not every writer of it is patched");
    }
    MARKS.slots.store(slots.as_ptr().cast_mut(), Release);
    MARKS.chunks.store(chunks.as_ptr().cast_mut(), Release);
    MARKS.start.store(start, Release);
    // Last: a store that sees a length sees the rest.
    MARKS.len.store(count as u64 * 32, Release);
    *adopted = Some(Adopted {
        start,
        count,
        slots,
        chunks,
        writers,
        spans: Default::default(),
    });
    tracing::info!(
        start = format_args!("{start:#x}"),
        count,
        stores = IMAGE[2].load(Relaxed),
        "renderer port 2: the title's view heap's slots are told by its record stores and our calls, not looked for on its pages"
    );
    drop(adopted);
    static AWAKE: std::sync::Once = std::sync::Once::new();
    AWAKE.call_once(crate::um::bus_awake);
    true
}

/// The heap at `start` goes: nothing more is marked for it.
pub(crate) fn let_go(start: u64) {
    let mut adopted = ADOPTED.write().unwrap_or_else(|e| e.into_inner());
    if adopted.as_ref().is_some_and(|a| a.start == start) {
        MARKS.len.store(0, Release);
        MARKS.shadow.store(std::ptr::null_mut(), Release);
        *adopted = None;
        tracing::info!(
            start = format_args!("{start:#x}"),
            "renderer port 2: the marked view heap went"
        );
    }
}

/// Whether the heap at `start` is the one whose slots are marked.
pub(crate) fn adopted(start: u64) -> bool {
    ADOPTED
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|a| a.start == start)
}

/// Marks the slot at `handle` (a record our own calls wrote), if it is in the
/// marked heap.
#[inline]
pub(crate) fn mark(handle: u64) -> bool {
    let len = MARKS.len.load(Acquire);
    if len == 0 {
        return false;
    }
    let at = handle.wrapping_sub(MARKS.start.load(Relaxed));
    if at >= len {
        return false;
    }
    let slot = (at / 32) as usize;
    // SAFETY: the maps are leaked, as long as the length says.
    unsafe {
        let chunk = &*MARKS.chunks.load(Relaxed).add(slot / CHUNK);
        (*MARKS.slots.load(Relaxed).add(slot)).store(1, Release);
        if chunk.load(Relaxed) == 0 {
            chunk.store(1, Release);
        }
    }
    thread_local! {
        static OURS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    }
    OURS.with(|ours| {
        let n = ours.get() + 1;
        if n == 256 {
            MARKED_BY_US.fetch_add(256, Relaxed);
            ours.set(0);
        } else {
            ours.set(n);
        }
    });
    true
}

/// The marked slots of the heap at `start`, each mark cleared, as runs of
/// slots `(first, count)`; `None` if it is not the marked heap.
pub(crate) fn take(start: u64) -> Option<Vec<(u32, u32)>> {
    let began = crate::clock::Instant::now();
    let adopted = ADOPTED.read().unwrap_or_else(|e| e.into_inner());
    let a = adopted.as_ref().filter(|a| a.start == start)?;
    let mut runs: Vec<(u32, u32)> = Vec::new();
    let mut n = 0u64;
    for (c, chunk) in a.chunks.iter().enumerate() {
        if chunk.load(Relaxed) == 0 {
            continue;
        }
        // Cleared before its slots are read: a mark set meanwhile sets it again.
        chunk.swap(0, AcqRel);
        let first = c * CHUNK;
        for (i, slot) in a.slots[first..(first + CHUNK).min(a.count)]
            .iter()
            .enumerate()
        {
            if slot.load(Relaxed) == 0 || slot.swap(0, AcqRel) == 0 {
                continue;
            }
            let index = (first + i) as u32;
            n += 1;
            match runs.last_mut() {
                Some((at, len)) if *at + *len == index => *len += 1,
                _ => runs.push((index, 1)),
            }
        }
    }
    let spans = std::mem::take(&mut *a.spans.lock().unwrap_or_else(|e| e.into_inner()));
    if !spans.is_empty() {
        runs.extend(spans.into_iter().map(|(first, end)| (first, end - first)));
        runs.sort_unstable();
        runs.dedup_by(|next, prev| {
            if next.0 > prev.0 + prev.1 {
                return false;
            }
            prev.1 = prev.1.max(next.0 + next.1 - prev.0);
            true
        });
        n = runs.iter().map(|&(_, n)| u64::from(n)).sum();
    }
    TAKEN[0].fetch_add(n, Relaxed);
    TAKEN[1].fetch_add(1, Relaxed);
    TAKEN[2].fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
    Some(runs)
}

/// A write fault of the title's at `at` (from its instruction at `rip`),
/// if in the marked heap: who wrote its block last.
pub(crate) fn faulted(at: usize, rip: usize) {
    if MARKS.len.load(Relaxed) == 0 {
        return;
    }
    let Ok(adopted) = ADOPTED.try_read() else {
        return;
    };
    if let Some(a) = adopted.as_ref() {
        let off = (at as u64).wrapping_sub(a.start);
        if let Some(w) = a.writers.get((off >> 16) as usize) {
            w.store(rip, Relaxed);
        }
    }
}

/// The runtime's own `memcpy` and `memmove` ([`import`]).
static REAL: [AtomicUsize; 3] = [const { AtomicUsize::new(0) }; 3];

/// Since the last line: the title's copies into the marked heap, records they marked.
static COPIES: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// What the title's import of `name` (bound to `address`) is bound to: with
/// the switch, its `memcpy` and `memmove` mark the view records they copy
/// into the heap (the fallback of run port2-2 found ~250 view records a
/// frame on 16 pages that the six stores had not told of, the last writers
/// of their blocks the runtime's `memcpy` among them).
pub fn import(name: &str, address: usize) -> usize {
    let (which, ours) = match name {
        "memcpy" => (0, copy as *const () as usize),
        "memmove" => (1, shift as *const () as usize),
        "memset" => (2, fill as *const () as usize),
        _ => return address,
    };
    REAL[which].store(address, Relaxed);
    ours
}

type Copy = unsafe extern "system-unwind" fn(*mut u8, *const u8, usize) -> *mut u8;

unsafe extern "system-unwind" fn copy(to: *mut u8, from: *const u8, n: usize) -> *mut u8 {
    // SAFETY: the title's copy, by the function it asked for.
    unsafe { copied(to, from, n, REAL[0].load(Relaxed)) }
}

unsafe extern "system-unwind" fn fill(to: *mut u8, byte: i32, len: usize) -> *mut u8 {
    let real: unsafe extern "system-unwind" fn(*mut u8, i32, usize) -> *mut u8 =
        unsafe { std::mem::transmute(REAL[2].load(Relaxed)) };
    let result = unsafe { real(to, byte, len) };
    // SAFETY: the copy's bytes.
    shadowed(to as u64, len as u64, |to, _, n| unsafe { std::ptr::write_bytes(to, byte as u8, n) });
    mark_range(to as u64, len as u64);
    result
}

unsafe extern "system-unwind" fn shift(to: *mut u8, from: *const u8, n: usize) -> *mut u8 {
    // SAFETY: as above.
    unsafe { copied(to, from, n, REAL[1].load(Relaxed)) }
}

/// The title's copy of `n` bytes from `from` to `to`, made: in the copy of the
/// heap too. (Bytes out of the heap itself come from the copy.)
pub(crate) fn copy_shadowed(to: *mut u8, from: *const u8, n: usize) {
    shadowed(to as u64, n as u64, |to, skip, n| {
        let from = seen(from as u64 + skip as u64) as *const u8;
        // SAFETY: what the title just copied; `copy`: the two may overlap.
        unsafe { std::ptr::copy(from, to, n) }
    });
}

/// # Safety
/// `real` copies as `memcpy` does; the rest are the title's.
#[inline]
unsafe fn copied(to: *mut u8, from: *const u8, n: usize, real: usize) -> *mut u8 {
    // SAFETY: the host's function, noted by `import` before the title ran.
    let real: Copy = unsafe { std::mem::transmute(real) };
    // SAFETY: by the caller.
    let out = unsafe { real(to, from, n) };
    copy_shadowed(to, from, n);
    let marked = mark_range(to as u64, n as u64);
    if marked != 0 {
        COPIES[0].fetch_add(1, Relaxed);
        COPIES[1].fetch_add(marked, Relaxed);
    }
    out
}

/// The title's own `memcpy`, whose calls in the frame allocator's two table
/// copiers go to [`title_copy`] (`victory_loader::descriptor_sites::apply_copies`).
static TITLE_MEMCPY: AtomicUsize = AtomicUsize::new(0);

/// Since the last line: the title's table copies into the marked heap through
/// its own `memcpy`, and the slots they marked.
static TITLE_COPIES: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The function the title's patched `memcpy` calls go to, with the title's
/// `memcpy` at `real` behind it.
pub fn title_copy_hook(real: usize) -> usize {
    TITLE_MEMCPY.store(real, Relaxed);
    title_copy as *const () as usize
}

/// The title's copy of a descriptor table (or of anything else) by its own
/// `memcpy`: done by it, then every slot of the marked heap the copy wrote a
/// byte of is marked, view record or not (a slot the title made null by a
/// copy must be made again too).
unsafe extern "system-unwind" fn title_copy(to: *mut u8, from: *const u8, n: usize) -> *mut u8 {
    // SAFETY: the title's `memcpy`, noted before the title ran.
    let real: Copy = unsafe { std::mem::transmute(TITLE_MEMCPY.load(Relaxed)) };
    // SAFETY: the title's copy, by the function it asked for.
    let out = unsafe { real(to, from, n) };
    copy_shadowed(to, from, n);
    let marked = mark_range(to as u64, n as u64);
    if marked > 0 {
        TITLE_COPIES[0].fetch_add(1, Relaxed);
        TITLE_COPIES[1].fetch_add(marked, Relaxed);
    }
    out
}

/// Marks every slot of the marked heap with a byte in `[to, to + n)`: how many.
pub(crate) fn mark_range(to: u64, n: u64) -> u64 {
    let len = MARKS.len.load(Acquire);
    if len == 0 || n == 0 {
        return 0;
    }
    let start = MARKS.start.load(Relaxed);
    let (lo, hi) = (to.max(start), to.saturating_add(n).min(start + len));
    if lo >= hi {
        return 0;
    }
    let adopted = ADOPTED.read().unwrap_or_else(|e| e.into_inner());
    let Some(a) = adopted.as_ref().filter(|a| a.start == start) else {
        return 0;
    };
    let first = ((lo - start) / 32) as usize;
    let end = ((hi - start).div_ceil(32) as usize).min(a.count);
    if first >= end {
        return 0;
    }
    if end - first >= CHUNK {
        let (mut lo, mut hi) = (first as u32, end as u32);
        let mut spans = a.spans.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((&start, &stop)) = spans.range(..=lo).next_back()
            && stop >= lo
        {
            if stop >= hi {
                return (end - first) as u64;
            }
            spans.remove(&start);
            lo = start;
        }
        while let Some((&start, &stop)) = spans.range(lo..=hi).next() {
            spans.remove(&start);
            hi = hi.max(stop);
        }
        spans.insert(lo, hi);
        return (end - first) as u64;
    }
    for chunk in first / CHUNK..=(end - 1) / CHUNK {
        let lo = (chunk * CHUNK).max(first);
        let hi = ((chunk + 1) * CHUNK).min(end);
        for slot in &a.slots[lo..hi] {
            slot.store(1, Release);
        }
        a.chunks[chunk].store(1, Release);
    }
    (end - first) as u64
}

/// Our own calls' marks since the last line.
static MARKED_BY_US: AtomicU64 = AtomicU64::new(0);
/// Since the last line: slots taken, takings, nanoseconds taking.
static TAKEN: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
/// Since the last line, of the fallback: pages looked at whole; nanoseconds.
pub(crate) static CHECKED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// Since the start: slots taken, of them marked by our calls; pages checked.
static ALL: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// With the frame line: what port #2 did per frame over `frames`.
pub(crate) fn line(frames: f64) {
    let [taken, takings, ns] = [0, 1, 2].map(|i| TAKEN[i].swap(0, Relaxed));
    let ours = MARKED_BY_US.swap(0, Relaxed);
    let [pages, check_ns] = [0, 1].map(|i| CHECKED[i].swap(0, Relaxed));
    let copies = [0, 1].map(|i| COPIES[i].swap(0, Relaxed));
    let title_copies = [0, 1].map(|i| TITLE_COPIES[i].swap(0, Relaxed));
    ALL[0].fetch_add(taken, Relaxed);
    ALL[1].fetch_add(ours, Relaxed);
    ALL[2].fetch_add(pages, Relaxed);
    if checking() {
        tracing::info!(
            "renderer port 2: slots read since the start (of them the heap's record otherwise in the copy; a record only in the copy): {:?}",
            PARTS.each_ref().map(|p| p.each_ref().map(|c| c.load(Relaxed)))
        );
    }
    if !working() {
        tracing::info!("renderer port 2: not working, no store of the title's was patched");
        return;
    }
    tracing::info!(
        "renderer port 2 per frame: {:.0} slots told ({:.0} individual host marks, {} patched stores active) in {:.1} takings, {:.3} ms taking; \
         of the title's memcpy/memmove calls into the heap {:.0}, {:.0} records they marked; its own memcpy's table copies {:.0}, {:.0} slots they marked; fallback: {:.1} pages looked at whole, {:.2} ms; \
         since the start: {} slots told ({} by our calls), {} pages checked",
        taken as f64 / frames,
        ours as f64 / frames,
        IMAGE[2].load(Relaxed),
        takings as f64 / frames,
        ns as f64 / 1e6 / frames,
        copies[0] as f64 / frames,
        copies[1] as f64 / frames,
        title_copies[0] as f64 / frames,
        title_copies[1] as f64 / frames,
        pages as f64 / frames,
        check_ns as f64 / 1e6 / frames,
        ALL[0].load(Relaxed),
        ALL[1].load(Relaxed),
        ALL[2].load(Relaxed),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The marked heap is one for the process: its tests one at a time.
    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn marks_layout_is_what_the_stores_read() {
        assert_eq!(size_of::<Marks>(), victory_loader_marks_len());
        assert_eq!(std::mem::offset_of!(Marks, start), 0);
        assert_eq!(std::mem::offset_of!(Marks, len), 8);
        assert_eq!(std::mem::offset_of!(Marks, slots), 16);
        assert_eq!(std::mem::offset_of!(Marks, chunks), 24);
        assert_eq!(std::mem::offset_of!(Marks, shadow), 32);
    }

    /// `victory_loader::descriptor_sites::MARKS_LEN` (no dependency on the loader).
    fn victory_loader_marks_len() -> usize {
        40
    }

    /// A copy marks the slots it wrote a byte of in the marked heap, and
    /// nothing outside it.
    #[test]
    fn a_copy_marks_the_slots_it_wrote() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let start = 0x2000_0000u64;
        assert!(adopt_now(start, 1000));
        assert_eq!(mark_range(start + 32 * 10 + 16, 64), 3); // slots 10, 11, 12
        assert_eq!(mark_range(start - 64, 64), 0);
        assert_eq!(mark_range(start - 16, 32), 1); // slot 0
        assert_eq!(mark_range(start + 32 * 999, 4096), 1); // slot 999, the last
        assert_eq!(mark_range(start + 32 * 20, 0), 0);
        assert_eq!(take(start).unwrap(), [(0, 1), (10, 3), (999, 1)]);
        let_go(start);
        assert_eq!(mark_range(start, 32), 0);
    }

    /// Slots marked as the stores mark them, and by our calls, come out once
    /// each, as runs; outside the heap nothing is marked.
    #[test]
    fn marked_slots_are_taken_once_as_runs() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let start = 0x1000_0000u64;
        assert!(adopt_now(start, 1000));
        assert!(adopted(start) && !adopted(start + 32));
        let store = |slot: usize| {
            let a = ADOPTED.read().unwrap();
            let a = a.as_ref().unwrap();
            a.slots[slot].store(1, Release);
            a.chunks[slot / CHUNK].store(1, Release);
        };
        store(5);
        mark(start + 6 * 32 + 7);
        mark(start + 300 * 32);
        store(999);
        mark(start - 32);
        mark(start + 1000 * 32);
        assert_eq!(take(start).unwrap(), [(5, 2), (300, 1), (999, 1)]);
        assert_eq!(take(start).unwrap(), []);
        assert!(take(start + 32).is_none());
        let_go(start);
        mark(start + 5 * 32);
        assert!(take(start).is_none());
        assert_eq!(MARKS.len.load(Relaxed), 0);
    }
}
