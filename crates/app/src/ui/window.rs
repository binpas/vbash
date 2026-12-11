// SPDX-License-Identifier: GPL-3.0-only

//! The main window: menu bar and performance controls, the scene strip, module library, patch board, main preview
//! and inspector, the status bar, and the loops that feed it engine frames, MIDI, OSC and module file changes.

use std::{
    iter, mem, path::PathBuf,
    sync::{atomic::{AtomicU64, Ordering}, Arc},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use gpui_kit::{
    div, point, prelude::*, px, size, AnyElement, AnyWindowHandle, App, Bounds, Context, Entity, EntityId, FocusHandle, Hsla,
    Keystroke, Menu, ScrollEvent, SharedString, Subscription, TitlebarOptions, WeakEntity, Window, WindowBounds, WindowOptions,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{
    button::ButtonVariants, checkbox::Checkbox, kbd::Kbd, menu::AppMenuBar,
    slider::{Slider, SliderEvent, SliderState, SliderValue}, tooltip::Tooltip,
    ActiveTheme, Disableable, GlobalState, Selectable, Sizable, WindowExt,
};
use vbash_core::{
    def::Native,
    patch::{Edit, ModuleId, Quantize, COLUMNS, COLUMN_SLOT, MAX_MORPH, MORPH_SLOT, PATCH, SCENES, TAP_SLOT},
    timeline::{Timeline, TIMELINE_KEY},
    warp::{self, WARP_KEY},
};
use vbash_engine::{EngineMsg, FrameBundle, Format, OscMessage, Stats};

use super::{
    controls::{button, dim, sender, Choice, ChoiceOwner, Owner},
    images::{convert, PreviewImages},
    library::{LibraryState, ModuleLibrary},
    menus::{self, *},
    output_window::{displays, OutputWindow},
    palette,
    patch_view::{binding_label, Devices, PatchView},
    timeline::clip_options,
    APP_ID,
};
use crate::{midi::Midi, osc::OscListener, session::{ensure_vbash, Command, ExportState, RecordState, Session}, update::{self, Installer, Release}, watch::watch};

mod export_dialog;
mod panes;
mod timeline_editor;
use panes::{PaneKind, Panes};
pub(super) use timeline_editor::TimelineEditor;
#[cfg(test)]
pub(super) use timeline_editor::{GUTTER, NAV, RULER};

/// What the scene strip does, for its tooltip.
const SCENES_HELP: &str = "Scenes save every knob in the patch. Click Store, then a number, to save; click a number to recall it. \
    Recalling glides the knobs there over the Morph time (choices switch halfway). Scenes are saved with the patch, and \
    MIDI Learn or OSC can bind the scene buttons and Morph. Q beat or Q bar holds a recall until the next beat or bar of \
    the tempo, so scene changes land on the music.";

/// How long the MIDI and OSC lamps stay lit after a message.
const LAMP: Duration = Duration::from_millis(150);

/// An action that replaces the patch or ends the session, so changes made since the last save would be lost.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Discard {
    New,
    Open(PathBuf),
    Quit,
}

impl Discard {
    /// What the patch is about to go through, for the unsaved-changes dialog.
    fn what(&self) -> &'static str {
        match self {
            Self::New => "starting a new patch",
            Self::Open(_) => "opening another patch",
            Self::Quit => "quitting",
        }
    }
}

/// The unsaved-changes dialog's buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    Save,
    DontSave,
    Cancel,
}

/// What must happen before a discarding action runs.
#[derive(Debug, PartialEq, Eq)]
enum Before {
    Run,
    Ask,
}

/// What a discarding action does after the user answered. A save runs the action only once it succeeded.
#[derive(Debug, PartialEq, Eq)]
enum Next {
    Run,
    Save,
    SaveAs,
    Stop,
}

/// A patch that matches its file loses nothing, so only a modified one asks first.
fn before_discarding(modified: bool) -> Before { if modified { Before::Ask } else { Before::Run } }

/// Save writes to the patch's file when it has one, else asks where; Don't Save goes on, Cancel stops.
fn after_answer(answer: Answer, has_file: bool) -> Next {
    match answer {
        Answer::Save if has_file => Next::Save,
        Answer::Save => Next::SaveAs,
        Answer::DontSave => Next::Run,
        Answer::Cancel => Next::Stop,
    }
}

pub(super) struct VbashWindow {
    pub(super) session: Session,
    images: PreviewImages,
    show_module_displays: bool,
    patch_view: PatchView,
    library: ModuleLibrary,
    library_state: LibraryState,
    main: MainWindow,
    open_choice: Option<SharedString>,
    focus: FocusHandle,
    /// The menu bar on Windows and Linux; macOS shows the menus itself.
    menu_bar: Entity<AppMenuBar>,
    /// What the menus were last built from.
    menu_state: Option<MenuState>,
    examples: Vec<PathBuf>,
    panes: Panes,
    timeline_editor: Entity<TimelineEditor>,
    timeline_module: Option<ModuleId>,
    _pane_closed: Subscription,
    /// Inspector-affecting updates outside the board's selection and library hover state.
    inspector_generation: u64,
    /// The output windows, in Output module order.
    outputs: Vec<OutputView>,
    /// Camera names, read again whenever a camera dropdown opens.
    devices: Devices,
    /// The device dropdown the lists were read for.
    devices_for: Option<SharedString>,
    /// Audio inputs for the Settings menu, read every few seconds.
    audio_inputs: Vec<String>,
    stats: Stats,
    recording_since: Option<Instant>,
    record_from_start: bool,
    midi: Option<Midi>,
    last_midi: Option<Instant>,
    /// The OSC listener, the port it was last asked to bind, why that failed, and where it sends messages (set once
    /// the window starts).
    osc: Option<OscListener>,
    osc_bound: u16,
    osc_error: Option<String>,
    osc_tx: Option<async_channel::Sender<OscMessage>>,
    last_osc: Option<Instant>,
    _watcher: Option<notify::RecommendedWatcher>,
    title: String,
    /// A native file dialog is open: only one at a time.
    file_dialog: bool,
    /// Clip files are being read for their lengths.
    probing: bool,
    /// A pending clip picker must not apply to a different patch or to a module ID reused after undo.
    patch_epoch: u64,
    morph_slider: Entity<SliderState>,
    _morph_changed: Subscription,
    /// A release newer than this build, once a check found one.
    update: Option<Release>,
    /// Bytes of the update downloaded so far, while it downloads and installs.
    update_progress: Option<Arc<AtomicU64>>,
    checking_update: bool,
    /// The downloaded update, while recording or unsaved changes hold its install back.
    update_file: Option<PathBuf>,
}

/// Route floating controls through the actual main window. The pane window must not run `follow_up`
/// with its own window (which would, for example, change its title to the patch's title).
#[derive(Clone)]
pub(super) struct MainWindow {
    handle: AnyWindowHandle,
    view: WeakEntity<VbashWindow>,
}

impl MainWindow {
    pub(super) fn entity_id(&self) -> EntityId { self.view.entity_id() }

    fn update(&self, window: &mut Window, cx: &mut App, f: impl FnOnce(&mut VbashWindow, &mut Window, &mut Context<VbashWindow>)) {
        if window.window_handle() == self.handle {
            let _ = self.view.update(cx, |main, cx| f(main, window, cx));
        } else {
            self.with(cx, f);
        }
    }

    /// Runs `f` on the main window, from code that has no window of its own to pass.
    fn with(&self, cx: &mut App, f: impl FnOnce(&mut VbashWindow, &mut Window, &mut Context<VbashWindow>)) {
        let _ = self.handle.update(cx, |_, window, cx| self.view.update(cx, |main, cx| f(main, window, cx)));
    }

    /// Runs `f` on the main window once the update in progress is done.
    fn defer_update(&self, cx: &mut App, f: impl FnOnce(&mut VbashWindow, &mut Window, &mut Context<VbashWindow>) + 'static) {
        let main = self.clone();
        cx.defer(move |cx| main.with(cx, f));
    }

    pub(super) fn send(&self, cmd: Command, window: &mut Window, cx: &mut App) {
        self.update(window, cx, |main, window, cx| main.send(cmd, window, cx));
    }

    pub(super) fn defer_send(&self, cmd: Command, cx: &mut App) {
        self.defer_update(cx, |main, window, cx| main.send(cmd, window, cx));
    }

    fn listener<E>(
        &self,
        f: impl Fn(&mut VbashWindow, &E, &mut Window, &mut Context<VbashWindow>) + 'static,
    ) -> impl Fn(&E, &mut Window, &mut App) + 'static {
        let main = self.clone();
        move |event, window, cx| main.update(window, cx, |main, window, cx| f(main, event, window, cx))
    }
}

/// An output window: the Output module it shows ([`PATCH`] when the patch has none), the display setting it
/// opened for, and the window once it opened.
struct OutputView {
    module: ModuleId,
    display: String,
    window: Option<(AnyWindowHandle, WeakEntity<OutputWindow>)>,
}

impl ChoiceOwner for VbashWindow {
    fn open_choice(&mut self) -> &mut Option<SharedString> { &mut self.open_choice }
}

impl Owner for VbashWindow {
    fn send(&mut self, cmd: Command, window: &mut Window, cx: &mut Context<Self>) { self.run(cmd, window, cx); }

    fn pick_file(&mut self, module: ModuleId, key: String, title: String, extensions: Vec<String>, window: &mut Window,
        cx: &mut Context<Self>)
    {
        if !self.claim_dialog(cx) { return; }
        let epoch = self.patch_epoch;
        let mut dialog = rfd::AsyncFileDialog::new().set_parent(window).set_title(title);
        if let Some(dir) = &self.session.file_dir { dialog = dialog.set_directory(dir); }
        if !extensions.is_empty() { dialog = dialog.add_filter("Supported files", &extensions); }
        cx.spawn_in(window, async move |this, cx| {
            let file = dialog.pick_file().await.map(|f| f.path().to_string_lossy().into_owned());
            let _ = this.update_in(cx, |this, window, cx| {
                this.file_dialog = false;
                let Some(value) = file else { return };
                if this.patch_epoch == epoch && this.session.patch.module(module).is_some() {
                    this.send(Command::Edit(Edit::SetSetting { module, key, value }), window, cx);
                } else {
                    this.session.status = "The patch changed while choosing a file; the file was not used".into();
                    this.follow_up(window, cx);
                }
            });
        }).detach();
    }

    fn edit_timeline(&mut self, module: ModuleId, _: &mut Window, cx: &mut Context<Self>) {
        self.open_timeline(module, cx);
    }

    fn timeline_clip_options(&mut self, module: ModuleId, lane: usize, clip: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(m) = self.session.patch.module(module) else { return };
        let setting = m.setting(TIMELINE_KEY).to_owned();
        let timeline = Timeline::parse(&setting);
        let (view, epoch, bpm) = (cx.weak_entity(), self.patch_epoch, self.session.patch.bpm);
        // From the floating Timeline this runs in the main window, which may be behind.
        window.activate_window();
        clip_options(timeline, lane, clip, bpm, window, cx, move |timeline, window, cx| {
            let _ = view.update(cx, |this, cx| {
                if this.patch_epoch == epoch && this.session.patch.module(module).is_some_and(|m| m.setting(TIMELINE_KEY) == setting) {
                    this.send(Command::Edit(Edit::SetSetting { module, key: TIMELINE_KEY.into(), value: timeline.to_setting() }), window, cx);
                } else {
                    this.session.status = "The timeline changed while editing clip options".into();
                    this.follow_up(window, cx);
                }
            });
        });
    }
}

fn now_seconds() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) }

/// A lamp that lights for a moment after `last`.
fn lamp(last: Option<Instant>, on: Hsla, off: Hsla) -> impl IntoElement {
    let lit = last.is_some_and(|t| t.elapsed() < LAMP);
    div().size(px(8.)).flex_none().rounded_full().bg(if lit { on } else { off })
}

impl VbashWindow {
    /// Applies `cmd` and everything that follows from it but the redraw; whether it worked. A failure goes to the
    /// status line.
    fn apply(&mut self, cmd: Command, cx: &mut Context<Self>) -> bool {
        let reload_library = matches!(&cmd, Command::ModulesChanged(_));
        if !matches!(&cmd, Command::Edit(Edit::SetParam { .. })) {
            self.inspector_generation = self.inspector_generation.wrapping_add(1);
        }
        let new_document = matches!(&cmd, Command::New | Command::Open(_));
        let replaces_patch = new_document || matches!(&cmd, Command::Undo | Command::Redo);
        let done = match self.session.apply(cmd) {
            Ok(()) => {
                if replaces_patch {
                    self.patch_epoch = self.patch_epoch.wrapping_add(1);
                }
                if new_document {
                    // Module IDs of the old document would name unrelated modules of the new one.
                    self.timeline_module = None;
                    self.close_timeline(cx);
                    self.patch_view.reset();
                    self.open_choice = None;
                }
                true
            }
            Err(error) => {
                self.session.status = error;
                false
            }
        };
        if reload_library {
            self.panes.reload_library(&self.session.registry.entries, cx);
        }
        done
    }

    /// [`apply`](Self::apply), then the redraw.
    fn run(&mut self, cmd: Command, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let done = self.apply(cmd, cx);
        self.follow_up(window, cx);
        done
    }

    /// Applies a queue of commands with one redraw after all of them.
    fn run_batch(&mut self, cmds: impl IntoIterator<Item = Command>, window: &mut Window, cx: &mut Context<Self>) {
        for cmd in cmds { self.apply(cmd, cx); }
        self.follow_up(window, cx);
    }

    /// Whether a native file dialog is open, which the status line says.
    fn dialog_busy(&mut self, cx: &mut Context<Self>) -> bool {
        if self.file_dialog {
            self.session.status = "A file dialog is already open".into();
            cx.notify();
        }
        self.file_dialog
    }

    /// Takes the one native file dialog, or says why it is not free.
    fn claim_dialog(&mut self, cx: &mut Context<Self>) -> bool {
        if self.dialog_busy(cx) { return false; }
        self.file_dialog = true;
        true
    }

    /// Runs a discarding action now when nothing would be lost, else asks about the changes first.
    fn confirm_discard(&mut self, action: Discard, window: &mut Window, cx: &mut Context<Self>) {
        match before_discarding(self.session.modified) {
            Before::Run => self.discard(action, window, cx),
            Before::Ask => self.ask_to_save(action, window, cx),
        }
    }

    fn discard(&mut self, action: Discard, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            Discard::New => self.send(Command::New, window, cx),
            Discard::Open(path) => self.send(Command::Open(path), window, cx),
            Discard::Quit => cx.quit(),
        }
    }

    /// The main window's close button: quits, unless unsaved changes need an answer first.
    pub(super) fn close_requested(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if before_discarding(self.session.modified) == Before::Run {
            cx.quit();
            return true;
        }
        self.ask_to_save(Discard::Quit, window, cx);
        false
    }

    /// Asks whether to save the changes before `action` discards them.
    fn ask_to_save(&mut self, action: Discard, window: &mut Window, cx: &mut Context<Self>) {
        // From a floating pane this runs in the main window, which may be behind.
        window.activate_window();
        let view = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let choice = |id: &'static str, label: &'static str, answer: Answer| {
                let (view, action) = (view.clone(), action.clone());
                button(id, label).on_click(move |_, window, cx| {
                    window.close_dialog(cx);
                    let _ = view.update(cx, |this, cx| this.answered(answer, action.clone(), window, cx));
                })
            };
            dialog.title("Save changes?").width(px(440.))
                .child(div().flex().flex_col().gap_3()
                    .child(format!("The patch has unsaved changes. Save them before {}?", action.what()))
                    .child(div().flex().justify_end().gap_2()
                        .child(choice("unsaved-cancel", "Cancel", Answer::Cancel).ghost())
                        .child(choice("unsaved-discard", "Don't Save", Answer::DontSave))
                        .child(choice("unsaved-save", "Save", Answer::Save).primary())))
        });
    }

    fn answered(&mut self, answer: Answer, action: Discard, window: &mut Window, cx: &mut Context<Self>) {
        match after_answer(answer, self.session.path.is_some()) {
            Next::Run => self.discard(action, window, cx),
            Next::Save => {
                if self.run(Command::Save, window, cx) { self.discard(action, window, cx); }
            }
            Next::SaveAs => self.save_dialog(Some(action), window, cx),
            Next::Stop => (),
        }
    }

    fn pick_timeline_at(&mut self, module: ModuleId, lane: usize, start: f64, window: &mut Window, cx: &mut Context<Self>) {
        self.load_timeline_files(module, lane, start, None, window, cx);
    }

    fn import_timeline_at(&mut self, module: ModuleId, lane: usize, start: f64, paths: Vec<PathBuf>, window: &mut Window,
        cx: &mut Context<Self>)
    {
        self.load_timeline_files(module, lane, start, Some(paths), window, cx);
    }

    fn load_timeline_files(&mut self, module: ModuleId, lane: usize, start: f64, paths: Option<Vec<PathBuf>>,
        window: &mut Window, cx: &mut Context<Self>)
    {
        if paths.as_ref().is_some_and(Vec::is_empty) || (paths.is_none() && self.dialog_busy(cx)) { return; }
        if self.probing {
            self.session.status = "Still reading the clips' lengths; try again in a moment".into();
            cx.notify();
            return;
        }
        let Some(before) = self.session.patch.module(module).map(|m| m.setting(TIMELINE_KEY).to_owned()) else { return };
        let sources = match self.session.timeline_sources(module, lane) {
            Ok(sources) => sources,
            Err(error) => {
                self.session.status = error;
                self.follow_up(window, cx);
                return;
            }
        };
        self.file_dialog |= paths.is_none();
        self.probing = true;
        let epoch = self.patch_epoch;
        let dialog = paths.is_none().then(|| {
            let mut dialog = rfd::AsyncFileDialog::new().set_parent(window).set_title(format!("Insert clips into Lane {}", lane + 1));
            if let Some(dir) = &self.session.file_dir { dialog = dialog.set_directory(dir); }
            dialog
        });
        cx.spawn_in(window, async move |this, cx| {
            let paths = match (paths, dialog) {
                (Some(paths), _) => paths,
                (_, Some(dialog)) => {
                    let picked: Vec<PathBuf> = dialog.pick_files().await.unwrap_or_default().iter().map(|file| file.path().to_owned()).collect();
                    if this.update(cx, |this, _| this.file_dialog = false).is_err() { return; }
                    picked
                }
                _ => unreachable!("there is a picker or a file drop"),
            };
            let result = if paths.is_empty() { None } else {
                Some(cx.background_executor().spawn(async move {
                    let files: Vec<_> = paths.iter().map(|path| {
                        let name = path.to_str().ok_or("The clip's path is not valid UTF-8")?.to_owned();
                        Ok((name, vbash_engine::reader::clip_length(path)?))
                    }).collect::<Result<_, String>>()?;
                    let lengths = sources.into_iter().map(|(key, source)| {
                        let length = match paths.iter().position(|path| *path == source) {
                            Some(index) => files[index].1,
                            None => vbash_engine::reader::clip_length(&source)?,
                        };
                        Ok((key, length))
                    }).collect::<Result<_, String>>()?;
                    Ok::<_, String>(Command::InsertTimelineClips { module, lane, start, files, lengths })
                }).await)
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.probing = false;
                if this.patch_epoch != epoch
                    || this.session.patch.module(module).is_none_or(|m| m.setting(TIMELINE_KEY) != before)
                {
                    return;
                }
                match result {
                    Some(Ok(cmd)) => this.send(cmd, window, cx),
                    Some(Err(error)) => {
                        this.session.status = error;
                        this.follow_up(window, cx);
                    }
                    None => (),
                }
            });
        }).detach();
    }

    pub fn new(session: Session, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        // Dropping the engine finishes a running recording.
        cx.on_app_quit(|this, _| {
            this.session.engine.take();
            async {}
        }).detach();
        let main = MainWindow { handle: window.window_handle(), view: cx.weak_entity() };
        let timeline_editor = cx.new(|cx| TimelineEditor::new(main.clone(), cx));
        let library_state = LibraryState::default();
        let library = ModuleLibrary::new(library_state.clone(), main.clone(), window, cx);
        let view = main.view.clone();
        let pane_closed = cx.on_window_closed(move |cx, id| {
            // Closing a performance Output can happen inside a main-window update.
            let view = view.clone();
            cx.defer(move |cx| { let _ = view.update(cx, |main, cx| main.pane_closed(id, cx)); });
        });
        let examples = menus::examples(session.examples_dir.as_deref());
        let morph_slider = cx.new(|_| SliderState::new().max(MAX_MORPH).step(0.1).default_value(session.patch.morph_seconds));
        let morph_changed = cx.subscribe_in(&morph_slider, window, |this, _, event: &SliderEvent, window, cx| {
            if let SliderEvent::Change(SliderValue::Single(seconds)) = *event {
                this.send(Command::Edit(Edit::SetMorph(seconds)), window, cx);
            }
        });
        let mut this = Self { session, images: PreviewImages::default(), show_module_displays: false,
            patch_view: PatchView::new(), library, library_state, main,
            open_choice: None, focus, menu_bar: AppMenuBar::new(cx), menu_state: None, examples, panes: Panes::default(),
            timeline_editor, timeline_module: None,
            _pane_closed: pane_closed, inspector_generation: 0, outputs: Vec::new(),
            devices: Devices::default(), devices_for: None, audio_inputs: Vec::new(),
            stats: Stats::default(), recording_since: None, record_from_start: false, midi: None, last_midi: None, osc: None, osc_bound: 0,
            osc_error: None, osc_tx: None,
            last_osc: None, _watcher: None, title: String::new(), file_dialog: false, probing: false, patch_epoch: 0,
            morph_slider, _morph_changed: morph_changed,
            update: None, update_progress: None, checking_update: false, update_file: None };
        this.follow_up(window, cx);
        this
    }

    /// Starts the engine frame, MIDI, OSC, audio device and module watcher loops.
    pub fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.update_check_due(now_seconds()) { self.check_for_update(false, window, cx); }
        self.sync_previews();
        if let Some(engine) = &self.session.engine {
            let frames = engine.frames();
            cx.spawn_in(window, async move |this, cx| {
                while let Ok(bundle) = frames.recv().await {
                    if this.update_in(cx, |this, window, cx| this.on_bundle(bundle, window, cx)).is_err() { break; }
                }
                let _ = this.update_in(cx, |this, window, cx| {
                    this.session.engine_lost();
                    this.follow_up(window, cx);
                });
            }).detach();
        }
        let (midi, events) = Midi::start();
        self.midi = Some(midi);
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = events.recv().await {
                // Everything queued while the last batch ran is applied before one redraw.
                let batch: Vec<_> = iter::once(event).chain(iter::from_fn(|| events.try_recv().ok())).map(Command::Midi).collect();
                let sent = this.update_in(cx, |this, window, cx| {
                    this.last_midi = Some(Instant::now());
                    this.run_batch(batch, window, cx);
                });
                if sent.is_err() { break; }
            }
        }).detach();
        cx.spawn_in(window, async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            if this.update(cx, |this, _| { if let Some(midi) = &mut this.midi { midi.rescan(); } }).is_err() { break; }
        }).detach();
        // Audio devices come and go; the Settings menu lists the current ones.
        cx.spawn_in(window, async move |this, cx| loop {
            let inputs = cx.background_executor().spawn(async { vbash_engine::list_audio_inputs() }).await;
            let listed = this.update(cx, |this, cx| {
                if this.audio_inputs != inputs {
                    this.audio_inputs = inputs;
                    this.sync_menus(cx);
                }
            });
            if listed.is_err() { break; }
            cx.background_executor().timer(Duration::from_secs(3)).await;
        }).detach();
        let (osc_tx, osc_rx) = async_channel::unbounded();
        self.osc_tx = Some(osc_tx);
        self.listen_osc();
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(message) = osc_rx.recv().await {
                let batch: Vec<_> = iter::once(message).chain(iter::from_fn(|| osc_rx.try_recv().ok())).map(Command::Osc).collect();
                let sent = this.update_in(cx, |this, window, cx| {
                    this.last_osc = Some(Instant::now());
                    this.run_batch(batch, window, cx);
                });
                if sent.is_err() { break; }
            }
        }).detach();
        match watch(&self.session.modules_dir) {
            Ok((watcher, changes)) => {
                self._watcher = Some(watcher);
                cx.spawn_in(window, async move |this, cx| {
                    while let Ok(first) = changes.recv().await {
                        cx.background_executor().timer(Duration::from_millis(250)).await;
                        let mut paths = vec![first];
                        while let Ok(path) = changes.try_recv() { paths.push(path); }
                        paths.sort();
                        paths.dedup();
                        if this.update_in(cx, |this, window, cx| this.send(Command::ModulesChanged(paths), window, cx)).is_err() { break; }
                    }
                }).detach();
            }
            Err(error) => self.session.status = format!("Module hot reload is off: {error}"),
        }
    }

    fn on_bundle(&mut self, bundle: FrameBundle, window: &mut Window, cx: &mut Context<Self>) {
        let FrameBundle { outputs, main_preview, previews, controls, media, stats, events } = bundle;
        // A readback already in flight when a display closes can still arrive.
        let main_preview = main_preview.filter(|_| self.wants_main_preview());
        let previews = if self.show_module_displays { previews } else { Vec::new() };
        let has_preview = main_preview.is_some();
        let patch = &self.session.patch;
        self.images.update(previews, main_preview, controls, media, |id| patch.module(id).is_some());
        if has_preview {
            self.panes.show_preview(&self.images, cx);
        }
        for (module, image) in outputs {
            let Some((_, view)) = self.outputs.iter().find(|o| o.module == module).and_then(|o| o.window.as_ref()) else { continue };
            let image = convert(image);
            let _ = view.update(cx, |output, cx| output.show(image, cx));
        }
        self.stats = stats;
        for event in events { self.session.engine_event(event); }
        self.session.tick(Instant::now());
        self.follow_up(window, cx);
    }

    /// (Re)binds the OSC port the session asks for; port 0 is off. A bind that fails stays in `osc_error`.
    fn listen_osc(&mut self) {
        let Some(tx) = self.osc_tx.clone() else { return };
        self.osc = None;
        self.osc_error = None;
        self.osc_bound = self.session.osc_port;
        if self.osc_bound == 0 { return; }
        match OscListener::start(self.osc_bound, tx) {
            Ok(listener) => self.osc = Some(listener),
            Err(error) => {
                self.osc_error = Some(error.clone());
                self.session.status = error;
            }
        }
    }

    fn follow_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.osc_tx.is_some() && self.session.osc_port != self.osc_bound { self.listen_osc(); }
        let seconds = self.session.patch.morph_seconds;
        if self.morph_slider.read(cx).value() != SliderValue::Single(seconds) {
            self.morph_slider.update(cx, |slider, cx| slider.set_value(seconds, window, cx));
        }
        let title = self.session.title();
        if title != self.title {
            window.set_window_title(&title);
            self.title = title;
        }
        // The timer starts when the engine confirms the recording, not at the click.
        match (self.session.record, self.recording_since) {
            (RecordState::Recording, None) => self.recording_since = Some(Instant::now()),
            (RecordState::Recording, Some(_)) => (),
            (_, Some(_)) => self.recording_since = None,
            (_, None) => (),
        }
        self.sync_outputs(cx);
        self.sync_timeline(cx);
        self.sync_menus(cx);
        cx.notify();
    }

    fn selected(&self) -> Option<ModuleId> { self.patch_view.selected(&self.session) }

    fn wants_main_preview(&self) -> bool {
        self.show_module_displays || self.panes.visible(PaneKind::Preview)
    }

    fn sync_previews(&mut self) {
        let main = self.wants_main_preview();
        let modules = self.show_module_displays;
        self.images.retain_previews(modules, main);
        if let Some(engine) = &self.session.engine { engine.send(EngineMsg::SetPreviews { modules, main }); }
    }

    fn toggle_module_displays(&mut self, cx: &mut Context<Self>) {
        self.show_module_displays = !self.show_module_displays;
        self.sync_previews();
        self.sync_menus(cx);
        cx.notify();
    }

    fn cycle_cables(&mut self, cx: &mut Context<Self>) {
        self.patch_view.cable_mode = self.patch_view.cable_mode.next();
        cx.notify();
    }

    fn set_record_from_start(&mut self, checked: bool, cx: &mut Context<Self>) {
        if self.session.record.busy() || self.session.export.is_some() { return; }
        self.record_from_start = checked;
        self.sync_menus(cx);
        cx.notify();
    }

    fn toggle_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.send(Command::ToggleRecording { from_start: self.record_from_start }, window, cx);
    }

    fn menu_state(&self) -> MenuState {
        let s = &self.session;
        MenuState {
            recent: s.recent.clone(),
            examples: self.examples.clone(),
            undo: s.undo_label(),
            redo: s.redo_label(),
            selected: self.selected().is_some(),
            format: s.format,
            audio: s.audio_device.clone(),
            audio_inputs: self.audio_inputs.clone(),
            osc_port: s.osc_port,
            output: s.output_open,
            record: s.record,
            exporting: s.export.is_some(),
            cancelling_export: s.export == Some(ExportState::Cancelling),
            record_from_start: self.record_from_start,
            learning: s.learning,
            scene_store: s.scene_store,
            library: self.panes.visible(PaneKind::Library),
            inspector: self.panes.visible(PaneKind::Inspector),
            main_preview: self.panes.visible(PaneKind::Preview),
            timeline: s.patch.modules.iter().any(|m| m.def.native() == Some(Native::Timeline))
                .then(|| self.panes.visible(PaneKind::Timeline)),
            module_displays: self.show_module_displays,
            check_updates: self.session.check_updates,
        }
    }

    /// Builds the menus again when what they show changed.
    fn sync_menus(&mut self, cx: &mut Context<Self>) {
        let state = self.menu_state();
        if self.menu_state.as_ref() == Some(&state) { return; }
        #[cfg(target_os = "macos")]
        cx.set_menus(menus::menus(&state));
        GlobalState::global_mut(cx).set_app_menus(menus::menus(&state).into_iter().map(Menu::owned).collect());
        self.menu_bar.update(cx, |bar, cx| bar.reload(cx));
        self.menu_state = Some(state);
    }

    /// Opens and closes output windows to match the Output modules and their display settings, while Output is on.
    fn sync_outputs(&mut self, cx: &mut Context<Self>) {
        let patch = &self.session.patch;
        let wanted: Vec<(ModuleId, String)> = match patch.outputs() {
            _ if !self.session.output_open => Vec::new(),
            ids if ids.is_empty() => vec![(PATCH, String::new())],
            ids => ids.into_iter().filter_map(|id| Some((id, patch.module(id)?.setting("display").to_owned()))).collect(),
        };
        let (keep, gone): (Vec<_>, Vec<_>) = mem::take(&mut self.outputs).into_iter()
            .partition(|o| wanted.iter().any(|(module, display)| (module, display) == (&o.module, &o.display)));
        for (handle, _) in gone.into_iter().filter_map(|o| o.window) {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
        self.outputs = keep;
        for (n, (module, display)) in wanted.into_iter().enumerate() {
            if !self.outputs.iter().any(|o| o.module == module) { self.open_output(module, display, n + 1, cx); }
        }
        // The window of the Output whose warp is being edited shows its corners.
        let format = self.session.format;
        let aspect = format.width as f32 / format.height.max(1) as f32;
        for o in &self.outputs {
            let Some((_, view)) = &o.window else { continue };
            let edit = (self.session.warp_edit == Some(o.module)).then(|| {
                let setting = self.session.patch.module(o.module).map_or("", |m| m.setting(WARP_KEY));
                (warp::parse(setting).unwrap_or(warp::IDENTITY), aspect)
            });
            let _ = view.update(cx, |output, cx| output.set_warp(edit, cx));
        }
    }

    /// Opens output window `number` for an Output module: fullscreen on its display, else a plain window.
    fn open_output(&mut self, module: ModuleId, display: String, number: usize, cx: &mut Context<Self>) {
        let main = self.main.clone();
        let screen = displays(cx).into_iter().find(|d| d.key == display).map(|d| d.display);
        self.outputs.push(OutputView { module, display: display.clone(), window: None });
        // The new window renders at once, so open it after this update.
        App::defer(cx, move |cx| {
            let titlebar = Some(TitlebarOptions { title: Some(format!("vbash output {number}").into()), ..Default::default() });
            let options = match screen {
                Some(screen) => WindowOptions { titlebar, display_id: Some(screen.id()),
                    window_bounds: Some(WindowBounds::Fullscreen(screen.bounds())), app_id: Some(APP_ID.into()), ..Default::default() },
                None => {
                    // Cascade the windows so each one shows.
                    let mut bounds = Bounds::centered(None, size(px(960.), px(540.)), cx);
                    bounds.origin += point(px(40.), px(40.)) * (number - 1) as f32;
                    WindowOptions { titlebar, window_bounds: Some(WindowBounds::Windowed(bounds)), app_id: Some(APP_ID.into()),
                        ..Default::default() }
                }
            };
            let (closing, link) = (main.clone(), main.clone());
            let opened = gpui_kit::open_window(options, cx, move |window, cx| {
                window.on_window_should_close(cx, move |_, cx| {
                    closing.defer_update(cx, move |this, window, cx| this.output_closed(module, window, cx));
                    true
                });
                cx.new(|cx| OutputWindow::new(module, link, window, cx))
            });
            main.with(cx, move |this, window, cx| {
                let slot = this.outputs.iter_mut().find(|o| o.module == module && o.display == display && o.window.is_none());
                match (opened, slot) {
                    (Ok((handle, view)), Some(slot)) => slot.window = Some((handle, view.downgrade())),
                    // Output went off, or the module or its display changed, while the window opened.
                    (Ok((handle, _)), None) => { let _ = handle.update(cx, |_, window, _| window.remove_window()); }
                    (Err(error), _) => {
                        this.outputs.retain(|o| o.module != module || o.window.is_some());
                        if this.session.output_open { this.apply(Command::ToggleOutput, cx); }
                        this.session.status = format!("Cannot open the output window: {error}");
                    }
                }
                this.follow_up(window, cx);
            });
        });
    }

    /// The user closed an output window: Output goes off, closing the others too.
    fn output_closed(&mut self, module: ModuleId, window: &mut Window, cx: &mut Context<Self>) {
        self.outputs.retain(|o| o.module != module);
        if self.session.output_open { self.apply(Command::ToggleOutput, cx); }
        self.follow_up(window, cx);
    }

    /// The Open dialog, in the last patch's folder. The chosen patch replaces the current one after the unsaved
    /// changes were dealt with.
    fn open_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.claim_dialog(cx) { return; }
        let mut dialog = rfd::AsyncFileDialog::new().set_parent(window).set_title("Open patch").add_filter("vbash patch", &["vbash"]);
        if let Some(dir) = &self.session.patch_dir { dialog = dialog.set_directory(dir); }
        cx.spawn_in(window, async move |this, cx| {
            let file = dialog.pick_file().await.map(|f| f.path().to_path_buf());
            let _ = this.update_in(cx, |this, window, cx| {
                this.file_dialog = false;
                if let Some(path) = file { this.confirm_discard(Discard::Open(path), window, cx); }
            });
        }).detach();
    }

    /// The Save As dialog. `then` is the action that waits for the save, and runs once it succeeded.
    fn save_dialog(&mut self, then: Option<Discard>, window: &mut Window, cx: &mut Context<Self>) {
        if !self.claim_dialog(cx) { return; }
        let name = self.session.path.as_deref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned())
            .or_else(|| self.session.example.clone()).unwrap_or_else(|| "Untitled.vbash".into());
        let mut dialog = rfd::AsyncFileDialog::new().set_parent(window).set_title("Save patch").add_filter("vbash patch", &["vbash"])
            .set_file_name(name);
        if let Some(dir) = &self.session.patch_dir { dialog = dialog.set_directory(dir); }
        let replace = rfd::AsyncMessageDialog::new().set_parent(window).set_title("Replace the existing patch?")
            .set_level(rfd::MessageLevel::Warning).set_buttons(rfd::MessageButtons::YesNo);
        cx.spawn_in(window, async move |this, cx| {
            let mut file: Option<PathBuf> = dialog.save_file().await.map(|f| f.path().to_path_buf());
            // If adding the extension changes the destination, the save picker did not confirm that file.
            if let Some(path) = &mut file
                && ensure_vbash(path) && path.exists()
                && replace.set_description(format!("{} already exists.", path.display())).show().await != rfd::MessageDialogResult::Yes
            {
                file = None;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                this.file_dialog = false;
                let Some(path) = file else { return };
                if this.run(Command::SaveAs(path), window, cx) && let Some(action) = then { this.discard(action, window, cx); }
            });
        }).detach();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.path.is_some() { self.send(Command::Save, window, cx) } else { self.save_dialog(None, window, cx) }
    }

    /// Copies the selected module and selects the copy.
    fn duplicate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected() else { return };
        let before = self.session.patch.modules.len();
        self.send(Command::Duplicate(id), window, cx);
        if self.session.patch.modules.len() > before { self.patch_view.select(self.session.patch.modules.last().map(|m| m.id)); }
    }

    fn toggle_collapsed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(module) = self.selected().and_then(|id| self.session.patch.module(id)) else { return };
        let edit = Edit::Collapse(module.id, !module.collapsed);
        self.send(Command::Edit(edit), window, cx);
    }

    /// Recalls scene `k`, or stores it: Store mode decides which a scene button does, so set it first.
    fn scene(&mut self, k: usize, store: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.scene_store != store { self.send(Command::ToggleSceneStore, window, cx); }
        self.send(Command::Scene(k), window, cx);
    }

    fn set_format(&mut self, format: Format, window: &mut Window, cx: &mut Context<Self>) {
        self.send(Command::SetFormat(format), window, cx);
    }

    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.learning {
            self.send(Command::LearnMode(false), window, cx);
        } else {
            self.patch_view.select(None);
            self.follow_up(window, cx);
        }
    }

    fn shortcuts_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.open_dialog(cx, |dialog, _, cx| {
            let rows = SHORTCUTS.iter().map(|(keys, what)| {
                div().flex().items_center().justify_between().gap_4().py_0p5()
                    .child(div().text_sm().child(*what))
                    .children(Keystroke::parse(keys).ok().map(Kbd::new))
            });
            dialog.title("Keyboard shortcuts").width(px(480.))
                .child(div().flex().flex_col().children(rows)
                    .child(div().pt_2().child(dim("In an output window, F toggles fullscreen and Escape leaves it.", cx))))
        });
    }

    fn about_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.open_dialog(cx, |dialog, _, cx| {
            dialog.title(format!("vbash {}", env!("CARGO_PKG_VERSION"))).width(px(420.))
                .child(div().flex().flex_col().gap_2()
                    .child("A modular video synthesizer: patch sources, shaders and controls into live visuals.")
                    .child(dim("Free software under the GNU General Public License, version 3.", cx))
                    .child(div().child(button("about-website", update::REPOSITORY).ghost()
                        .on_click(|_, _, cx| cx.open_url(update::REPOSITORY)))))
        });
    }

    /// Asks for the latest release in the background. A `manual` check (Help ▸ Check for Updates) shows its answer;
    /// the daily one stays quiet, and a release it finds waits in the status bar.
    fn check_for_update(&mut self, manual: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.update_progress.is_some() || mem::replace(&mut self.checking_update, true) { return; }
        if manual { self.session.status = "Checking for updates…".into(); }
        cx.spawn_in(window, async move |this, cx| {
            let result = cx.background_executor().spawn(async { update::check(env!("CARGO_PKG_VERSION")) }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.checking_update = false;
                if manual { this.session.status.clear(); }
                match result {
                    Ok(release) => {
                        let _ = this.session.apply(Command::UpdateChecked(now_seconds()));
                        if release != this.update { this.update_file = None; }
                        this.update = release;
                        if manual { this.update_dialog(window, cx); }
                    }
                    Err(error) if manual => this.session.status = error,
                    Err(_) => (),
                }
                this.follow_up(window, cx);
            });
        }).detach();
    }

    /// What keeps an update from restarting vbash now.
    fn update_blocker(&self) -> Option<&'static str> {
        if self.session.record.busy() { return Some("Stop recording first: updating restarts vbash."); }
        if self.session.export.is_some() { return Some("Finish or cancel the export first: updating restarts vbash."); }
        self.session.modified.then_some("Save the patch first: updating restarts vbash and reopens it.")
    }

    /// The release on offer and its install button, or why this copy can't install it; else that vbash is up to date.
    fn update_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = env!("CARGO_PKG_VERSION");
        let Some(release) = self.update.clone() else {
            window.open_dialog(cx, move |dialog, _, _| dialog.title("vbash is up to date").width(px(420.))
                .child(format!("Version {current} is the latest.")));
            return;
        };
        let blocker = match (update::installer(), &release.asset) {
            (_, None) => Some(format!("This release has no download for this system ({}-{}).", std::env::consts::OS, std::env::consts::ARCH)),
            (Installer::Manual(why), _) => Some(format!("{why}: download the new version from its release page.")),
            _ => self.update_blocker().map(str::to_owned),
        };
        let busy = self.update_progress.is_some();
        let view = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, cx| {
            let notes = release.notes.clone();
            let page = button("update-notes", "What's new").ghost().on_click(move |_, _, cx| cx.open_url(&notes));
            let view = view.clone();
            let install = button("update-install", "Update and Restart").primary().disabled(blocker.is_some() || busy)
                .on_click(move |_, window, cx| {
                    window.close_dialog(cx);
                    let _ = view.update(cx, |this, cx| this.install_update(window, cx));
                });
            dialog.title(format!("vbash {} is available", release.version)).width(px(460.))
                .child(div().flex().flex_col().gap_3()
                    .child(format!("You have version {current}."))
                    .children(blocker.clone().map(|why| dim(why, cx)))
                    .child(div().flex().justify_end().gap_2().child(page).child(install)))
        });
    }

    /// Downloads the update (unless it already is), installs it and quits, so the new vbash takes over. Recording or
    /// unsaved changes that began meanwhile hold the install back until the next click.
    fn install_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.update_progress.is_some() { return; }
        let Some(asset) = self.update.as_ref().and_then(|r| r.asset.clone()) else { return };
        let ready = self.update_file.clone();
        let progress = Arc::new(AtomicU64::new(0));
        self.update_progress = Some(progress.clone());
        cx.spawn_in(window, async move |this, cx| {
            let downloading = asset.clone();
            let file = match ready {
                Some(file) => Ok(file),
                None => cx.background_executor().spawn(async move { update::download(&downloading, &progress) }).await,
            };
            let ready = this.update_in(cx, |this, window, cx| {
                let file = match file {
                    Ok(file) => file,
                    Err(error) => {
                        this.update_progress = None;
                        this.session.status = error;
                        this.follow_up(window, cx);
                        return None;
                    }
                };
                this.update_file = Some(file.clone());
                if let Some(why) = this.update_blocker() {
                    this.update_progress = None;
                    this.session.status = format!("The update is downloaded. {why}");
                    this.follow_up(window, cx);
                    return None;
                }
                Some(file)
            });
            let Ok(Some(file)) = ready else { return };
            let installed = cx.background_executor().spawn(async move { update::install(&update::installer(), &file, &asset) }).await;
            let _ = this.update_in(cx, |this, window, cx| match installed {
                // Recording, an export or edits may have begun during the install, and quitting would lose them.
                Ok(()) => match this.update_blocker() {
                    None => cx.quit(),
                    Some(why) => {
                        this.update = None;
                        this.update_file = None;
                        this.update_progress = None;
                        this.session.status = format!("The update is installed and has started. {why}");
                        this.follow_up(window, cx);
                    }
                },
                Err(error) => {
                    // A cached file that failed its check must not be installed again.
                    this.update_file = None;
                    this.update_progress = None;
                    this.session.status = error;
                    this.follow_up(window, cx);
                }
            });
        }).detach();
        self.follow_up(window, cx);
    }

    /// The status bar's update entry: its progress while it installs, else a button to the update dialog.
    fn update_status(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let release = self.update.as_ref()?;
        if let Some(progress) = &self.update_progress {
            let size = release.asset.as_ref().map_or(1, |a| a.size.max(1));
            let percent = (progress.load(Ordering::Relaxed) * 100 / size).min(100);
            return Some(div().child(format!("Updating to {}: {percent}%", release.version)).into_any_element());
        }
        let label = if self.update_file.is_some() { "Install" } else { "Update to" };
        Some(button("update-available", format!("{label} vbash {}", release.version)).xsmall()
            .on_click(cx.listener(|this, _, window, cx| this.update_dialog(window, cx))).into_any_element())
    }

    /// The menu bar (not on macOS), MIDI learn's progress, and the performance buttons.
    fn top_bar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let session = &self.session;
        let recording = session.record.active();
        let recording_blocked = session.record == RecordState::Finishing || session.export.is_some();
        let elapsed = self.recording_since.map_or(0, |t| t.elapsed().as_secs());
        let record_label = match session.record {
            RecordState::Recording => format!("● {:02}:{:02}", elapsed / 60, elapsed % 60),
            RecordState::Starting => "Starting…".into(),
            RecordState::Finishing => "Finishing…".into(),
            RecordState::Idle => "Record".into(),
        };
        let mut record = button("record", record_label).w(px(88.)).flex_none().selected(recording).disabled(recording_blocked)
            .tooltip(if session.export.is_some() { "Finish or cancel the export before recording" } else { "Start or stop recording the main output" })
            .on_click(cx.listener(|this, _, window, cx| this.toggle_recording(window, cx)));
        if recording { record = record.danger(); }
        let record_from_start = Checkbox::new("record-from-start").small().flex_none().label("From start")
            .accessibility_label("Record from start").checked(self.record_from_start).disabled(recording || recording_blocked)
            .tooltip("When Record is pressed, restart each Timeline at its loop-in point (or the beginning)")
            .on_change(cx.listener(|this, checked: &bool, _, cx| this.set_record_from_start(*checked, cx)));
        let learning = session.learning;
        let learn_text = session.learn.and_then(|(module, slot)| {
            if module == PATCH {
                return Some(match slot {
                    MORPH_SLOT => "Learning the morph time — move a control".into(),
                    TAP_SLOT => "Learning tap tempo — press a button".into(),
                    s if s >= COLUMN_SLOT => format!("Learning column {} — press a button", s - COLUMN_SLOT + 1),
                    s => format!("Learning scene {} — press a button", s + 1),
                });
            }
            let module = session.patch.module(module)?;
            if let Some(action) = module.def.action(usize::from(slot)) {
                return Some(format!("Learning {} {} — press a button", module.def.name, module.def.action_label(action).to_lowercase()));
            }
            let (param, amount) = module.def.slot_param(usize::from(slot))?;
            Some(format!("Learning {}.{}{} — move a control", module.def.name, param.label, if amount { " amount" } else { "" }))
        });
        let learn_binding = session.learn.and_then(|(module, slot)| session.patch.binding(module, slot)).map(|b| b.relative);
        let theme = cx.theme();
        div().flex().items_center().gap_2().pb_1().border_b_1().border_color(theme.border)
            .when(!cfg!(target_os = "macos"), |bar| bar.child(self.menu_bar.clone()))
            .child(div().flex_1())
            .children(learn_text.map(|text| div().flex().items_center().gap_2().child(div().text_sm().text_color(theme.ring).child(text))
                .child(button("learn-clear", "Clear").ghost().on_click(sender(cx, || Command::ClearBinding)))
                .children(learn_binding.map(|relative| button("learn-relative", "Relative").selected(relative)
                    .tooltip("An endless encoder: each tick turns the knob a step")
                    .on_click(sender(cx, || Command::ToggleRelative))))))
            .child(button("module-displays-toggle", "Displays").selected(self.show_module_displays)
                .tooltip("Show video previews and meters on module faceplates")
                .on_click(cx.listener(|this, _, _, cx| this.toggle_module_displays(cx))))
            .child(button("output-toggle", "Output").selected(session.output_open).tooltip("Open the output windows")
                .on_click(sender(cx, || Command::ToggleOutput)))
            .child(record)
            .child(record_from_start)
            .child(button("midi-learn", "MIDI Learn").selected(learning)
                .tooltip("Click a knob, then move a MIDI control or send OSC to bind it")
                .on_click(sender(cx, move || Command::LearnMode(!learning))))
            .into_any_element()
    }

    /// Frame rate, format, the audio input and its level, MIDI and OSC activity, and the last message.
    fn status_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let session = &self.session;
        let theme = cx.theme();
        let (on, off) = (theme.success, theme.foreground.opacity(0.15));
        let format = session.format;
        let heard = if session.audio_device.is_empty() { "Default input" } else { session.audio_device.as_str() };
        // RMS on a −60 to 0 dB scale.
        let level = self.stats.input.map(|rms| ((20.0 * rms.max(1e-6).log10() + 60.0) / 60.0).clamp(0.0, 1.0));
        let meter = div().w(px(56.)).h(px(6.)).rounded_full().bg(off)
            .children(level.map(|level| div().h_full().rounded_full().bg(on).w(gpui_kit::relative(level))));
        let ports: Vec<&str> = self.midi.as_ref().map(|m| m.ports().collect()).unwrap_or_default();
        let midi_tip = SharedString::from(if ports.is_empty() { "No MIDI inputs".to_owned() } else { format!("MIDI: {}", ports.join(", ")) });
        let osc = match (session.osc_port, &self.osc_error) {
            (0, _) => "OSC off".to_owned(),
            (port, Some(_)) => format!("OSC :{port} failed"),
            (port, None) => format!("OSC :{port}"),
        };
        let osc_failure = self.osc_error.clone().map(SharedString::from);
        let danger = theme.danger;
        let muted = theme.muted_foreground;
        let item = |id: &'static str| div().id(id).flex().items_center().gap_1p5().text_color(muted);
        let audio_tip = SharedString::from(match level {
            Some(_) => format!("Audio input: {heard}"),
            None => format!("Audio input: {heard} (closed until a module listens)"),
        });
        div().id("status").flex().items_center().gap_4().pt_1().border_t_1().border_color(theme.border).text_xs()
            .child(item("status-fps").child(format!("{:.0} fps · {:.1} ms", self.stats.fps, self.stats.frame_ms)))
            .child(item("status-format").child(format!("{}×{} · {} fps", format.width, format.height, format.fps)))
            .child(item("status-audio").child(format!("Audio: {heard}")).child(meter)
                .tooltip(move |window, cx| Tooltip::new(audio_tip.clone()).build(window, cx)))
            .child(item("status-midi").child("MIDI").child(lamp(self.last_midi, on, off))
                .tooltip(move |window, cx| Tooltip::new(midi_tip.clone()).build(window, cx)))
            .child(item("status-osc").child(osc).child(lamp(self.last_osc, on, off))
                .when_some(osc_failure, move |item, why| {
                    item.text_color(danger).tooltip(move |window, cx| Tooltip::new(why.clone()).build(window, cx))
                }))
            .child(div().id("status-message").test_support().flex_1().min_w_0().truncate().text_right().child(session.status.clone()))
            .children(self.export_status(cx))
            .children(self.update_status(cx))
            .into_any_element()
    }

    /// Reads the camera list again when a camera dropdown opens, so cameras plugged in later show up. The probe runs in
    /// the background; the list fills when it is done.
    fn refresh_devices(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.open_choice.clone().filter(|id| id.ends_with("-device"));
        if open.is_some() && open != self.devices_for {
            cx.spawn_in(window, async move |this, cx| {
                let cameras = cx.background_executor().spawn(async { vbash_engine::list_cameras() }).await;
                let _ = this.update(cx, |this, cx| {
                    this.devices = Devices { cameras };
                    cx.notify();
                });
            }).detach();
        }
        self.devices_for = open;
    }

    /// The tempo: its BPM (scroll to change), TAP, half, double, SYNC to start bar 1 now, and a lamp per beat of the bar.
    fn tempo(&self, cx: &mut Context<Self>) -> AnyElement {
        let session = &self.session;
        let (learning, bpm) = (session.learning, session.patch.bpm);
        let theme = cx.theme();
        let (muted, primary, off, value) = (theme.muted_foreground, theme.primary, theme.foreground.opacity(0.15), palette::orange(theme));
        let readout = div().id("tempo-bpm").test_support().w(px(52.)).flex_none().text_lg().font_weight(gpui_kit::FontWeight::SEMIBOLD)
            .text_color(value).child(format!("{bpm:.1}"))
            .tooltip(|window, cx| Tooltip::new("Scroll to change the tempo, Shift for fine steps").build(window, cx))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                let dy = f32::from(event.delta.pixel_delta(px(16.)).y);
                if dy == 0.0 { return; }
                cx.stop_propagation();
                let step = if event.modifiers.shift { 0.1 } else { 1.0 };
                let bpm = this.session.patch.bpm + if dy > 0.0 { step } else { -step };
                this.send(Command::Edit(Edit::SetTempo(bpm)), window, cx);
            }));
        let mut tap_tip = "Tap the beat: steady taps set the tempo, and each tap puts a beat on it".to_owned();
        if let Some(label) = binding_label(&session.patch, PATCH, TAP_SLOT) { tap_tip = format!("{tap_tip} ({label})"); }
        let tap = button("tempo-tap", "TAP").primary().outline().selected(session.learn == Some((PATCH, TAP_SLOT))).tooltip(tap_tip)
            .on_click(sender(cx, move || if learning { Command::LearnTarget(PATCH, TAP_SLOT) } else { Command::Tap }));
        let half = button("tempo-half", "½").ghost().tooltip("Half the tempo")
            .on_click(sender(cx, move || Command::Edit(Edit::SetTempo(bpm / 2.0))));
        let double = button("tempo-double", "×2").ghost().tooltip("Double the tempo")
            .on_click(sender(cx, move || Command::Edit(Edit::SetTempo(bpm * 2.0))));
        let sync = button("tempo-sync", "SYNC").ghost().tooltip("Start bar 1 now").on_click(sender(cx, || Command::TempoSync));
        let beat = (session.clock.beats(Instant::now()).floor() as i64).rem_euclid(4);
        let lamps = (0..4i64).map(|i| div().id(SharedString::from(format!("beat-{}", i + 1))).size(px(8.)).flex_none().rounded_full()
            .bg(match (beat == i, i) { (true, 0) => palette::pink(), (true, _) => primary, _ => off }));
        div().flex().items_center().gap_1()
            .child(div().text_xs().text_color(muted).child("BPM"))
            .child(readout).child(tap).child(half).child(double).child(sync)
            .child(div().flex().items_center().gap_1().pl_1().children(lamps))
            .into_any_element()
    }

    /// The performance strip: the tempo, scene quantize, the scene buttons with Store and the morph time (filled buttons
    /// hold a scene, the selected one was recalled last, an outlined one waits for its beat), the clip columns while the
    /// patch has a Clip Bank, and the cable opacity.
    fn perform_strip(&self, cx: &mut Context<Self>) -> AnyElement {
        let tempo = self.tempo(cx);
        let session = &self.session;
        let learning = session.learning;
        let (ring, border, strip) = { let theme = cx.theme(); (theme.ring, theme.border, theme.foreground.opacity(0.04)) };
        let options = ["Q off", "Q beat", "Q bar"];
        let current = options[Quantize::ALL.iter().position(|q| *q == session.patch.quantize).unwrap_or(0)];
        let quantize = div().w(px(78.)).flex_none().child(
            Choice::new("tempo-quantize", current, options.iter().map(|o| SharedString::from(*o)).collect())
                .tooltip("Recall scenes on the next beat or bar")
                .render(&self.open_choice, cx, |this, k, window, cx| this.send(Command::Edit(Edit::SetQuantize(Quantize::ALL[k])), window, cx)));
        let buttons = (0..SCENES).map(|k| {
            let slot = k as u16;
            let selected = if learning { session.learn == Some((PATCH, slot)) } else { session.scene == Some(k) };
            let mut b = button(format!("scene-{}", k + 1), format!("{}", k + 1)).selected(selected);
            let stored = session.patch.scenes[k].is_some();
            if !stored { b = b.ghost(); }
            let pending = session.pending_scene.is_some_and(|(p, _)| p == k);
            let mut tip = match (session.scene_store, stored) {
                (true, _) => format!("Save every knob as scene {}", k + 1),
                (false, true) if pending => format!("Scene {} lands on the next {}", k + 1, session.patch.quantize.id()),
                (false, true) => format!("Recall scene {}", k + 1),
                (false, false) => format!("Scene {} is empty: click Store, then this button", k + 1),
            };
            if let Some(label) = binding_label(&session.patch, PATCH, slot) { tip = format!("{tip} ({label})"); }
            div().rounded_md().border_1().border_color(if pending { ring } else { gpui_kit::transparent_black() })
                .child(b.tooltip(tip).on_click(sender(cx, move || if learning { Command::LearnTarget(PATCH, slot) } else { Command::Scene(k) })))
        }).collect::<Vec<_>>();
        let store = button("scene-store", "Store").selected(session.scene_store)
            .tooltip("Click, then a scene number, to save every knob into it").on_click(sender(cx, || Command::ToggleSceneStore));
        let binding = binding_label(&session.patch, PATCH, MORPH_SLOT);
        let learn_target = session.learn == Some((PATCH, MORPH_SLOT));
        let label = div().id("scenes-help").child(dim("Scenes (?)", cx))
            .tooltip(|window, cx| Tooltip::new(SCENES_HELP).build(window, cx)).into_any_element();
        let morph_label = format!("Morph {:.1} s", session.patch.morph_seconds);
        let mut morph_tip = "Morph time (how long a scene recall glides)".to_owned();
        if let Some(binding) = binding { morph_tip.push_str(&format!(" · {binding}")); }
        let morph = if learning {
            button("scene-morph", morph_label).selected(learn_target).tooltip("Click, then move a MIDI control or send OSC")
                .on_click(sender(cx, || Command::LearnTarget(PATCH, MORPH_SLOT))).into_any_element()
        } else {
            let morph_tip = SharedString::from(morph_tip);
            div().id("scene-morph").flex().items_center().gap_2().pl_1().text_xs()
                .tooltip(move |window, cx| Tooltip::new(morph_tip.clone()).build(window, cx))
                .child(div().w(px(74.)).child(morph_label))
                .child(div().id("scene-morph-slider").test_support().w(px(104.)).px_2()
                    .child(Slider::new(&self.morph_slider).accessibility_label("Morph time")))
                .into_any_element()
        };
        let banks = session.patch.modules.iter().any(|m| m.def.native() == Some(Native::ClipBank));
        let columns = banks.then(|| div().flex().items_center().gap_1().child(dim("Columns", cx)).children((0..COLUMNS).map(|k| {
            let slot = COLUMN_SLOT + k as u16;
            let mut tip = format!("Launch clip {} in every Clip Bank that has one (Alt+{})", k + 1, k + 1);
            if let Some(label) = binding_label(&session.patch, PATCH, slot) { tip = format!("{tip} ({label})"); }
            // Each column underlined in its pads' colour.
            div().border_b_2().border_color(palette::pad(k)).child(button(format!("column-{}", k + 1), format!("{}", k + 1)).ghost()
                .selected(session.learn == Some((PATCH, slot))).tooltip(tip)
                .on_click(sender(cx, move || if learning { Command::LearnTarget(PATCH, slot) } else { Command::LaunchColumn(k) })))
        })));
        let cables = button("cable-visibility", self.patch_view.cable_mode.label()).w(px(103.)).flex_none()
            .tooltip(format!("Cycle cable opacity: full, 30%, off ({})", menus::CABLE_SHORTCUT_LABEL))
            .on_click(cx.listener(|this, _, _, cx| this.cycle_cables(cx)));
        div().flex().flex_wrap().items_center().gap_2().px_2().py_1().rounded_md().border_1().border_color(border).bg(strip)
            .child(tempo).child(quantize)
            .child(div().flex().items_center().gap_1().child(label).children(buttons).child(store).child(morph))
            .children(columns)
            .child(cables)
            .into_any_element()
    }
}

impl Render for VbashWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.images.drop_retired(window);
        self.refresh_devices(window, cx);
        let top_bar = self.top_bar(cx);
        let scenes = self.perform_strip(cx);
        let status_bar = self.status_bar(cx);
        let library = self.panes.docked(PaneKind::Library).then(|| self.docked_library(cx));
        let right_column = self.docked_right_column(cx);
        let timeline = self.docked_timeline(window, cx);
        let Self { session, images, patch_view, open_choice, devices, show_module_displays, main, .. } = self;
        let board = patch_view.render(session, images, open_choice, devices, window, cx, *show_module_displays, main);
        let theme = cx.theme();
        let root = div().id("vbash-window").track_focus(&self.focus).key_context(menus::MAIN)
            .size_full().flex().flex_col().gap_2().px_3().pt_1().pb_1()
            .bg(theme.background).text_color(theme.foreground)
            .child(top_bar)
            .child(scenes)
            .child(div().flex_1().min_h_0().flex().gap_3()
                .children(library)
                .child(div().flex_1().min_w_0().min_h_0().flex().child(board))
                .children(right_column))
            .children(timeline)
            .child(status_bar);
        document_actions(root, &self.main)
    }
}

/// The document-level actions of the menus and shortcuts. The main window and every floating pane register them from
/// this one table, so a floating pane's shortcuts cannot fall behind the main window's; each runs in the main window.
pub(super) fn document_actions(root: gpui_kit::Stateful<gpui_kit::Div>, main: &MainWindow) -> gpui_kit::Stateful<gpui_kit::Div> {
    root.on_action(main.listener(|this, _: &CancelLearn, window, cx| this.escape(window, cx)))
        .on_action(main.listener(|this, _: &NewPatch, window, cx| this.confirm_discard(Discard::New, window, cx)))
        .on_action(main.listener(|this, _: &OpenPatch, window, cx| this.open_dialog(window, cx)))
        .on_action(main.listener(|this, open: &OpenPath, window, cx| this.confirm_discard(Discard::Open(open.0.clone()), window, cx)))
        .on_action(main.listener(|this, _: &SavePatch, window, cx| this.save(window, cx)))
        .on_action(main.listener(|this, _: &SavePatchAs, window, cx| this.save_dialog(None, window, cx)))
        .on_action(main.listener(|this, _: &ExportPatch, window, cx| this.export_dialog(window, cx)))
        .on_action(main.listener(|this, _: &CancelExport, window, cx| this.send(Command::CancelExport, window, cx)))
        .on_action(main.listener(|this, _: &Quit, window, cx| this.confirm_discard(Discard::Quit, window, cx)))
        .on_action(main.listener(|this, _: &ClearRecent, window, cx| this.send(Command::ClearRecent, window, cx)))
        .on_action(main.listener(|this, _: &Undo, window, cx| this.send(Command::Undo, window, cx)))
        .on_action(main.listener(|this, _: &Redo, window, cx| this.send(Command::Redo, window, cx)))
        .on_action(main.listener(|this, _: &DuplicateModule, window, cx| this.duplicate(window, cx)))
        .on_action(main.listener(|this, _: &ResetModule, window, cx| {
            if let Some(id) = this.selected() { this.send(Command::ResetModule(id), window, cx); }
        }))
        .on_action(main.listener(|this, _: &DeleteModule, window, cx| {
            if let Some(id) = this.selected() { this.send(Command::Edit(Edit::Remove(id)), window, cx); }
        }))
        .on_action(main.listener(|this, _: &ToggleCollapsed, window, cx| this.toggle_collapsed(window, cx)))
        .on_action(main.listener(|this, _: &FindModule, window, cx| this.find_module(window, cx)))
        .on_action(main.listener(|this, _: &ToggleLibrary, _, cx| this.toggle_pane(PaneKind::Library, cx)))
        .on_action(main.listener(|this, _: &ToggleInspector, _, cx| this.toggle_pane(PaneKind::Inspector, cx)))
        .on_action(main.listener(|this, _: &ToggleMainPreview, _, cx| this.toggle_pane(PaneKind::Preview, cx)))
        .on_action(main.listener(|this, _: &ToggleTimeline, _, cx| this.toggle_pane(PaneKind::Timeline, cx)))
        .on_action(main.listener(|this, _: &ToggleModuleDisplays, _, cx| this.toggle_module_displays(cx)))
        .on_action(main.listener(|this, _: &ToggleOutput, window, cx| this.send(Command::ToggleOutput, window, cx)))
        .on_action(main.listener(|this, _: &CycleCables, _, cx| this.cycle_cables(cx)))
        .on_action(main.listener(|this, _: &ToggleRecording, window, cx| this.toggle_recording(window, cx)))
        .on_action(main.listener(|this, _: &ToggleRecordFromStart, _, cx| this.set_record_from_start(!this.record_from_start, cx)))
        .on_action(main.listener(|this, _: &ToggleLearn, window, cx| {
            let on = !this.session.learning;
            this.send(Command::LearnMode(on), window, cx);
        }))
        .on_action(main.listener(|this, _: &ToggleSceneStore, window, cx| this.send(Command::ToggleSceneStore, window, cx)))
        .on_action(main.listener(|this, scene: &RecallScene, window, cx| this.scene(scene.0, false, window, cx)))
        .on_action(main.listener(|this, _: &TapTempo, window, cx| this.send(Command::Tap, window, cx)))
        .on_action(main.listener(|this, column: &LaunchColumn, window, cx| this.send(Command::LaunchColumn(column.0), window, cx)))
        .on_action(main.listener(|this, scene: &StoreScene, window, cx| this.scene(scene.0, true, window, cx)))
        .on_action(main.listener(|this, pick: &SetResolution, window, cx| {
            let (width, height) = RESOLUTIONS[pick.0];
            let format = Format { width, height, ..this.session.format };
            this.set_format(format, window, cx);
        }))
        .on_action(main.listener(|this, pick: &SetFrameRate, window, cx| {
            let format = Format { fps: RATES[pick.0], ..this.session.format };
            this.set_format(format, window, cx);
        }))
        .on_action(main.listener(|this, pick: &SetAudioInput, window, cx| this.send(Command::SetAudioDevice(pick.0.clone()), window, cx)))
        .on_action(main.listener(|this, pick: &SetOscPort, window, cx| this.send(Command::SetOscPort(pick.0), window, cx)))
        .on_action(main.listener(|this, _: &ShowShortcuts, window, cx| {
            window.activate_window();
            this.shortcuts_dialog(window, cx);
        }))
        .on_action(main.listener(|this, _: &About, window, cx| {
            window.activate_window();
            this.about_dialog(window, cx);
        }))
        .on_action(main.listener(|this, _: &CheckForUpdates, window, cx| {
            window.activate_window();
            this.check_for_update(true, window, cx);
        }))
        .on_action(main.listener(|this, _: &ToggleUpdateChecks, window, cx| {
            let on = !this.session.check_updates;
            this.send(Command::SetUpdateChecks(on), window, cx);
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_modified_patch_asks_before_it_is_discarded() {
        assert_eq!(before_discarding(false), Before::Run);
        assert_eq!(before_discarding(true), Before::Ask);
    }

    #[test]
    fn the_answer_decides_whether_and_where_the_patch_is_saved_before_the_action_runs() {
        assert_eq!(after_answer(Answer::Save, true), Next::Save);
        // A patch without a file asks where to save, and the action waits for that save.
        assert_eq!(after_answer(Answer::Save, false), Next::SaveAs);
        assert_eq!(after_answer(Answer::DontSave, true), Next::Run);
        assert_eq!(after_answer(Answer::DontSave, false), Next::Run);
        assert_eq!(after_answer(Answer::Cancel, true), Next::Stop);
        assert_eq!(after_answer(Answer::Cancel, false), Next::Stop);
    }
}
