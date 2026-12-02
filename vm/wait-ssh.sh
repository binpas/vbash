#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Waits until SSH into the VM works, up to the given number of minutes (default 5).
set -euo pipefail
. "$(dirname "$0")/common.sh"

deadline=$(( $(date +%s) + ${1:-5} * 60 ))
until vm_ssh 'exit 0' 2>/dev/null; do
    [ "$(date +%s)" -lt "$deadline" ] || { echo "No SSH within ${1:-5} minutes" >&2; exit 1; }
    sleep 10
done
echo "SSH is up"
