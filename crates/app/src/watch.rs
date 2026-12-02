// SPDX-License-Identifier: GPL-3.0-only

//! Watches the user modules folder, subfolders included, for changed module files.

use std::path::{Path, PathBuf};

use notify::Watcher as _;

/// The watcher must stay alive while the receiver is in use.
pub fn watch(dir: &Path) -> Option<(notify::RecommendedWatcher, async_channel::Receiver<PathBuf>)> {
    let (tx, rx) = async_channel::unbounded();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let Ok(event) = event else { return };
        if event.kind.is_access() { return; }
        for path in event.paths.into_iter().filter(|p| vbash_engine::registry::is_module_file(p)) {
            let _ = tx.try_send(path);
        }
    }).ok()?;
    watcher.watch(dir, notify::RecursiveMode::Recursive).ok()?;
    Some((watcher, rx))
}
