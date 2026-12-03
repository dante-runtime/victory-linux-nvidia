# victory-linux-nvidia

**The VIctory Xbox Series runtime on Linux, tuned for NVIDIA RTX cards.**

This default branch, **`Kowalski`**, is the *unified-memory* build: the graphics card reads the title's memory
where the title wrote it, the way the console shares it, so nothing is copied back and forth every frame. It is
based on lobomfz's [VIctory-xmem](https://github.com/lobomfz/VIctory-xmem) and CrumblePaste's NVIDIA route (a
Vulkan layer that gives NVIDIA's own driver the unified memory xmem gets from a patched AMD driver), with our
NVIDIA work on top. The earlier copying build is on the [`linux`](https://github.com/dfmbrollins/victory-linux-nvidia/tree/linux)
branch, with its prebuilt releases.

> **No game files are included or distributed.** You need your own legal dump of the game.
> Never download a prebuilt "GTA VI PC" package: build from source.

[![Support on Ko-fi](https://img.shields.io/badge/Support%20on-Ko--fi-FF5E5B?logo=ko-fi&logoColor=white)](https://ko-fi.com/danf490581)

Development runs on paid AI tokens and long test sessions. If you'd like to help cover those costs,
you can [support the work on Ko-fi](https://ko-fi.com/danf490581). Everything here is and stays free:
donations buy nothing but time spent on the next fix.

**Experimental, and feature-frozen since 2026-12-02.** This is the build we keep as a working one: no more large
changes are planned here, fixes may still come. Test reports are welcome: what to collect is in
**[TESTING-UM-NVIDIA.md](TESTING-UM-NVIDIA.md)**.

---

## Where it stands (2026-12-02)

Test machine: Arch Linux, KDE Plasma (Wayland), AMD Ryzen 5 7600X, NVIDIA GeForce RTX 5070 12 GB (driver
620.73, resizable BAR on), 32 GB RAM. Series X profile, 1080p output, the 70 % city save, ray tracing off.

| | |
|---|---|
| City, the steady view after loading | **~45–48 ms a frame (~21–22 fps)**; it was 54–55 ms before the decal defragmenter's fix below |
| Start to the world | about a minute |
| System RAM | about 4.5 GB less than the copying build |
| VRAM | 11.2–11.6 GB of 12 |
| What limits the frame | the card, busy ~43–46 ms |

**A correction:** this table used to say 42–45 ms. That figure mixed in the idle camera, which starts after about
three minutes and shows a lighter scene. The figures above are of the steady view only; one run differs from the
next by about 2 ms.

**Working:** boot, menus, cutscenes, the world, no shader compiles during play once pipelines are warmed.

**Known issues**
- **A rare card fault while the world loads** (kernel log: `Xid 13 ... SKEDCHECK36_DEPENDENCE_COUNTER_UNDERFLOW`),
  45–50 s after the start: 2 of about 65 runs on our machine. Cause unknown. Start again.
- VRAM runs close to full on 12 GB cards.
- Do not boot with `iommu.passthrough=1`: the three runs we did with it had picture faults or flicker (black clothes,
  white car paint); they were gone on a normal boot. One machine, not studied further.
- One compute program (`2da4beb386509b77`, alpha resolve) is left out: NVIDIA's compiler crashes on it.
- The picture issues of the copying build that are not memory-related apply here too.
- The title's own frame watchdog no longer ends the game after a long stall (defused in the loader).

---

## What this branch changes over VIctory-xmem

| Change | Effect |
|---|---|
| The NVIDIA layer names vkd3d-proton's embedded (static) samplers in a fixed order on every device (`VICTORY_UM_SAMPLER_LIST`, set by `run.sh`) | NVIDIA's driver numbers embedded samplers in the order pipelines first name them and keeps that number in the compiled code and its caches' keys; vkd3d makes pipelines on several threads, so ~800 pipelines were compiled again at every start and their draws skipped until ready. Now: **no compiles during play, the world in about a minute** (was ~5), 45.4 → 42.6 ms, NVIDIA's compiler 34 % → 11 % of the CPU |
| The shader translator's wide loads on by default (`VICTORY_SHADER_OPT=63` leaves them out) | **2–4 ms less card time a frame** (two measured sessions), 8 % less pipeline compile time; picture unchanged |
| The decal heap's defragmenter runs as two console lanes a thread; wave64 programs get an exact form with "pair meetings" before any approximate one | The defragmenter fell from ~10 ms of card time to ~0 in the city, checked against a reference on the card; the frame **54–55 → 45–48 ms** |
| Ray walks end at their first node while ray tracing is off (`VICTORY_BVH_MISS=0` walks) | no work for rays nothing reads |
| Pixel programs keep the console's early depth test; half floats keep NaNs; `s_min`/`s_max` set SCC; heap samplers keep point mips; BC7 dictionary read as the title's library does | picture and correctness fixes |
| The title's frame watchdogs and hang handler defused | long stalls no longer end the game |
| The interface is drawn from its 4K layout at 1080p (`VICTORY_UI_PLANE=0` turns it off) | sharper interface |
| Mesh shaders store their outputs where the values are made | ~10 % less card time for those passes |
| xmem's `hw rt` and two residency follow-ups left out | they cost ~8.5 ms a frame on NVIDIA here |
| The layer's paged pools (for xmem's residency) | in, unused on this branch while residency is off |

**What we learned about the card's time** (for whoever takes it further; RTX 5070, city, ray tracing off)
- A GPU Trace of the city: of ~40 ms of timed work, compute is 19.5 ms and mesh draws 17 ms. Mesh draws make 82 % of
  what shaders read from system RAM, with 3.4 of 48 warp slots filled.
- The card pulls ~250 MB a frame over PCIe. Showing it ~200 MB of unchanging, read-only title memory from copies in
  its own memory took **2.6 ms** off the frame (standard error 0.13, both sides in one run). That is a measurement
  (`VICTORY_UM_HOT_LIST`, off), not a feature: nothing keeps the copies up to date, and taking memory that shaders
  can write ended a run with `Xid 109`.
- A thread that reads card memory all the time (`VICTORY_BUS_AWAKE=0`, off) took 3.2 ms off; the reason is not known.
- `VICTORY_AB=<seconds>,<switch>` flips a switch while the game runs and logs each phase's frame times and draws:
  one run measures both sides, which the 2 ms between runs otherwise hide.

---

## Quick start

You need: an NVIDIA RTX card with driver 590 or later and resizable BAR on, Linux, Wine 11 (or Proton), the
build tools `setup.sh` names, and your own dump.

```sh
./setup.sh                                     # builds vkd3d-proton, the NVIDIA layer, a wineserver and the runtime
echo 'GAME=/path/to/your/dump' > run.conf
./run.sh shaders                               # translate the title's shaders (minutes)
./run.sh warm                                  # make every pipeline ahead (~40 min the first time)
./run.sh play
```

**After updating:** `./setup.sh`, `./run.sh shaders`, then `./run.sh warm` once: pipelines made by an older build
are not reused. Saves, caches and logs stay in `local/`.

Settings go after the mode, or in `run.conf`:

| Setting | Effect |
|---------|--------|
| `CONSOLE=series-s` | Series S profile |
| `VICTORY_OUTPUT=2560x1440` | Render size |
| `VICTORY_FULLSCREEN=1` | Borderless full screen |
| `VICTORY_BVH_BUILDER=0` | No ray tracing (recommended on NVIDIA for now) |
| `VICTORY_BVH_MISS=0` | Ray walks read the structures even with the builder off (set for you when `VICTORY_BVH_BUILDER=1`) |
| `VICTORY_SKIP_BINK=1` | Skip the movies that play once (logos, intro) |
| `MUTE=1` | No sound |

How the NVIDIA layer works and what it relies on: [nvidia/README.md](nvidia/README.md). xmem's own README
(AMD setup, patches): [docs/README-xmem.md](docs/README-xmem.md).

---

## Credits

- **[VIctory-xmem](https://github.com/lobomfz/VIctory-xmem)** (lobomfz and contributors): the unified-memory
  build this branch is, and everything it carries.
- **CrumblePaste**: the NVIDIA route (the Vulkan layer in `nvidia/um-layer`).
- **[dakisback2/VIctory-Nvidia-Linux](https://github.com/dakisback2/VIctory-Nvidia-Linux)** (dakisback2): NVIDIA
  translator and barrier work being ported here (wide loads first).
- **[VIctory](https://github.com/Marvisak/VIctory)** by Marvisak and contributors, through avatarmanz, fxceless,
  DexNom, Belobug, FQY55kai, myokex, triippywhale, trustno1-coder, PastiiJay, Geckomacabre, cxy0072019-sketch and
  others (see [docs/README-xmem.md](docs/README-xmem.md)); and [cool_fox](https://github.com/DoubleGhosty/cool_fox),
  the base of the `linux` branch, whose credits are on that branch.
- Fixes taken over with their authors named in the commits: illuminatedfellow, 0xkn0wh3r3, DexNom, Jojonobody2,
  Not4Eric, and Richard ([Darner](https://codefloe.com/TrustNo1/Darner)), among others.
- **Strauberry** ([VKtory-NV](https://git.disroot.org/strauberry/VKtory-NV)): the measuring methods (hardware counters,
  GPU Trace as text, both sides of a comparison in one run).
- The community testers whose reports and logs pointed at the problems.

## License

GPL-3.0-or-later ([LICENSE](LICENSE)); the Vulkan layer in `nvidia/um-layer` is MIT. This project contains no
game code or assets and is not affiliated with or endorsed by Rockstar Games, Take-Two Interactive or Microsoft.
