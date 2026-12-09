#!/usr/bin/env bash
# fix-nvrm-mapping.sh -- apply NVIDIA PR #1542 to the installed open kernel
# modules, so a failed DMA mapping cannot take the whole desktop into D state.
#
# The bug (NVIDIA/open-gpu-kernel-modules, mapping_list.c): when registering a
# DMA mapping fails, intermapRegisterDmaMapping unlinks the object's
# DevMemoryTable node unconditionally — even when that node was inserted by an
# earlier, still-live mapping. Removing the last mapping later unlinks a node
# that is already gone: a general protection fault, or a cycle in the btree
# that spins forever holding the RM lock. Everything on the GPU blocks.
#
#   ./fix-nvrm-mapping.sh                 # detect, patch, rebuild, install
#   ./fix-nvrm-mapping.sh --dry-run       # report only
#   ./fix-nvrm-mapping.sh --dkms-source DIR
#
# Re-run safe: detects the guard and does nothing.
set -uo pipefail

DRY=0
SRC=""
while [ $# -gt 0 ]; do
  case "$1" in
    --dry-run) DRY=1 ;;
    --dkms-source) SRC="${2:-}"; shift ;;
    -h|--help) sed -n '2,20p' "$0"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
  shift
done

say() { printf '==> %s\n' "$*"; }
warn() { printf 'warning: %s\n' "$*" >&2; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }

# --- what is loaded -----------------------------------------------------------
VFILE="${NV_VERSION_FILE:-/proc/driver/nvidia/version}"
[ -r "$VFILE" ] || die "$VFILE missing: is the NVIDIA driver loaded?"
VER_LINE="$(head -2 "$VFILE" | tr '\n' ' ')"
KVER="${NV_KVER:-$(cat /sys/module/nvidia/version 2>/dev/null || echo unknown)}"
say "driver: $KVER"
if ! grep -qi "open kernel module" "$VFILE" 2>/dev/null; then
  warn "this is the PROPRIETARY driver: mapping_list.c is not available, this patch cannot be built into it."
  warn "PR #1542 applies to the open kernel modules (package nvidia-open-dkms). Nothing changed."
  exit 1
fi

# --- find the source tree -----------------------------------------------------
if [ -z "$SRC" ]; then
  for d in /var/lib/dkms/nvidia-open/"$KVER"/source /var/lib/dkms/nvidia-open*/"$KVER"/source; do
    [ -f "$d/src/nvidia/src/kernel/rmapi/mapping_list.c" ] && { SRC="$d"; break; }
  done
fi
if [ -z "$SRC" ] || [ ! -f "$SRC/src/nvidia/src/kernel/rmapi/mapping_list.c" ]; then
  cat >&2 <<'EOF'
error: no DKMS source tree for the installed version.

  pacman -Q nvidia-open | grep -q dkms && echo "dkms package present"

If the box runs the prebuilt `nvidia-open` package, swap it for the DKMS one so
the module can be built with this patch:

  sudo pacman -S nvidia-open-dkms nvidia-utils lib32-nvidia-utils

Then re-run this script. (With Secure Boot on, the DKMS modules must be signed;
see /etc/dkms/framework.conf and `mokutil --sb-state`.)
EOF
  exit 3
fi
say "dkms source: $SRC"

TARGET="$SRC/src/nvidia/src/kernel/rmapi/mapping_list.c"
if grep -q "bDevMemoryTableNodeInserted" "$TARGET"; then
  say "already patched (guard present) - nothing to do"
  exit 0
fi

# --- apply, idempotently ------------------------------------------------------
PATCH="$(mktemp)"; trap 'rm -f "$PATCH"' EXIT
cat > "$PATCH" <<'EOF'
--- a/src/nvidia/src/kernel/rmapi/mapping_list.c
+++ b/src/nvidia/src/kernel/rmapi/mapping_list.c
@@ -175,6 +175,7 @@
     NV_STATUS             rmStatus = NV_OK;
     PNODE                 pNode;
     NvU64 alignment = 0;
+    NvBool                bDevMemoryTableNodeInserted = NV_FALSE;
 
     //
     // OS46_FLAGS_DMA_UNICAST_REUSE_ALLOC asked for one more mapping of a VA that
@@ -255,6 +256,7 @@
         pVirtualMemory->devMemoryTableNode.Data = pVirtualMemory;
 
         NV_ASSERT_OK_OR_RETURN(btreeInsert(&pVirtualMemory->devMemoryTableNode, &pDevice->DevMemoryTable));
+        bDevMemoryTableNodeInserted = NV_TRUE;
     }
 
     // register the 'dmaOffset' list itself
@@ -265,7 +267,10 @@
                   "Failed to insert new mapping node for range 0x%llX-0x%llX!\n",
                   pNode->keyStart, pNode->keyEnd);
         DBG_BREAKPOINT();
-        btreeUnlink(&pVirtualMemory->devMemoryTableNode, &pDevice->DevMemoryTable);
+        if (bDevMemoryTableNodeInserted)
+        {
+            btreeUnlink(&pVirtualMemory->devMemoryTableNode, &pDevice->DevMemoryTable);
+        }
         portMemFree(pNode);
         return rmStatus;
     }
EOF

cd "$SRC" || die "cannot enter $SRC"
if ! patch -p1 --dry-run -s -f < "$PATCH" >/dev/null 2>&1; then
  die "the patch does not apply to this source tree (already patched differently, or another version)"
fi
if [ "$DRY" = 1 ]; then
  say "dry run: patch applies cleanly; not touching the tree"
  exit 0
fi
patch -p1 -s -f < "$PATCH" || die "patch failed"
say "patched $TARGET"

# --- rebuild ------------------------------------------------------------------
DKMS_VER="$(dkms status nvidia-open 2>/dev/null | sed -n 's/^nvidia-open\/\([^,]*\),.*/\1/p' | head -1)"
[ -n "$DKMS_VER" ] || die "dkms does not know nvidia-open (dkms status is empty)"
say "dkms build $DKMS_VER for kernel $(uname -r)"
dkms remove -k "$(uname -r)" nvidia-open/"$DKMS_VER" >/dev/null 2>&1 || true
dkms install -k "$(uname -r)" nvidia-open/"$DKMS_VER" || die "dkms install failed (module signing? see /etc/dkms/framework.conf)"
modinfo -F version nvidia 2>/dev/null | sed 's/^/==> installed module version: /'
say "done. Reboot to load it, then confirm with: cat /proc/driver/nvidia/version"
say "after the reboot, a wedged run would show 'Failed to insert new mapping node' in dmesg WITHOUT the desktop freezing"
