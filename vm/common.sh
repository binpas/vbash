# SPDX-License-Identifier: GPL-3.0-only
# Shared settings for the Windows test VM. Sourced by the other vm/ scripts.

VM_DIR=${VBASH_VM_DIR:-$HOME/vm/vbash-win}
VM_SSH_PORT=2222
# VNC display :91 is port 5991, on localhost only.
VM_VNC=127.0.0.1:91
VM_USER=vbash
VM_KEY=$VM_DIR/id_ed25519
VM_QMP=$VM_DIR/qmp.sock
VM_HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)

vm_running() { [ -S "$VM_QMP" ] && python3 "$VM_HERE/qmp.py" query-status >/dev/null 2>&1; }
# DNS servers the guest uses (passt cannot hand it this machine's systemd-resolved stub).
VM_DNS=${VBASH_VM_DNS:-192.168.4.2 192.168.4.3}

vm_ssh() {
    ssh -i "$VM_KEY" -p "$VM_SSH_PORT" -o IdentitiesOnly=yes -o StrictHostKeyChecking=no -o UserKnownHostsFile="$VM_DIR/known_hosts" \
        -o ConnectTimeout=5 -o LogLevel=ERROR "$VM_USER@127.0.0.1" "$@"
}

vm_scp() {
    scp -i "$VM_KEY" -P "$VM_SSH_PORT" -o IdentitiesOnly=yes -o StrictHostKeyChecking=no -o UserKnownHostsFile="$VM_DIR/known_hosts" \
        -o LogLevel=ERROR "$@"
}
