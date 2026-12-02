#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Runs a PowerShell command in the VM, or opens a shell without arguments.
set -euo pipefail
. "$(dirname "$0")/common.sh"
vm_ssh "$@"
