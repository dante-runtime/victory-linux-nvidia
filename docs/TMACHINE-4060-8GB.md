# 8 GB RTX 4060 profile: 30 fps in the city

Measured on `tmachine`: i5-14400F (16 threads, 10 cores), RTX 4060 8 GB, NVIDIA
620.85.02, Arch/CachyOS kernel, wine-11.22, this repository's `linux` branch at
`70e32fb`, game build 1.0.2.1.

Source-built `victory.exe` (portable x86-64 via cargo-xwin). The prebuilt release
binary is compiled for AVX-512 and dies on this CPU with
`unhandled exception 0xc000001d` — that is why this rig builds from source.

## The profile

```sh
export RESOLUTION=720p              # output 1280x720; the window is scaled to the panel
export FPS=30                       # the game's own cap
export VICTORY_RENDER_SCALE=0.5     # 640x360 internal, upscaled to the output
export VICTORY_THIN_THREADS=4       # was 6 (nproc>12); 10 cores, not 16
export VICTORY_WIDE_WORKERS=4       # was 6
export VICTORY_CARD_BUFFERS_MB=1024 # author's 10-14 GB value is 1536
export VICTORY_CARD_WINDOWS_MB=512  # author's is 1024
export VICTORY_VRAM_BUDGET_MB=7000  # cap; never under 4096
```

Everything else is play.sh's default set, including `VICTORY_RAYS=1` and
`VICTORY_HAIR=1`. Do not turn those two off; see below.

## Measured runs

All figures are the mean of the last ten frame lines over 200 draws, in the
opening prison scene at ~4,600-4,850 draws/frame.

| Output | Render | Rays/Hair | Threads | fps | ms/frame |
|---|---|---|---|---|---|
| 1080p | 2/3 | on | 6/6 | 14.2 | 70.5 |
| 1080p | 0.5 | off | 6/6 | 22.4 | 44.8 |
| 1080p | 0.5 | on | 4/4 | 24.8 | 40.4 |
| 720p | 0.5 | off | 6/6 | 28.3 | 35.4 |
| 720p | 0.5 | off | 4/4 | 29.9 | 33.5 |
| 720p | 0.5 | on | 4/4 | **29.1-29.4** | 34.4 |

VRAM peaks at 7,849 of 8,188 MiB in every one of these. There is no headroom to
spend; 7,000 MB is the budget the runtime is given, and the rest is driver and
desktop.

## What actually moved the needle

1. **Helper-thread count.** The frame is CPU-bound: the frame line reads
   `34.6 ms/frame (28.9 preparing: ...)`, and `top` shows ~10.7 of 16 threads
   busy with one title thread pinned at 98%. Cutting `VICTORY_THIN_THREADS` and
   `VICTORY_WIDE_WORKERS` from 6 to 4 gave 28.3 -> 29.9 fps. The `nproc > 12`
   rule assumes real threads; a 6P+4E i5 has ten cores and six helpers starve
   the title's own thread.
2. **Render scale and output size together.** Render scale alone is not enough;
   1080p output at 0.5 render is still 5 fps slower than 720p output at 0.5,
   because the CPU-side prepare and copy cost tracks the output surface.
3. **Not more card buffers.** `VICTORY_CARD_BUFFERS_MB=1536` +
   `VICTORY_CARD_WINDOWS_MB=1024` + `VICTORY_TEXTURE_ROOM_PERCENT=85` measured
   26.8 fps — worse than 28.3. The budget cap keeps VRAM at the wall either way,
   so the extra buffers are paid for out of texture residency.

## Knobs that are visual, not free

- `VICTORY_RAYS=0` replaces the title's traced light with a per-frame ambient
  estimate. Shadows then flicker, visibly from across a room.
- `VICTORY_HAIR=0` drops the hair and skinning passes: characters render bald.
- Both together cost only ~0.5 fps at this profile (29.4 -> 29.9), so leave them
  on. On this card the frame is CPU-bound; those two are GPU work.

## Fullscreen

This build has no `VICTORY_FULLSCREEN`; the window is whatever `VICTORY_OUTPUT`
says, fitted inside the work area and decorated. Force it with a KWin rule on
`wmclass=victory.exe victory.exe`:

```ini
decorationpolicy=none
decorationpolicyrule=2
fullscreen=true
fullscreenrule=2
screen=3
screenrule=2
```

`fullscreenrule=2` (Force) is required; "Apply initially" is undone when the
client re-asserts its size on the next configure.

## Unattended runs (input)

`VICTORY_KEYS=<seconds>:<key>,...` is the only input that works without a human
at the keyboard. Live synthetic input from a uinput device does not reach the
title — the runtime gates keystrokes behind a focus check that never passes under
Wine/Wayland. Two consequences:

- The key windows are relative to the runtime's first input poll, not process
  start, so a slower boot silently swallows early presses. Alternate
  `Down`/`Enter` every ~8 s over several minutes instead of scripting exact
  moments.
- A connected gamepad suppresses the keyboard's stand-in pad; the scripted keys
  then press nothing. The title listens to the pad it started with.

## The 0.5 floor is validation, not a limit (2026-12-09, later)

`parse_render_scale` in `crates/victory-loader/src/resolution.rs` accepted only
0.5-1.0. That filter, not the upscaler, is what kept the frame rate down: the
title's own upscaler takes any scale at +0x90 and the patch writes it straight
in. Widening the filter to 0.25-1.0 (this branch) measured:

| Output | Render | UI | fps |
|---|---|---|---|
| 1280x720 | 0.5 | scaled 1.5x by the compositor, too large | 28.9 |
| 1920x1080 | 0.5 | correct | 24.8 |
| 1920x1080 | 0.4 | correct | 27.6 |
| 1920x1080 | 0.3 | correct | **29.1** (peak 30.0) |

So 1080p output at 0.3 gives both a correctly-sized HUD and the cap. The price
is a 576x324 3D buffer: soft, and thin geometry shimmers more than at 0.5. The
load log confirms what was applied: `the title's own upscaler's render scale
(0.3) ... Done`.

**Ceiling that does not move.** The title's largest render size (+0x94,
`max(2/3, scale)`) stays at 2/3 whatever is asked, and there is no patch site
for it in this fork, so scales under 2/3 shrink the upscaler's input only. That
is why 0.5 -> 0.3 bought 3.2 fps and not the 2.8x the pixel count suggests.

## Letting it fill the card wedges the GPU

A run at 1664x936 with the VRAM budget saturated ended with `no card copy for a
title buffer of 64 KiB: the card has 5306 MB in use of a budget of 5306 MB`,
then the driver went: `nvidia-modeset/kthread_q`, `kwin_wayland`, `vesktop`,
`rustdesk` and even `nvidia-smi` in `D` state, CPU mostly idle, SSH still fine.
Killing the game did not release it. Only a reboot clears it. Keep the budget
at 6,500 MB or below and do not raise the output size while the frame line
reports copies climbing.

## Keeping the wedge from taking the desktop (linux/tools/vram-guard.py)

The card's exhaustion is survivable; the wedged desktop is not. The guard runs
beside the title and ends it on the first sign that the driver is failing,
before the allocator drags `nvidia-modeset/kthread_q` and `kwin_wayland` into
`D` state with it.

```sh
python3 linux/tools/vram-guard.py --nvrm --limit-mb 8000 --count 3 --interval 1 \
    --log "$VICTORY_LINUX_WORK/logs/vram-guard.log"
```

Four tripwires, each with its own exit code, so a tripped run says why:

| signal | exit | why it is the right one |
|---|---|---|
| new `NV_ERR_NO_MEMORY` / `Xid` line in the kernel log (`--nvrm`) | 5 | the earliest reliable sign; the driver says it is out of memory before anything hangs |
| `nvidia-smi` query slower than `--slow` (2 s) | 4 | the allocator is already thrashing inside the driver |
| `nvidia-smi` failing 3 readings running | 3 | the driver has stopped answering |
| real usage at `--limit-mb` for `--count` readings | 2 | a runaway that has not reached the driver yet |

An absolute threshold alone is useless here: healthy runs on this rig sit at
7,849 of 8,188 MB, and the run that wedged was not above that at its last
readable sample. The kernel-log and latency signals are the ones that fire.

Tested against stubs for all five paths (trip, quiet exit, blind driver, slow
query, driver OOM line); the launcher starts it with `--nvrm` and
`VICTORY_VRAM_BUDGET_MB` now defaults to 6,000 to leave the driver headroom for
its own allocations. What it cannot do is save a wedge that happens between two
samples: userspace has no earlier signal than the kernel's first OOM line.

## The freeze is an NVIDIA bug with a fix (PR #1542)

The wedge is not this title wearing the card out; it is a bug in the open kernel
modules, and it reproduces on exactly this configuration (620.85.02,
7.3.7-cachyos, KDE Wayland, Proton).

In `src/nvidia/src/kernel/rmapi/mapping_list.c`, `intermapRegisterDmaMapping`
inserts the object's node into the device-wide `DevMemoryTable` on the first DMA
mapping, and `intermapDelDmaMapping` removes it on the last. When a *second*
mapping fails to register (overlapping address range), the error path calls
`btreeUnlink` on that node unconditionally - even though an earlier, still-live
mapping is what put it there. The object keeps mappings while its table entry is
gone, and removing the last mapping later unlinks a node that no longer exists:
a general protection fault inside the driver, or a cycle in the btree whose
lookup never terminates *while holding the RM lock*. Every GPU client blocks in
`D` and the desktop never repaints.

PR NVIDIA/open-gpu-kernel-modules#1542 tracks whether the node was actually
inserted (`bDevMemoryTableNodeInserted`) and unlinks only then. The reporter ran
12 hours of gameplay on 620.85.02 with it applied: 21 mapping failures, no
freezes. `linux/tools/fix-nvrm-mapping.sh` applies it to the installed DKMS
tree, rebuilds and installs the module for the running kernel, and refuses to
touch the proprietary driver (whose `mapping_list.c` is not available to build).

Verify after the reboot: `Failed to insert new mapping node` may still appear in
dmesg during a long session - that is the bug's precondition, and the machine
should now survive it. The old behaviour was the desktop dying right after it.

### Correction: on this box the module is CachyOS-built, and 580 avoids the bug entirely

This machine runs the CachyOS kernel packages that build the NVIDIA module
themselves (`linux-cachyos-nvidia-open`, `linux-cachyos-eac-nvidia-open`), signed
by CachyOS because the EAC boot runs `module.sig_enforce=1`. Consequences:

- `fix-nvrm-mapping.sh` (DKMS route) does not apply here, and swapping in
  `nvidia-open-dkms` is a verified dead end (arch-secure-boot-eac: Arch's DKMS
  package `Conflicts: NVIDIA-MODULE`, which the CachyOS kernel package provides).
- Rebuilding the kernel package locally is worse: the kernel itself would no
  longer carry the CachyOS EAC signature, and `eac-status` fails on exactly that.

Checked the driver sources directly instead:

| driver | `DevMemoryTable` refs in `mapping_list.c` | unlink on the mapping-failure path |
|---|---|---|
| 620.85.02 | 5 | yes - unconditional, the bug |
| 580.196.11, 580.178.04 | 2 (enumeration only) | none - the path just frees the node and returns |

So the **580 branch cannot hit this bug**: the per-object node insertion that
620 gets wrong does not exist there. CachyOS publishes the 580 pair signed
(`nvidia-580xx-utils`, `linux-cachyos-eac-nvidia-580xx`), which keeps Secure Boot
and EAC valid with no local signing and no kernel build. That is the
package-managed fix; carrying PR #1542 is the option for staying on 620, and it
needs CachyOS to ship it (upstream #1542 is still open, unmerged).
