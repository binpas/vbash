// SPDX-License-Identifier: GPL-3.0-only

//! The module library: built-in shaders and natives, plus user WGSL files
//! that reload while the app runs.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use vbash_core::def::{parse_shader, ModuleDef};

use crate::{natives, shader};

macro_rules! builtin {
    ($($name:literal),* $(,)?) => { &[$(($name, include_str!(concat!("../modules/", $name)))),*] };
}

const BUILTIN: &[(&str, &str)] = builtin!(
    "ramps.wgsl", "oscillator.wgsl", "shape.wgsl", "noise.wgsl", "mixer.wgsl", "keyer.wgsl", "colorize.wgsl", "rgb.wgsl",
    "split.wgsl", "transform.wgsl", "feedback.wgsl", "delay.wgsl", "vhs.wgsl", "rutt_etra.wgsl", "scope.wgsl",
    "spectrum_bars.wgsl", "starfield.wgsl",
);

#[derive(Clone, Debug, Default)]
pub struct Entry {
    /// The last definition that loaded.
    pub def: Option<Arc<ModuleDef>>,
    pub error: Option<String>,
    /// The user file, for user modules.
    pub file: Option<PathBuf>,
}

#[derive(Default)]
pub struct Registry {
    pub entries: BTreeMap<String, Entry>,
    next_revision: u64,
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Parses and validates one shader module file.
pub fn compile(file: &str, source: &str) -> Result<ModuleDef, String> {
    let def = parse_shader(file, source)?;
    shader::validate_named(&def, file)?;
    Ok(def)
}

/// `dirs::config_dir()/vbash/modules`, created if missing.
pub fn user_dir() -> Option<PathBuf> {
    let dir = dirs::config_dir()?.join("vbash").join("modules");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

impl Registry {
    pub fn builtins() -> Registry {
        let mut registry = Registry::default();
        for (file, source) in BUILTIN {
            match compile(file, source) {
                Ok(def) => { registry.entries.insert(def.id.clone(), Entry { def: Some(Arc::new(def)), error: None, file: None }); }
                Err(error) => { registry.entries.insert(file.trim_end_matches(".wgsl").to_owned(), Entry { def: None, error: Some(error), file: None }); }
            }
        }
        for def in natives::defs() {
            registry.entries.insert(def.id.clone(), Entry { def: Some(Arc::new(def)), error: None, file: None });
        }
        registry
    }

    /// The built-ins, then every `*.wgsl` in `user_dir` in file-name order.
    pub fn load(user_dir: &Path) -> Registry {
        let mut registry = Self::builtins();
        let mut files: Vec<PathBuf> = std::fs::read_dir(user_dir).into_iter().flatten().flatten().map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "wgsl")).collect();
        files.sort_by_key(|p| file_name(p));
        for file in files { registry.reload_file(&file); }
        registry
    }

    pub fn get(&self, id: &str) -> Option<Arc<ModuleDef>> { self.entries.get(id).and_then(|e| e.def.clone()) }

    /// The entry a user file defined last.
    fn key_of(&self, path: &Path) -> Option<String> {
        self.entries.iter().find(|(_, e)| e.file.as_deref() == Some(path)).map(|(k, _)| k.clone())
    }

    /// Loads or reloads a user file. On success returns the new definition with
    /// a new revision; on failure the old definition stays and the entry keeps the error.
    pub fn reload_file(&mut self, path: &Path) -> Option<Arc<ModuleDef>> {
        let name = file_name(path);
        let existing = self.key_of(path);
        let result = match std::fs::read_to_string(path) {
            Err(_) if !path.exists() => Err("file deleted".to_owned()),
            Err(e) => Err(format!("{name}: {e}")),
            Ok(source) => compile(&name, &source).and_then(|def| {
                match self.entries.get(&def.id) {
                    Some(entry) if entry.file.is_none() => Err(format!("{name}: id '{}' is used by a built-in module", def.id)),
                    Some(Entry { file: Some(other), .. }) if other != path =>
                        Err(format!("{name}: id '{}' is already defined by {}", def.id, file_name(other))),
                    _ => Ok(def),
                }
            }),
        };
        match result {
            Ok(mut def) => {
                if let Some(old) = existing.filter(|old| *old != def.id) { self.entries.remove(&old); }
                self.next_revision += 1;
                def.revision = self.next_revision;
                let def = Arc::new(def);
                self.entries.insert(def.id.clone(), Entry { def: Some(def.clone()), error: None, file: Some(path.to_owned()) });
                Some(def)
            }
            Err(error) => {
                let stem = name.trim_end_matches(".wgsl").to_owned();
                let key = existing.unwrap_or_else(|| if self.entries.contains_key(&stem) { name.clone() } else { stem });
                let entry = self.entries.entry(key).or_insert_with(|| Entry { def: None, error: None, file: Some(path.to_owned()) });
                entry.error = Some(error);
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_builtins_validate() {
        for (file, source) in BUILTIN {
            compile(file, source).unwrap_or_else(|e| panic!("{e}"));
        }
        let registry = Registry::builtins();
        assert!(registry.entries.values().all(|e| e.error.is_none()));
        assert_eq!(registry.entries.len(), BUILTIN.len() + natives::defs().len());
    }

    #[test]
    fn user_files_reload_and_conflict() {
        let dir = std::env::temp_dir().join(format!("vbash-registry-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ramps = BUILTIN[0].1;
        std::fs::write(dir.join("a.wgsl"), ramps.replacen("id = \"ramps\"", "id = \"mine\"", 1)).unwrap();
        std::fs::write(dir.join("b.wgsl"), ramps.replacen("id = \"ramps\"", "id = \"mine\"", 1)).unwrap();
        std::fs::write(dir.join("c.wgsl"), ramps).unwrap();
        let mut registry = Registry::load(&dir);
        let mine = registry.get("mine").unwrap();
        assert_eq!(registry.entries["b"].error.as_deref(), Some("b.wgsl: id 'mine' is already defined by a.wgsl"));
        assert_eq!(registry.entries["c"].error.as_deref(), Some("c.wgsl: id 'ramps' is used by a built-in module"));
        assert!(registry.entries["ramps"].error.is_none());
        std::fs::write(dir.join("a.wgsl"), ramps.replacen("id = \"ramps\"", "id = \"mine\"", 1).replace("fn render", "fn broken")).unwrap();
        assert!(registry.reload_file(&dir.join("a.wgsl")).is_none());
        assert!(Arc::ptr_eq(&registry.get("mine").unwrap(), &mine));
        assert!(registry.entries["mine"].error.is_some());
        std::fs::write(dir.join("a.wgsl"), ramps.replacen("id = \"ramps\"", "id = \"mine\"", 1)).unwrap();
        let reloaded = registry.reload_file(&dir.join("a.wgsl")).unwrap();
        assert!(reloaded.revision > mine.revision);
        std::fs::remove_file(dir.join("a.wgsl")).unwrap();
        assert!(registry.reload_file(&dir.join("a.wgsl")).is_none());
        assert_eq!(registry.entries["mine"].error.as_deref(), Some("file deleted"));
        assert!(registry.get("mine").is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
