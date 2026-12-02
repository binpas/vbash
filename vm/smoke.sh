#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Runs the GitHub smoke test on the VM's desktop: vm/smoke.sh [--warm] [--exe 'C:\path\vbash.exe'] [--patch NAME]
# Starts from an empty GStreamer registry like a new CI runner; --warm keeps the VM's cached one. The default exe
# is the last vm/build.sh output; --patch opens examples/NAME.vbash from the built commit. Prints the result and
# saves a screenshot of the window to build/vm-smoke.png.
set -euo pipefail
. "$(dirname "$0")/common.sh"
cd "$VM_HERE/.."

flags=''
while [ $# -gt 0 ]; do
    case $1 in
        --warm) flags+=' -WarmGStreamer' ;;
        --exe) flags+=" -Exe $2"; shift ;;
        --patch) flags+=" -Patch C:\\vbash\\src\\examples\\$2.vbash"; shift ;;
        *) echo "usage: vm/smoke.sh [--warm] [--exe 'C:\\path\\vbash.exe'] [--patch NAME]" >&2; exit 2 ;;
    esac
    shift
done
# The Start menu opens at first logon and would cover the window in the screenshot.
python3 "$VM_HERE/qmp.py" keys esc
# SSH sessions run outside the desktop, so a scheduled task starts the test in the logged-in session.
printf 'powershell -NoProfile -ExecutionPolicy Bypass -File C:\\vbash\\smoke.ps1%s\r\n' "$flags" > "$VM_DIR/smoke.cmd"
vm_scp "$VM_HERE/smoke.ps1" "$VM_DIR/smoke.cmd" "$VM_USER@127.0.0.1:C:/vbash/"
vm_ssh 'Remove-Item C:\vbash\smoke.done, C:\vbash\smoke.log -ErrorAction SilentlyContinue
schtasks /create /tn vbash-smoke /tr C:\vbash\smoke.cmd /sc once /st 00:00 /it /f | Out-Null
schtasks /run /tn vbash-smoke | Out-Null'

shot=''
for _ in $(seq 120); do
    log=$(vm_ssh 'if (Test-Path C:\vbash\smoke.log) { Get-Content C:\vbash\smoke.log }; if (Test-Path C:\vbash\smoke.done) { "DONE" }' 2>/dev/null || true)
    if [ -z "$shot" ] && grep -q '^PASS' <<<"$log"; then
        sleep 2
        mkdir -p build
        python3 "$VM_HERE/qmp.py" screendump build/vm-smoke.png && shot=build/vm-smoke.png
    fi
    grep -q '^DONE' <<<"$log" && break
    sleep 1
done
grep -v '^DONE' <<<"$log"
[ -n "$shot" ] && echo "Screenshot: $shot"
grep -q '^PASS' <<<"$log"
