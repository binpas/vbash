#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Creates the Windows VM and starts the hands-off install: vm/create.sh WINDOWS.ISO
# The install takes about 20 minutes; vm/wait-ssh.sh returns once setup.ps1 has enabled SSH.
set -euo pipefail
. "$(dirname "$0")/common.sh"

iso=$(realpath "${1:?usage: vm/create.sh WINDOWS.ISO}")
[ -e "$VM_DIR/disk.qcow2" ] && { echo "$VM_DIR already holds a VM; remove it first" >&2; exit 1; }
# Btrfs: copy-on-write and checksums break under QEMU disk I/O (csum failures read back as I/O errors in
# the guest), so files created here skip both. No effect on other filesystems.
mkdir -p "$VM_DIR"
chattr +C "$VM_DIR" 2>/dev/null || true
mkdir -p "$VM_DIR/tpm"

[ -e "$VM_KEY" ] || ssh-keygen -q -t ed25519 -N '' -C vbash-vm -f "$VM_KEY"
qemu-img create -q -f qcow2 "$VM_DIR/disk.qcow2" 160G
cp /usr/share/edk2/x64/OVMF_VARS.4m.fd "$VM_DIR/OVMF_VARS.4m.fd"

# The answer stick: Windows Setup reads autounattend.xml from the root of removable drives.
stick=$VM_DIR/answer.img
rm -f "$stick"
truncate -s 32M "$stick"
mkfs.fat -n VBASHSETUP "$stick" >/dev/null
cp "$VM_KEY.pub" "$VM_DIR/authorized_keys"
mcopy -i "$stick" "$VM_HERE/autounattend.xml" "$VM_HERE/setup.ps1" "$VM_DIR/authorized_keys" ::/

"$VM_HERE/start.sh" \
    -drive if=none,id=cd0,media=cdrom,readonly=on,file="$iso" -device ide-cd,drive=cd0,bus=ide.1,bootindex=1 \
    -drive if=none,id=stick,format=raw,file="$stick" -device usb-storage,drive=stick,removable=on

# The Windows DVD waits for a key before it boots: press space for a while.
for _ in $(seq 20); do python3 "$VM_HERE/qmp.py" keys spc >/dev/null 2>&1 || true; sleep 1; done
echo "Windows is installing; follow it with: python3 vm/qmp.py screendump shot.png"
