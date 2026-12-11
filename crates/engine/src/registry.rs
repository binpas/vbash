// SPDX-License-Identifier: GPL-3.0-only

//! The module library: built-in shaders and natives, plus user WGSL, ISF and
//! Shadertoy files that reload while the app runs.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use vbash_core::def::{parse_shader, Family, ModuleDef};

use crate::{glsl, natives, shader};

macro_rules! builtin {
    ($($name:literal),* $(,)?) => { &[$(($name, include_str!(concat!("../modules/", $name)))),*] };
}

const BUILTIN: &[(&str, &str)] = builtin!(
    "ramps.wgsl", "oscillator.wgsl", "shape.wgsl", "noise.wgsl", "mixer.wgsl", "ab_mixer.wgsl", "keyer.wgsl", "colorize.wgsl",
    "rgb.wgsl",
    "split.wgsl", "transform.wgsl", "feedback.wgsl", "delay.wgsl", "vhs.wgsl", "rutt_etra.wgsl", "scope.wgsl",
    "spectrum_bars.wgsl", "starfield.wgsl", "crt.wgsl",
    "programs/gen_plasma.wgsl", "programs/gen_rings.wgsl", "programs/gen_tunnel.wgsl", "programs/gen_grid.wgsl",
    "programs/gen_cells.wgsl", "programs/gen_kaleido.wgsl", "programs/gen_waves.wgsl", "programs/gen_bars.wgsl",
    "programs/gen_blobs.wgsl", "programs/gen_julia.wgsl", "programs/gen_mandelbulb.wgsl", "programs/gen_mandelbox.wgsl",
    "programs/gen_kifs.wgsl", "programs/gen_menger.wgsl",
    "programs/efx_mirror.wgsl", "programs/efx_pixel.wgsl", "programs/efx_posterize.wgsl", "programs/efx_ripple.wgsl",
    "programs/efx_rgbsplit.wgsl", "programs/efx_edges.wgsl", "programs/efx_swirl.wgsl", "programs/efx_thermal.wgsl",
    "programs/mix_fade.wgsl", "programs/mix_lumakey.wgsl", "programs/mix_wipe.wgsl", "programs/mix_difference.wgsl",
    "programs/mix_blend.wgsl", "programs/mix_displace.wgsl",
    "programs/rast_lines.wgsl", "programs/rast_columns.wgsl", "programs/rast_dots.wgsl",
    "programs/scope_line.wgsl", "programs/scope_bloom.wgsl", "programs/scope_bars.wgsl", "programs/scope_lissajous.wgsl",
    "programs/trig_circles.wgsl", "programs/trig_bars.wgsl", "programs/trig_polygons.wgsl", "programs/trig_grid.wgsl",
    "isf/Bad TV.fs", "isf/Chromatic Aberration.fs", "isf/CMYK Halftone.fs", "isf/Dither-Bayer.fs", "isf/Duotone.fs",
    "isf/FFT Color Lines.fs", "isf/Glitch Shifter.fs", "isf/Hyperspace.fs", "isf/Kaleidoscope.fs", "isf/Pixel Shifter.fs",
    "isf/Ridgelines.fs", "isf/Ripples.fs", "isf/Shockwave.fs", "isf/Simplex Noise.fs", "isf/Spiral.fs", "isf/Toon.fs",
    "isf/Triangle Mosaic.fs", "isf/Truchet Tile.fs", "isf/VHS Glitch.fs", "isf/Worley Cells.fs",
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

/// The file name without its extension.
fn file_stem(name: &str) -> String { name.rsplit_once('.').map_or(name, |(stem, _)| stem).to_owned() }

/// Whether a file is a module: WGSL, ISF (`.fs`) or Shadertoy (`.glsl`).
pub fn is_module_file(path: &Path) -> bool { path.extension().is_some_and(|e| e == "wgsl" || e == "fs" || e == "glsl") }

/// Parses and validates one module file.
pub fn compile(file: &str, source: &str) -> Result<ModuleDef, String> { compile_file(file, source, false) }

/// [`compile`]; `has_vertex_shader` says an ISF file has a `.vs` beside it.
fn compile_file(file: &str, source: &str, has_vertex_shader: bool) -> Result<ModuleDef, String> {
    let def = match glsl::kind(file) {
        Some(kind) => glsl::import(kind, file, source, has_vertex_shader)?,
        None => parse_shader(file, source)?,
    };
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
                Err(error) => { registry.entries.insert(file_stem(file), Entry { def: None, error: Some(error), file: None }); }
            }
        }
        for def in natives::defs() {
            registry.entries.insert(def.id.clone(), Entry { def: Some(Arc::new(def)), error: None, file: None });
        }
        registry
    }

    /// The built-ins, then every module file under `user_dir`, subfolders included, in path order.
    pub fn load(user_dir: &Path) -> Registry {
        let mut registry = Self::builtins();
        let mut files = Vec::new();
        module_files(user_dir, &mut files);
        files.sort();
        for file in files { registry.reload_file(&file); }
        registry
    }

    /// The programs of a family, by name.
    pub fn family(&self, family: Family) -> Vec<Arc<ModuleDef>> {
        let mut defs: Vec<_> = self.entries.values().filter_map(|e| e.def.clone()).filter(|d| d.family == Some(family)).collect();
        defs.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
        defs
    }

    /// The def of a module kind by its current ID. Saved legacy IDs are migrated by `Patch::from_json`.
    pub fn get(&self, id: &str) -> Option<Arc<ModuleDef>> {
        self.entries.get(id).and_then(|e| e.def.clone())
    }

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
            Ok(source) => compile_file(&name, &source, path.with_extension("vs").exists()).and_then(|def| {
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
                let stem = file_stem(&name);
                let key = existing.unwrap_or_else(|| if self.entries.contains_key(&stem) { name.clone() } else { stem });
                let entry = self.entries.entry(key).or_insert_with(|| Entry { def: None, error: None, file: Some(path.to_owned()) });
                entry.error = Some(error);
                None
            }
        }
    }
}

fn module_files(dir: &Path, files: &mut Vec<PathBuf>) {
    for path in std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()) {
        if path.is_dir() { module_files(&path, files); }
        else if is_module_file(&path) { files.push(path); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A temporary folder with a name no other run uses, removed on drop, also when the test fails.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            for n in 0.. {
                let dir = std::env::temp_dir().join(format!("vbash-{label}-{}-{n}", std::process::id()));
                match std::fs::create_dir(&dir) {
                    Ok(()) => return Self(dir),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => panic!("{}: {e}", dir.display()),
                }
            }
            unreachable!()
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
    }

    #[test]
    fn programs_list_by_family_and_keep_the_family_interface() {
        use vbash_core::def::PROGRAM_PARAMS;

        let registry = Registry::builtins();
        for family in Family::ALL {
            let programs = registry.family(family);
            let id = family.id();
            assert!(!programs.is_empty(), "no programs in family '{id}'");
            assert!(programs.windows(2).all(|w| w[0].name <= w[1].name), "family '{id}' is not listed by name");
            let first = &programs[0];
            for def in &programs {
                let name = &def.name;
                assert_eq!(def.inputs.len(), first.inputs.len(), "{id}/{name}: inputs");
                assert!(def.inputs.iter().zip(&first.inputs).all(|(p, q)| p.name == q.name && p.kind == q.kind), "{id}/{name}: inputs");
                for param in PROGRAM_PARAMS {
                    assert!(def.params.iter().any(|p| p.name == param && p.cv), "{id}/{name}: cv param '{param}'");
                }
                assert!(def.outputs.len() == 1 && def.outputs[0].name == "out", "{id}/{name}: outputs");
                assert_eq!(def.geometry.is_some(), first.geometry.is_some(), "{id}/{name}: geometry");
            }
        }
        let plasma = BUILTIN.iter().find(|(f, _)| *f == "programs/gen_plasma.wgsl").unwrap().1;
        let broken = plasma.replacen("name = \"c\"", "name = \"cc\"", 1);
        assert_eq!(compile("mine.wgsl", &broken).unwrap_err(), "mine.wgsl: family 'gen' needs param 'c'");
    }

    #[test]
    fn builtins_register_every_first_party_shader() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("modules");
        let mut registered = BUILTIN.iter().map(|(file, _)| Path::new(file)).collect::<std::collections::BTreeSet<_>>();
        let mut dirs = vec![root.clone()];
        while let Some(dir) = dirs.pop() {
            for entry in dir.read_dir().unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                if entry.file_type().unwrap().is_dir() {
                    dirs.push(path);
                } else if is_module_file(&path) {
                    let rel = path.strip_prefix(&root).unwrap();
                    assert!(registered.remove(rel), "{} is not registered", rel.display());
                    if path.extension().is_some_and(|ext| ext == "wgsl") {
                        let source = std::fs::read_to_string(&path).unwrap();
                        assert_eq!(source.lines().next(), Some("// SPDX-License-Identifier: GPL-3.0-only"), "{}", rel.display());
                    }
                }
            }
        }
        assert!(registered.is_empty(), "registered shaders not found: {registered:?}");
    }

    #[test]
    fn all_builtins_validate() {
        let registry = Registry::builtins();
        for (key, entry) in &registry.entries {
            if let Some(error) = &entry.error { panic!("{key}: {error}"); }
        }
        assert_eq!(registry.entries.len(), BUILTIN.len() + natives::defs().len());
    }

    #[test]
    fn legacy_media_patches_keep_their_file_range_cables_and_bindings() {
        use vbash_core::patch::{Cable, MidiBinding, ModuleId, OscBinding, Patch};
        use vbash_core::timeline::{Timeline, LOOP_KEY, TIMELINE_KEY};

        let registry = Registry::builtins();
        for kind in ["media", "movie"] {
            assert!(registry.get(kind).is_none());
            let original = r#"{
                "version": 1,
                "modules": [
                    {"id": 1, "kind": "LEGACY", "params": {"speed": 2}, "settings": {"path": "/a clip.mp4", "loop": "0.5,2"}},
                    {"id": 2, "kind": "output"},
                    {"id": 3, "kind": "clock"},
                    {"id": 4, "kind": "lfo"}
                ],
                "cables": [
                    {"from":{"module":1,"port":"out"}, "to":{"module":2,"port":"in"}},
                    {"from":{"module":1,"port":"sound"}, "to":{"module":2,"port":"audio"}},
                    {"from":{"module":3,"port":"gate"}, "to":{"module":1,"port":"play"}},
                    {"from":{"module":3,"port":"trigger"}, "to":{"module":1,"port":"restart"}},
                    {"from":{"module":1,"port":"end"}, "to":{"module":4,"port":"rate"}}
                ],
                "midi": [{"channel":1,"cc":7,"module":1,"param":"speed"}],
                "osc": [{"address":"/fit","module":1,"param":"fit"}]
            }"#.replace("LEGACY", kind);
            let read = |text: &str| Patch::from_json(text, |id| registry.get(id)).unwrap();
            let patch = read(&original);
            let (media, output, clock, lfo) = (ModuleId(1), ModuleId(2), ModuleId(3), ModuleId(4));
            let module = patch.module(media).unwrap();
            assert_eq!(module.kind, "timeline");
            assert_eq!(Timeline::parse(module.setting(TIMELINE_KEY)), Timeline::single("/a clip.mp4"));
            assert!(!module.settings.contains_key("path"));
            assert_eq!(module.setting(LOOP_KEY), "0.5,2");
            assert_eq!(module.values[0], 2.0);
            assert_eq!(patch.cables, [
                Cable { from: (media, 0), to: (output, 0) },
                Cable { from: (media, 1), to: (output, 1) },
                Cable { from: (clock, 1), to: (media, 0) },
                Cable { from: (clock, 0), to: (media, 1) },
                Cable { from: (media, 2), to: (lfo, 0) },
            ]);
            assert_eq!(patch.midi, [MidiBinding { channel: 1, cc: 7, module: media, slot: 0, relative: false }]);
            assert_eq!(patch.osc, [OscBinding { address: "/fit".into(), module: media, slot: 1 }]);
            let saved = patch.to_json();
            assert!(saved.contains(r#""kind": "timeline""#));
            assert_eq!(read(&saved).to_json(), saved);
        }
    }

    #[test]
    fn legacy_timeline_playing_cables_route_to_status_without_reusing_pulse_or_index_cables() {
        use vbash_core::patch::{ModuleId, Patch};
        let registry = Registry::builtins();
        let load = |text: &str| Patch::from_json(text, |id| registry.get(id)).unwrap();
        let patch = load(r#"{
            "version":1,
            "modules":[{"id":1,"kind":"timeline"},{"id":2,"kind":"timeline"}],
            "cables":[
                {"from":{"module":1,"port":"playing_4"},"to":{"module":2,"port":"play"}},
                {"from":{"module":1,"port":"start_4"},"to":{"module":2,"port":"restart"}},
                {"from":{"module":1,"port":"clip_4"},"to":{"module":2,"port":"control_4"}},
                {"from":{"module":1,"port":"status_1"},"to":{"module":2,"port":"control_1"}}
            ]
        }"#);
        let saved = patch.to_json();
        let def = &patch.module(ModuleId(1)).unwrap().def;
        let ports: Vec<_> = patch.cables.iter()
            .map(|c| (def.outputs[c.from.1 as usize].name.as_str(), def.inputs[c.to.1 as usize].name.as_str()))
            .collect();
        assert_eq!(ports, [("status_4", "play"), ("status_1", "control_1")]);
        assert_eq!(load(&saved).to_json(), saved);
    }

    #[test]
    fn user_files_reload_and_conflict() {
        let temp = TempDir::new("registry");
        let dir = temp.0.clone();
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
    }
}
