#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Shuts Windows down cleanly, waiting up to two minutes, then stops the TPM and network helpers.
set -euo pipefail
. "$(dirname "$0")/common.sh"

if vm_running; then
    python3 "$VM_HERE/qmp.py" powerdown
    for _ in $(seq 120); do
        vm_pid_is "$VM_DIR/qemu.pid" qemu-system || break
        sleep 1
    done
fi
if vm_pid_is "$VM_DIR/qemu.pid" qemu-system; then
    echo "Windows did not shut down; stopping QEMU" >&2
    if vm_running; then python3 "$VM_HERE/qmp.py" quit || true; else kill "$(cat "$VM_DIR/qemu.pid")" 2>/dev/null || true; fi
    for _ in $(seq 10); do
        vm_pid_is "$VM_DIR/qemu.pid" qemu-system || break
        sleep 1
    done
    if vm_pid_is "$VM_DIR/qemu.pid" qemu-system; then echo "QEMU is still running (pid $(cat "$VM_DIR/qemu.pid"))" >&2; exit 1; fi
fi
for helper in swtpm passt; do
    vm_kill_helper "$helper"
done
echo "The VM is stopped"
