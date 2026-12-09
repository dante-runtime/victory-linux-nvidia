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
