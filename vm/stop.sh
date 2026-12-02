#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Shuts Windows down cleanly, waiting up to two minutes, then stops the TPM and network helpers.
set -euo pipefail
. "$(dirname "$0")/common.sh"

if vm_running; then
    python3 "$VM_HERE/qmp.py" powerdown
    for _ in $(seq 120); do
        [ -e "$VM_DIR/qemu.pid" ] && kill -0 "$(cat "$VM_DIR/qemu.pid")" 2>/dev/null || break
        sleep 1
    done
    if [ -e "$VM_DIR/qemu.pid" ] && kill -0 "$(cat "$VM_DIR/qemu.pid")" 2>/dev/null; then
        echo "Windows did not shut down within 2 minutes; stopping QEMU" >&2
        python3 "$VM_HERE/qmp.py" quit || true
    fi
fi
for helper in swtpm passt; do
    [ -e "$VM_DIR/$helper.pid" ] && kill "$(cat "$VM_DIR/$helper.pid")" 2>/dev/null || true
    rm -f "$VM_DIR/$helper.pid"
done
echo "The VM is stopped"
