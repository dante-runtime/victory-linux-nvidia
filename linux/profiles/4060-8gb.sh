#!/usr/bin/env bash
# 8 GB RTX 4060 (i5-14400F, 16 threads / 10 cores): 30 fps in the city.
# Measured 2026-12-09; see docs/TMACHINE-4060-8GB.md for the runs behind it.
#
#   source linux/profiles/4060-8gb.sh
#   DUMP=/path/to/dump linux/play.sh
#
# Everything here is still overridable: export a value first and it wins.

export RESOLUTION="${RESOLUTION:-720p}"
export FPS="${FPS:-30}"
export VICTORY_RENDER_SCALE="${VICTORY_RENDER_SCALE:-0.5}"
export VICTORY_THIN_THREADS="${VICTORY_THIN_THREADS:-4}"
export VICTORY_WIDE_WORKERS="${VICTORY_WIDE_WORKERS:-4}"
export VICTORY_CARD_BUFFERS_MB="${VICTORY_CARD_BUFFERS_MB:-1024}"
export VICTORY_CARD_WINDOWS_MB="${VICTORY_CARD_WINDOWS_MB:-512}"
export VICTORY_VRAM_BUDGET_MB="${VICTORY_VRAM_BUDGET_MB:-7000}"

# Leave VICTORY_RAYS and VICTORY_HAIR at their defaults (on). Turning them off
# buys ~0.5 fps on this rig and costs correct shadows and hair.
