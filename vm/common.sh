# SPDX-License-Identifier: GPL-3.0-only
# Shared settings for the Windows test VM. Sourced by the other vm/ scripts.

VM_DIR=${VBASH_VM_DIR:-$HOME/vm/vbash-win}
VM_SSH_PORT=2222
# VNC display :91 is port 5991, on localhost only.
VM_VNC=127.0.0.1:91
VM_USER=vbash
VM_KEY=$VM_DIR/id_ed25519
VM_QMP=$VM_DIR/qmp.sock
export VM_QMP
VM_HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)

vm_running() { [ -S "$VM_QMP" ] && python3 "$VM_HERE/qmp.py" query-status >/dev/null 2>&1; }
# Succeeds when the pid file $1 names a live process whose command name starts with $2 (a stale file may hold a reused pid).
vm_pid_is() {
    local pid
    pid=$(cat "$1" 2>/dev/null) || return 1
    case $(cat "/proc/$pid/comm" 2>/dev/null) in "$2"*) return 0 ;; esac
    return 1
}
# Stops the helper $1 (swtpm, passt) named by its pid file, if that process is still the helper, and removes the file.
vm_kill_helper() {
    if vm_pid_is "$VM_DIR/$1.pid" "$1"; then kill "$(cat "$VM_DIR/$1.pid")" 2>/dev/null || true; fi
    rm -f "$VM_DIR/$1.pid"
}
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
