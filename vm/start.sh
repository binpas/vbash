#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Starts the Windows VM in the background. Extra arguments go to QEMU (create.sh adds the install media).
# The guest reaches the internet through passt but not this machine's own services; SSH is on 127.0.0.1:2222,
# the screen on VNC 127.0.0.1:5991.
set -euo pipefail
. "$(dirname "$0")/common.sh"

if vm_running; then echo "The VM is already running"; exit 0; fi
[ -e "$VM_DIR/disk.qcow2" ] || { echo "No VM in $VM_DIR: run vm/create.sh first" >&2; exit 1; }
# Helpers left by a VM that stopped without vm/stop.sh (a crash, a QMP quit) would hold the SSH port.
for helper in swtpm passt; do
    [ -e "$VM_DIR/$helper.pid" ] && kill "$(cat "$VM_DIR/$helper.pid")" 2>/dev/null || true
    rm -f "$VM_DIR/$helper.pid"
done
rm -f "$VM_DIR"/{swtpm,passt,qmp}.sock

swtpm socket --tpm2 --tpmstate dir="$VM_DIR/tpm" --ctrl type=unixio,path="$VM_DIR/swtpm.sock" \
    --daemon --pid file="$VM_DIR/swtpm.pid" --log file="$VM_DIR/swtpm.log"
# The guest resolves through $VM_DNS; --no-map-gw keeps this machine's loopback services out of reach.
dns=()
for server in $VM_DNS; do dns+=(-D "$server"); done
passt --socket "$VM_DIR/passt.sock" --pid "$VM_DIR/passt.pid" --no-map-gw -t "127.0.0.1/$VM_SSH_PORT:22" \
    "${dns[@]}" -q >"$VM_DIR/passt.log" 2>&1

# The daemons log to files, so they never hold the caller's output open.
if ! qemu-system-x86_64 -name vbash-win \
    -machine q35,accel=kvm -cpu host,hv_relaxed,hv_spinlocks=0x1fff,hv_vapic,hv_time -smp 8 -m 16G \
    -drive if=pflash,format=raw,readonly=on,file=/usr/share/edk2/x64/OVMF_CODE.4m.fd \
    -drive if=pflash,format=raw,file="$VM_DIR/OVMF_VARS.4m.fd" \
    -chardev socket,id=chrtpm,path="$VM_DIR/swtpm.sock" -tpmdev emulator,id=tpm0,chardev=chrtpm -device tpm-tis,tpmdev=tpm0 \
    -drive if=none,id=disk0,format=qcow2,file="$VM_DIR/disk.qcow2",discard=unmap \
    -device ide-hd,drive=disk0,bus=ide.0,bootindex=0 \
    -netdev stream,id=net0,server=off,addr.type=unix,addr.path="$VM_DIR/passt.sock" -device e1000e,netdev=net0 \
    -device qemu-xhci -device usb-tablet \
    -vga std -display none -vnc "$VM_VNC" \
    -rtc base=utc \
    -qmp "unix:$VM_QMP,server=on,wait=off" \
    -daemonize -pidfile "$VM_DIR/qemu.pid" "$@" </dev/null >"$VM_DIR/qemu.log" 2>&1; then
    grep -v atspi "$VM_DIR/qemu.log" >&2
    exit 1
fi
echo "The VM is running (VNC $VM_VNC)"
