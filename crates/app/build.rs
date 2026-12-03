// SPDX-License-Identifier: GPL-3.0-only

//! Embeds vbash's icon in vbash.exe, for Explorer, the taskbar and the installer's shortcuts.

fn main() {
    println!("cargo:rerun-if-changed=vbash.rc");
    println!("cargo:rerun-if-changed=../../packaging/vbash.ico");
    // A no-op unless the target is Windows.
    embed_resource::compile("vbash.rc", embed_resource::NONE).manifest_optional().expect("vbash.rc compiles");
}
