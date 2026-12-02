#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Builds vbash.exe in the VM as the GitHub workflow does: vm/build.sh [COMMIT]
# Without a commit it sends the working tree (tracked and untracked files, not ignored ones). The build
# lands in C:\vbash\target, which stays between runs.
set -euo pipefail
. "$(dirname "$0")/common.sh"
cd "$VM_HERE/.."

tarball=$VM_DIR/src.tar
if [ $# -gt 0 ]; then
    git archive --format=tar -o "$tarball" "$1"
else
    git ls-files -z -co --exclude-standard | tar --null -T - -cf "$tarball"
fi
vm_scp "$tarball" "$VM_USER@127.0.0.1:C:/vbash/src.tar"
vm_ssh 'Remove-Item -Recurse -Force C:\vbash\src -ErrorAction SilentlyContinue
New-Item -ItemType Directory C:\vbash\src | Out-Null
# -m: files get the current time, so cargo rebuilds our crates even when the sent files are older than the last build.
tar -xmf C:\vbash\src.tar -C C:\vbash\src
cmd /c "cd /d C:\vbash\src && set CARGO_TARGET_DIR=C:\vbash\target&& cargo build --locked --release -p vbash 2>&1"
exit $LASTEXITCODE'
