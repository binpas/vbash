// SPDX-License-Identifier: GPL-3.0-only

//! The menu bar, the keyboard shortcuts, and the actions they share. On macOS the menus are the system's;
//! elsewhere the window draws them with [`gpui_kit::component::menu::AppMenuBar`].

use std::path::PathBuf;

use gpui_kit::{Action, KeyBinding, Menu, MenuItem};
use vbash_engine::Format;

gpui_kit::actions!(vbash, [CancelLearn, ToggleFullscreen, LeaveFullscreen, NewPatch, OpenPatch, SavePatch, SavePatchAs, ExportPatch,
    CancelExport, Quit, ClearRecent, Undo, Redo, DuplicateModule, ResetModule, DeleteModule, ToggleCollapsed, FindModule, ToggleLibrary,
    ToggleInspector, ToggleMainPreview, ToggleTimeline, ToggleOutput, ToggleRecording, ToggleRecordFromStart, ToggleLearn, ToggleSceneStore,
    ShowShortcuts, About, CheckForUpdates, ToggleUpdateChecks, ToggleModuleDisplays, CycleCables, TapTempo]);

/// Opens a patch file: a recent one or a bundled example.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = vbash, no_json)]
pub struct OpenPath(pub PathBuf);

/// Recalls a scene (0-based).
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = vbash, no_json)]
pub struct RecallScene(pub usize);

/// Stores every knob into a scene (0-based).
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = vbash, no_json)]
pub struct StoreScene(pub usize);

/// Launches clip `k + 1` in every Clip Bank (0-based column).
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = vbash, no_json)]
pub struct LaunchColumn(pub usize);

/// Renders at `RESOLUTIONS[k]`.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = vbash, no_json)]
pub struct SetResolution(pub usize);

/// Renders at `RATES[k]` frames per second.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = vbash, no_json)]
pub struct SetFrameRate(pub usize);

/// Listens to an audio input; empty is the default input.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = vbash, no_json)]
pub struct SetAudioInput(pub String);

/// Takes OSC on a UDP port; 0 is off.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = vbash, no_json)]
pub struct SetOscPort(pub u16);

pub(super) const RESOLUTIONS: [(u32, u32); 3] = [(1280, 720), (1920, 1080), (3840, 2160)];
pub(super) const RATES: [u32; 2] = [30, 60];
/// The OSC input ports to pick from; 0 is off.
pub(super) const OSC_PORTS: [u16; 6] = [0, 7000, 8000, 9000, 9001, 10000];

/// The main window's key context.
pub(super) const MAIN: &str = "VbashWindow";

/// A shortcut with the platform's command modifier: Cmd on macOS, Ctrl elsewhere.
macro_rules! key {
    ($keys:literal) => {
        if cfg!(target_os = "macos") { concat!("cmd-", $keys) } else { concat!("ctrl-", $keys) }
    };
}

pub(super) const CABLE_SHORTCUT_LABEL: &str = if cfg!(target_os = "macos") { "Cmd+K" } else { "Ctrl+K" };

macro_rules! shortcuts {
    ($($keys:expr, $what:literal => $action:expr;)*) => {
        /// The main window's shortcuts, for the shortcuts dialog: keys and what they do.
        pub(super) const SHORTCUTS: &[(&str, &str)] = &[$(($keys, $what)),*];

        fn main_bindings() -> Vec<KeyBinding> { vec![$(KeyBinding::new($keys, $action, Some(MAIN))),*] }
    };
}

shortcuts! {
    key!("n"), "New patch" => NewPatch;
    key!("o"), "Open a patch" => OpenPatch;
    key!("s"), "Save" => SavePatch;
    key!("shift-s"), "Save as" => SavePatchAs;
    key!("z"), "Undo" => Undo;
    key!("shift-z"), "Redo" => Redo;
    key!("y"), "Redo" => Redo;
    key!("f"), "Find a module to add" => FindModule;
    key!("d"), "Duplicate the selected module" => DuplicateModule;
    "delete", "Delete the selected module" => DeleteModule;
    key!("backspace"), "Delete the selected module" => DeleteModule;
    key!("m"), "Collapse or expand the selected module" => ToggleCollapsed;
    "escape", "Stop MIDI learn, else deselect" => CancelLearn;
    key!("shift-o"), "Output windows on or off" => ToggleOutput;
    key!("r"), "Start or stop recording" => ToggleRecording;
    key!("shift-r"), "Toggle the Record from start checkbox" => ToggleRecordFromStart;
    key!("l"), "MIDI learn" => ToggleLearn;
    key!("1"), "Recall scenes 1–8 (1 … 8)" => RecallScene(0);
    key!("shift-1"), "Store scenes 1–8 (1 … 8)" => StoreScene(0);
    key!("t"), "Tap tempo" => TapTempo;
    // Not bare digits: a binding at the window's context would also fire while a text setting has focus.
    "alt-1", "Launch clip columns 1–8 (1 … 8)" => LaunchColumn(0);
    key!("b"), "Show or hide the library" => ToggleLibrary;
    key!("i"), "Show or hide the inspector" => ToggleInspector;
    key!("k"), "Cycle cable visibility: full, 30%, off" => CycleCables;
    key!("/"), "Keyboard shortcuts" => ShowShortcuts;
    key!("q"), "Quit" => Quit;
}

pub(super) fn bind_keys(cx: &mut gpui_kit::App) {
    const RECALL: [&str; 8] = [key!("1"), key!("2"), key!("3"), key!("4"), key!("5"), key!("6"), key!("7"), key!("8")];
    const STORE: [&str; 8] = [key!("shift-1"), key!("shift-2"), key!("shift-3"), key!("shift-4"), key!("shift-5"),
        key!("shift-6"), key!("shift-7"), key!("shift-8")];
    cx.bind_keys(main_bindings());
    // Scene 1 is in the table above; the others follow it.
    cx.bind_keys((1..8).flat_map(|k| [
        KeyBinding::new(RECALL[k], RecallScene(k), Some(MAIN)),
        KeyBinding::new(STORE[k], StoreScene(k), Some(MAIN)),
    ]));
    // Column 1 is in the table above too.
    const COLUMNS: [&str; 8] = ["alt-1", "alt-2", "alt-3", "alt-4", "alt-5", "alt-6", "alt-7", "alt-8"];
    cx.bind_keys((1..8).map(|k| KeyBinding::new(COLUMNS[k], LaunchColumn(k), Some(MAIN))));
    cx.bind_keys([
        KeyBinding::new("f", ToggleFullscreen, Some("OutputWindow")),
        KeyBinding::new("escape", LeaveFullscreen, Some("OutputWindow")),
    ]);
}

/// Everything the menus show: they are built again when it changes.
#[derive(Clone, PartialEq, Default)]
pub(super) struct MenuState {
    pub recent: Vec<PathBuf>,
    pub examples: Vec<PathBuf>,
    pub undo: Option<String>,
    pub redo: Option<String>,
    pub selected: bool,
    pub format: Format,
    pub audio: String,
    pub audio_inputs: Vec<String>,
    pub osc_port: u16,
    pub output: bool,
    pub recording: bool,
    pub finishing_recording: bool,
    pub exporting: bool,
    pub cancelling_export: bool,
    pub record_from_start: bool,
    pub learning: bool,
    pub scene_store: bool,
    pub library: bool,
    pub inspector: bool,
    pub main_preview: bool,
    pub timeline: Option<bool>,
    pub module_displays: bool,
    pub check_updates: bool,
}

fn file_name(path: &std::path::Path) -> String {
    path.file_stem().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

fn item(name: impl Into<gpui_kit::SharedString>, action: impl Action) -> MenuItem { MenuItem::action(name, action) }

/// The menu bar.
pub(super) fn menus(state: &MenuState) -> Vec<Menu> {
    let mut recent: Vec<MenuItem> = state.recent.iter().map(|p| item(file_name(p), OpenPath(p.clone()))).collect();
    if recent.is_empty() {
        recent.push(item("No recent patches", ClearRecent).disabled(true));
    } else {
        recent.extend([MenuItem::separator(), item("Clear Recent", ClearRecent)]);
    }
    let examples: Vec<MenuItem> = state.examples.iter().map(|p| item(file_name(p), OpenPath(p.clone()))).collect();
    let mut file = vec![
        item("New", NewPatch),
        item("Open…", OpenPatch),
        MenuItem::submenu(Menu::new("Open Recent").items(recent)),
    ];
    if !examples.is_empty() { file.push(MenuItem::submenu(Menu::new("Open Example").items(examples))); }
    file.extend([MenuItem::separator(), item("Save", SavePatch), item("Save As…", SavePatchAs)]);
    file.extend([
        MenuItem::separator(),
        item("Export…", ExportPatch).disabled(state.recording || state.finishing_recording || state.exporting),
        item("Cancel Export", CancelExport).disabled(!state.exporting || state.cancelling_export),
    ]);
    if !cfg!(target_os = "macos") { file.extend([MenuItem::separator(), item("Quit", Quit)]); }

    let undo = state.undo.as_ref().map_or_else(|| "Undo".to_owned(), |label| format!("Undo {label}"));
    let redo = state.redo.as_ref().map_or_else(|| "Redo".to_owned(), |label| format!("Redo {label}"));
    let edit = vec![
        item(undo, Undo).disabled(state.undo.is_none()),
        item(redo, Redo).disabled(state.redo.is_none()),
        MenuItem::separator(),
        item("Find Module…", FindModule),
        item("Duplicate", DuplicateModule).disabled(!state.selected),
        item("Reset Knobs", ResetModule).disabled(!state.selected),
        item("Collapse / Expand", ToggleCollapsed).disabled(!state.selected),
        item("Delete", DeleteModule).disabled(!state.selected),
    ];

    let view = vec![
        item("Module Library", ToggleLibrary).checked(state.library),
        item("Inspector", ToggleInspector).checked(state.inspector),
        item("Main Preview", ToggleMainPreview).checked(state.main_preview),
        item("Timeline", ToggleTimeline).checked(state.timeline.unwrap_or(false)).disabled(state.timeline.is_none()),
        item("Module Displays", ToggleModuleDisplays).checked(state.module_displays),
    ];

    let scenes = (0..vbash_core::patch::SCENES).map(|k| item(format!("Scene {}", k + 1), RecallScene(k))).collect::<Vec<_>>();
    let store = (0..vbash_core::patch::SCENES).map(|k| item(format!("Scene {}", k + 1), StoreScene(k))).collect::<Vec<_>>();
    let columns = (0..vbash_core::patch::COLUMNS).map(|k| item(format!("Column {}", k + 1), LaunchColumn(k))).collect::<Vec<_>>();
    let perform = vec![
        item("Output", ToggleOutput).checked(state.output),
        item(if state.recording { "Stop Recording" } else { "Record" }, ToggleRecording).checked(state.recording)
            .disabled(state.finishing_recording || state.exporting),
        item("Record from Start", ToggleRecordFromStart).checked(state.record_from_start)
            .disabled(state.recording || state.finishing_recording || state.exporting),
        MenuItem::separator(),
        item("MIDI Learn", ToggleLearn).checked(state.learning),
        MenuItem::separator(),
        MenuItem::submenu(Menu::new("Recall Scene").items(scenes)),
        MenuItem::submenu(Menu::new("Store Scene").items(store)),
        item("Store Mode", ToggleSceneStore).checked(state.scene_store),
        MenuItem::separator(),
        item("Tap Tempo", TapTempo),
        MenuItem::submenu(Menu::new("Launch Column").items(columns)),
    ];

    let resolutions = RESOLUTIONS.iter().enumerate().map(|(k, &(w, h))|
        item(format!("{w}×{h}"), SetResolution(k)).checked((state.format.width, state.format.height) == (w, h))).collect::<Vec<_>>();
    let rates = RATES.iter().enumerate().map(|(k, &fps)| item(format!("{fps} fps"), SetFrameRate(k)).checked(state.format.fps == fps))
        .collect::<Vec<_>>();
    let mut inputs = vec![item("Default input", SetAudioInput(String::new())).checked(state.audio.is_empty())];
    inputs.extend(state.audio_inputs.iter().map(|name| item(name.clone(), SetAudioInput(name.clone())).checked(state.audio == *name)));
    if !state.audio.is_empty() && !state.audio_inputs.contains(&state.audio) {
        inputs.push(item(format!("{} (missing)", state.audio), SetAudioInput(state.audio.clone())).checked(true));
    }
    let ports = OSC_PORTS.iter().map(|&port| {
        let name = if port == 0 { "Off".to_owned() } else { port.to_string() };
        item(name, SetOscPort(port)).checked(state.osc_port == port)
    }).collect::<Vec<_>>();
    let settings = vec![
        MenuItem::submenu(Menu::new("Resolution").items(resolutions)),
        MenuItem::submenu(Menu::new("Frame Rate").items(rates)),
        MenuItem::submenu(Menu::new("Audio Input").items(inputs)),
        MenuItem::submenu(Menu::new("OSC Port").items(ports)),
        MenuItem::separator(),
        item("Check for Updates Automatically", ToggleUpdateChecks).checked(state.check_updates),
    ];

    let help = vec![
        item("Keyboard Shortcuts", ShowShortcuts),
        item("Check for Updates…", CheckForUpdates),
        item("About vbash", About),
    ];

    let mut bar = Vec::new();
    // macOS puts the application's name first, with About and Quit in it.
    if cfg!(target_os = "macos") {
        bar.push(Menu::new("vbash").items([item("About vbash", About), MenuItem::separator(), item("Quit vbash", Quit)]));
    }
    bar.extend([
        Menu::new("File").items(file),
        Menu::new("Edit").items(edit),
        Menu::new("View").items(view),
        Menu::new("Perform").items(perform),
        Menu::new("Settings").items(settings),
        Menu::new("Help").items(help),
    ]);
    bar
}

/// The bundled example patches, by name.
pub(super) fn examples(dir: Option<&std::path::Path>) -> Vec<PathBuf> {
    let Some(entries) = dir.and_then(|d| std::fs::read_dir(d).ok()) else { return Vec::new() };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "vbash")).collect();
    paths.sort_by_key(|p| file_name(p).to_lowercase());
    paths
}
