// SPDX-License-Identifier: GPL-3.0-only

//! The main window: toolbar, module library, patch board, main preview, and
//! the loops that feed it engine frames, MIDI and module file changes.

use std::{cell::RefCell, mem, path::PathBuf, rc::Rc, sync::Arc, time::{Duration, Instant}};

use gpui_kit::{
    div, img, point, prelude::*, px, rgb, size, AnyElement, AnyWindowHandle, App, Bounds, Context, FocusHandle, ObjectFit, SharedString,
    TitlebarOptions, WeakEntity, Window, WindowBounds, WindowOptions,
};
use gpui_kit::component::{button::ButtonVariants, tooltip::Tooltip, ActiveTheme, Selectable};
use vbash_core::{def::{Family, ModuleDef, Native}, patch::{Edit, ModuleId, MAX_MORPH, MORPH_SLOT, PATCH, SCENES}};
use vbash_engine::{FrameBundle, Format, OscMessage, Stats, MAIN_PREVIEW};

use super::{
    controls::{button, dim, sender, Choice, ChoiceOwner, Knob, KnobLearn, Owner},
    images::{convert, PreviewImages},
    output_window::{displays, OutputWindow},
    patch_view::{binding_label, family_info, jack_legend, module_info, Devices, ModuleLibrary, PatchView},
    CancelLearn, APP_ID,
};
use crate::{midi::Midi, osc::OscListener, session::{Command, Session}, watch::watch};

const RESOLUTIONS: [(u32, u32); 3] = [(1280, 720), (1920, 1080), (3840, 2160)];
const RATES: [u32; 2] = [30, 60];
/// The OSC input ports to pick from; 0 is off.
const OSC_PORTS: [u16; 6] = [0, 7000, 8000, 9000, 9001, 10000];

/// What the scene strip does, for its tooltip.
const SCENES_HELP: &str = "Scenes save every knob in the patch. Click Store, then a number, to save; click a number to recall it. \
    Recalling glides the knobs there over the Morph time (choices switch halfway). Scenes are saved with the patch, and \
    MIDI Learn or OSC can bind the scene buttons and Morph.";

pub(super) struct VbashWindow {
    pub(super) session: Session,
    images: PreviewImages,
    patch_view: PatchView,
    library: ModuleLibrary,
    /// The module kind the info panel describes.
    pointed: Rc<RefCell<Option<String>>>,
    open_choice: Option<SharedString>,
    focus: FocusHandle,
    /// The output windows, in Output module order.
    outputs: Vec<OutputView>,
    /// Camera and audio device names, read again whenever a device dropdown opens.
    devices: Devices,
    /// The device dropdown the lists were read for.
    devices_for: Option<SharedString>,
    stats: Stats,
    recording_since: Option<Instant>,
    midi: Option<Midi>,
    /// The OSC listener, its port, and where it sends messages (set once the window starts).
    osc: Option<OscListener>,
    osc_bound: u16,
    osc_tx: Option<async_channel::Sender<OscMessage>>,
    _watcher: Option<notify::RecommendedWatcher>,
    title: String,
    choosing: bool,
    /// The scene strip's morph time knob.
    morph_knob: Knob,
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
    fn send(&mut self, cmd: Command, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(error) = self.session.apply(cmd) { self.session.status = error; }
        self.follow_up(window, cx);
    }

    fn pick_file(&mut self, module: ModuleId, key: String, title: String, extensions: Vec<String>, window: &mut Window,
        cx: &mut Context<Self>)
    {
        if mem::replace(&mut self.choosing, true) { return; }
        let mut dialog = rfd::AsyncFileDialog::new().set_parent(window).set_title(title);
        if let Some(dir) = &self.session.file_dir { dialog = dialog.set_directory(dir); }
        if !extensions.is_empty() { dialog = dialog.add_filter("Supported files", &extensions); }
        cx.spawn_in(window, async move |this, cx| {
            let file = dialog.pick_file().await.map(|f| f.path().to_string_lossy().into_owned());
            let _ = this.update_in(cx, |this, window, cx| {
                this.choosing = false;
                if let Some(value) = file { this.send(Command::Edit(Edit::SetSetting { module, key, value }), window, cx); }
            });
        }).detach();
    }
}

fn format_choice(format: Format) -> String { format!("{}×{}", format.width, format.height) }

impl VbashWindow {
    pub fn new(session: Session, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        // Dropping the engine finishes a running recording.
        cx.on_app_quit(|this, _| {
            this.session.engine.take();
            async {}
        }).detach();
        let pointed: Rc<RefCell<Option<String>>> = Rc::default();
        let patch_view = PatchView::new(pointed.clone());
        let library = ModuleLibrary::new(pointed.clone());
        let mut this = Self { session, images: PreviewImages::default(), patch_view, library, pointed, open_choice: None, focus,
            outputs: Vec::new(), devices: Devices::default(), devices_for: None, stats: Stats::default(),
            recording_since: None, midi: None, osc: None, osc_bound: 0, osc_tx: None,
            _watcher: None, title: String::new(), choosing: false,
            morph_knob: Knob::new(cx, 0.0, f64::from(MAX_MORPH), 0.0, |v| format!("{v:.1} s"),
                |v| Command::Edit(Edit::SetMorph(v as f32))).compact() };
        this.follow_up(window, cx);
        this
    }

    /// Starts the engine frame, MIDI and module watcher loops.
    pub fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(engine) = &self.session.engine {
            let frames = engine.frames();
            cx.spawn_in(window, async move |this, cx| {
                while let Ok(bundle) = frames.recv().await {
                    if this.update_in(cx, |this, window, cx| this.on_bundle(bundle, window, cx)).is_err() { break; }
                }
            }).detach();
        }
        let (midi, events) = Midi::start();
        self.midi = Some(midi);
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = events.recv().await {
                let sent = this.update_in(cx, |this, window, cx| this.send(Command::Midi(event), window, cx));
                if sent.is_err() { break; }
            }
        }).detach();
        cx.spawn_in(window, async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            if this.update(cx, |this, _| { if let Some(midi) = &mut this.midi { midi.rescan(); } }).is_err() { break; }
        }).detach();
        let (osc_tx, osc_rx) = async_channel::unbounded();
        self.osc_tx = Some(osc_tx);
        self.listen_osc();
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(message) = osc_rx.recv().await {
                if this.update_in(cx, |this, window, cx| this.send(Command::Osc(message), window, cx)).is_err() { break; }
            }
        }).detach();
        if let Some((watcher, changes)) = watch(&self.session.modules_dir) {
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
    }

    fn on_bundle(&mut self, bundle: FrameBundle, window: &mut Window, cx: &mut Context<Self>) {
        let FrameBundle { outputs, main_preview, previews, controls, stats, events } = bundle;
        let patch = &self.session.patch;
        self.images.update(previews, main_preview, controls, |id| patch.module(id).is_some());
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

    /// (Re)binds the OSC port the session asks for; port 0 is off.
    fn listen_osc(&mut self) {
        let Some(tx) = self.osc_tx.clone() else { return };
        self.osc = None;
        self.osc_bound = self.session.osc_port;
        if self.osc_bound == 0 { return; }
        match OscListener::start(self.osc_bound, tx) {
            Ok(listener) => self.osc = Some(listener),
            Err(error) => self.session.status = error,
        }
    }

    fn follow_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.osc_tx.is_some() && self.session.osc_port != self.osc_bound { self.listen_osc(); }
        let title = self.session.title();
        if title != self.title {
            window.set_window_title(&title);
            self.title = title;
        }
        match (self.session.recording, self.recording_since) {
            (true, None) => self.recording_since = Some(Instant::now()),
            (false, Some(_)) => self.recording_since = None,
            _ => (),
        }
        self.sync_outputs(cx);
        cx.notify();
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
    }

    /// Opens output window `number` for an Output module: fullscreen on its display, else a plain window.
    fn open_output(&mut self, module: ModuleId, display: String, number: usize, cx: &mut Context<Self>) {
        let main = cx.entity().downgrade();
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
            let closing = main.clone();
            let opened = gpui_kit::open_window(options, cx, move |window, cx| {
                window.on_window_should_close(cx, move |_, cx| {
                    let _ = closing.update(cx, |this, cx| this.output_closed(module, cx));
                    true
                });
                cx.new(|cx| OutputWindow::new(window, cx))
            });
            let _ = main.update(cx, |this, cx| {
                let slot = this.outputs.iter_mut().find(|o| o.module == module && o.display == display && o.window.is_none());
                match (opened, slot) {
                    (Ok((handle, view)), Some(slot)) => slot.window = Some((handle, view.downgrade())),
                    // Output went off, or the module or its display changed, while the window opened.
                    (Ok((handle, _)), None) => { let _ = handle.update(cx, |_, window, _| window.remove_window()); }
                    (Err(error), _) => {
                        this.outputs.retain(|o| o.module != module || o.window.is_some());
                        this.session.status = format!("Cannot open the output window: {error}");
                        if this.session.output_open { let _ = this.session.apply(Command::ToggleOutput); }
                    }
                }
                this.sync_outputs(cx);
                cx.notify();
            });
        });
    }

    /// The user closed an output window: Output goes off, closing the others too.
    fn output_closed(&mut self, module: ModuleId, cx: &mut Context<Self>) {
        self.outputs.retain(|o| o.module != module);
        if self.session.output_open { let _ = self.session.apply(Command::ToggleOutput); }
        self.sync_outputs(cx);
        cx.notify();
    }

    /// The Open dialog, in `start` or else the last patch's folder.
    fn open_dialog(&mut self, start: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if mem::replace(&mut self.choosing, true) { return; }
        let mut dialog = rfd::AsyncFileDialog::new().set_parent(window).set_title("Open patch").add_filter("vbash patch", &["vbash"]);
        if let Some(dir) = start.as_ref().or(self.session.patch_dir.as_ref()) { dialog = dialog.set_directory(dir); }
        cx.spawn_in(window, async move |this, cx| {
            let file = dialog.pick_file().await.map(|f| f.path().to_path_buf());
            let _ = this.update_in(cx, |this, window, cx| {
                this.choosing = false;
                if let Some(path) = file { this.send(Command::Open(path), window, cx); }
            });
        }).detach();
    }

    fn save_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if mem::replace(&mut self.choosing, true) { return; }
        let name = self.session.path.as_deref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned())
            .or_else(|| self.session.example.clone()).unwrap_or_else(|| "Untitled.vbash".into());
        let mut dialog = rfd::AsyncFileDialog::new().set_parent(window).set_title("Save patch").add_filter("vbash patch", &["vbash"])
            .set_file_name(name);
        if let Some(dir) = &self.session.patch_dir { dialog = dialog.set_directory(dir); }
        cx.spawn_in(window, async move |this, cx| {
            let file: Option<PathBuf> = dialog.save_file().await.map(|f| f.path().to_path_buf());
            let _ = this.update_in(cx, |this, window, cx| {
                this.choosing = false;
                if let Some(path) = file { this.send(Command::SaveAs(path), window, cx); }
            });
        }).detach();
    }

    fn toolbar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let session = &self.session;
        let format = session.format;
        let resolutions = RESOLUTIONS.iter().map(|&(w, h)| SharedString::from(format!("{w}×{h}"))).collect();
        let resolution = Choice::new("resolution", format_choice(format), resolutions)
            .render(&self.open_choice, cx, move |this: &mut Self, k, window, cx| {
                let (width, height) = RESOLUTIONS[k];
                let format = Format { width, height, ..this.session.format };
                this.send(Command::SetFormat(format), window, cx);
            });
        let rates = RATES.iter().map(|r| SharedString::from(format!("{r} fps"))).collect();
        let rate = Choice::new("fps", format!("{} fps", format.fps), rates).render(&self.open_choice, cx, move |this: &mut Self, k, window, cx| {
            let format = Format { fps: RATES[k], ..this.session.format };
            this.send(Command::SetFormat(format), window, cx);
        });
        let audio_names = self.devices.audio.clone();
        let mut audio_options = vec![SharedString::from("Default input")];
        audio_options.extend(audio_names.iter().map(|n| SharedString::from(n.clone())));
        let heard = if session.audio_device.is_empty() { "Default input" } else { session.audio_device.as_str() };
        let audio = Choice::new("audio-device", format!("Audio: {heard}"), audio_options)
            .render(&self.open_choice, cx, move |this: &mut Self, k, window, cx| {
                let device = k.checked_sub(1).map_or(String::new(), |k| audio_names[k].clone());
                this.send(Command::SetAudioDevice(device), window, cx);
            });
        let port_label = |port: u16| if port == 0 { SharedString::from("Off") } else { SharedString::from(port.to_string()) };
        let osc_port = Choice::new("osc-port", format!("OSC: {}", port_label(session.osc_port)),
            OSC_PORTS.iter().map(|&p| port_label(p)).collect())
            .render(&self.open_choice, cx, move |this: &mut Self, k, window, cx| this.send(Command::SetOscPort(OSC_PORTS[k]), window, cx));
        // A caret beside Open… whose menu opens the bundled examples.
        let examples = session.examples_dir.clone().map(|dir| Choice::new("file-open-more", "", vec!["Open examples…".into()])
            .render(&self.open_choice, cx, move |this: &mut Self, _, window, cx| this.open_dialog(Some(dir.clone()), window, cx)));
        let recording = session.recording;
        let elapsed = self.recording_since.map_or(0, |t| t.elapsed().as_secs());
        let record_label = if recording { format!("● {:02}:{:02}", elapsed / 60, elapsed % 60) } else { "Record".into() };
        let mut record = button("record", record_label).selected(recording).on_click(sender(cx, || Command::ToggleRecording));
        if recording { record = record.danger(); }
        // With media in the patch, a second button rewinds it and records from its first frame.
        let has_media = session.patch.modules.iter().any(|m| m.def.native() == Some(Native::Media));
        let record_from_start = (has_media && !recording).then(|| button("record-from-start", "Record from start")
            .tooltip("Rewinds every media file and starts recording on its first frame")
            .on_click(sender(cx, || Command::RecordFromStart)));
        let learning = session.learning;
        let learn_text = session.learn.and_then(|(module, slot)| {
            if module == PATCH {
                return Some(if slot == MORPH_SLOT { "Learning the morph time — move a control".into() }
                    else { format!("Learning scene {} — press a button", slot + 1) });
            }
            let module = session.patch.module(module)?;
            if let Some(action) = module.def.program_action(usize::from(slot)) {
                let what = ["previous program", "next program", "random program"][action];
                return Some(format!("Learning {} {what} — press a button", module.def.name));
            }
            let (param, amount) = module.def.slot_param(usize::from(slot))?;
            Some(format!("Learning {}.{}{} — move a control", module.def.name, param.label, if amount { " amount" } else { "" }))
        });
        let learn_binding = session.learn.and_then(|(module, slot)| session.patch.binding(module, slot)).map(|b| b.relative);
        let stats = format!("{:.0} fps · {:.1} ms", self.stats.fps, self.stats.frame_ms);
        div().flex().flex_wrap().items_center().gap_2()
            .child(button("file-new", "New").on_click(sender(cx, || Command::New)))
            .child(div().flex().items_center().gap_0p5()
                .child(button("file-open", "Open…").on_click(cx.listener(|this: &mut Self, _, window, cx| this.open_dialog(None, window, cx))))
                .children(examples))
            .child(button("file-save", "Save").on_click(cx.listener(|this: &mut Self, _, window, cx| {
                if this.session.path.is_some() { this.send(Command::Save, window, cx) } else { this.save_dialog(window, cx) }
            })))
            .child(button("file-save-as", "Save As…").on_click(cx.listener(|this: &mut Self, _, window, cx| this.save_dialog(window, cx))))
            .child(div().w(px(12.)))
            .child(resolution)
            .child(rate)
            .child(audio)
            .child(osc_port)
            .child(div().w(px(12.)))
            .child(button("output-toggle", "Output").selected(session.output_open).on_click(sender(cx, || Command::ToggleOutput)))
            .child(record)
            .children(record_from_start)
            .child(button("midi-learn", "MIDI Learn").selected(learning).on_click(sender(cx, move || Command::LearnMode(!learning))))
            .children(learn_text.map(|text| div().flex().items_center().gap_2().child(div().text_sm().text_color(cx.theme().ring).child(text))
                .child(button("learn-clear", "Clear").ghost().on_click(sender(cx, || Command::ClearBinding)))
                .children(learn_binding.map(|relative| button("learn-relative", "Relative").selected(relative)
                    .tooltip("An endless encoder: each tick turns the knob a step")
                    .on_click(sender(cx, || Command::ToggleRelative))))))
            .child(div().flex_1())
            .child(div().id("status").flex().gap_2().text_sm()
                .child(div().text_color(cx.theme().muted_foreground).child(stats))
                .child(div().max_w(px(520.)).truncate().child(session.status.clone())))
            .into_any_element()
    }

    fn info_def(&self) -> Option<Arc<ModuleDef>> {
        let kind = self.pointed.borrow().clone()?;
        self.session.registry.get(&kind).or_else(|| self.session.patch.modules.iter().find(|m| m.kind == kind).map(|m| m.def.clone()))
    }

    /// Reads the device lists again when a device dropdown opens, so devices plugged in later show up.
    fn refresh_devices(&mut self) {
        let open = self.open_choice.clone().filter(|id| id.ends_with("-device"));
        if open.is_some() && open != self.devices_for {
            self.devices = Devices { cameras: vbash_engine::list_cameras(), audio: vbash_engine::list_audio_inputs() };
        }
        self.devices_for = open;
    }

    /// Scene buttons, Store, and the morph time: filled buttons hold a scene, the selected one was recalled last.
    fn scenes(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let session = &self.session;
        let learning = session.learning;
        let buttons = (0..SCENES).map(|k| {
            let slot = k as u16;
            let selected = if learning { session.learn == Some((PATCH, slot)) } else { session.scene == Some(k) };
            let mut b = button(format!("scene-{}", k + 1), format!("{}", k + 1)).selected(selected);
            let stored = session.patch.scenes[k].is_some();
            if !stored { b = b.ghost(); }
            let mut tip = match (session.scene_store, stored) {
                (true, _) => format!("Save every knob as scene {}", k + 1),
                (false, true) => format!("Recall scene {}", k + 1),
                (false, false) => format!("Scene {} is empty: click Store, then this button", k + 1),
            };
            if let Some(label) = binding_label(&session.patch, PATCH, slot) { tip = format!("{tip} ({label})"); }
            b.tooltip(tip).on_click(sender(cx, move || if learning { Command::LearnTarget(PATCH, slot) } else { Command::Scene(k) }))
        }).collect::<Vec<_>>();
        let store = button("scene-store", "Store").selected(session.scene_store)
            .tooltip("Click, then a scene number, to save every knob into it").on_click(sender(cx, || Command::ToggleSceneStore));
        let learn = KnobLearn { pick: learning.then_some(Command::LearnTarget(PATCH, MORPH_SLOT)),
            target: session.learn == Some((PATCH, MORPH_SLOT)), binding: binding_label(&session.patch, PATCH, MORPH_SLOT) };
        let label = div().id("scenes-help").child(dim("Scenes (?)", cx))
            .tooltip(|window, cx| Tooltip::new(SCENES_HELP).build(window, cx)).into_any_element();
        let morph = self.morph_knob.render("scene-morph", "Morph", "Morph time (how long a scene recall glides)",
            f64::from(session.patch.morph_seconds), None,
            learn, window, cx)
            .into_any_element();
        div().flex().items_center().gap_1().child(label).children(buttons).child(store).child(morph).into_any_element()
    }
}

impl Render for VbashWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.images.drop_retired(window);
        self.refresh_devices();
        let toolbar = self.toolbar(cx);
        let scenes = self.scenes(window, cx);
        let library = self.library.render(&self.session, cx);
        let Self { session, images, patch_view, open_choice, devices, .. } = self;
        let board = patch_view.render(session, images, open_choice, devices, window, cx);
        let main = images.main_preview();
        let family = self.pointed.borrow().as_deref().and_then(|k| k.strip_prefix("family:")).and_then(Family::parse);
        let info = match family {
            Some(family) => family_info(family, &self.session.registry.family(family), cx),
            None => module_info(self.info_def(), cx),
        };
        let theme = cx.theme();
        div().id("vbash-window").track_focus(&self.focus).key_context("VbashWindow")
            .on_action(cx.listener(|this: &mut Self, _: &CancelLearn, window, cx| this.send(Command::LearnMode(false), window, cx)))
            .size_full().flex().flex_col().gap_2().p_3()
            .bg(theme.background).text_color(theme.foreground)
            .child(toolbar)
            .child(scenes)
            .child(div().flex_1().min_h_0().flex().gap_3()
                .child(div().id("library").w(px(220.)).flex_none().overflow_y_scroll().child(library))
                .child(div().flex_1().min_w_0().min_h_0().flex().child(board))
                .child(div().w(px(MAIN_PREVIEW[0] as f32)).flex_none().flex().flex_col().gap_2()
                    .child(div().id("main-preview").w(px(MAIN_PREVIEW[0] as f32)).h(px(MAIN_PREVIEW[1] as f32)).bg(rgb(0x000000))
                        .children(main.map(|image| img(image).size_full().object_fit(ObjectFit::Contain))))
                    .child(dim(if self.session.engine.is_some() { "Main output" } else { "No engine" }, cx))
                    .child(info)
                    .child(jack_legend(cx))))
    }
}
