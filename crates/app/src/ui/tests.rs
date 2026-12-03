// SPDX-License-Identifier: GPL-3.0-only

use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    point, px, size, AnyWindowHandle, App, AppContext, Bounds, Entity, Point, ScrollDelta, TestAppContext, Window, WindowBounds,
    WindowOptions,
};
use vbash_core::{def::Family, patch::{Edit, MidiBinding, ModuleId, VIDEO_INTO_CONTROL}};
use vbash_engine::MidiEvent;

use super::{bind_keys, controls::Owner, window::VbashWindow};
use crate::session::{Command, Session};

fn open(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<VbashWindow>) {
    let modules = std::env::temp_dir().join(format!("vbash-ui-test-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&modules);
    cx.update(|cx| {
        gpui_kit::init(cx);
        bind_keys(cx);
        // Tall enough to show the whole module library without scrolling.
        let bounds = Bounds { origin: Point::default(), size: size(px(1440.), px(4000.)) };
        let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() };
        let session = Session::new(None, modules, None);
        gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| VbashWindow::new(session, window, cx))).expect("open test window")
    })
}

fn act<R>(cx: &mut TestAppContext, handle: AnyWindowHandle, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
    cx.update_window(handle, |_, window, cx| f(window, cx)).expect("test window is open")
}

fn send(cx: &mut TestAppContext, handle: AnyWindowHandle, main: &Entity<VbashWindow>, cmd: Command) {
    act(cx, handle, |window, cx| main.update(cx, |main, cx| main.send(cmd, window, cx)));
}

fn read<R>(cx: &mut TestAppContext, main: &Entity<VbashWindow>, f: impl FnOnce(&Session) -> R) -> R {
    main.read_with(cx, |main, _| f(&main.session))
}

fn kinds(cx: &mut TestAppContext, main: &Entity<VbashWindow>) -> Vec<(u32, String)> {
    read(cx, main, |s| s.patch.modules.iter().map(|m| (m.id.0, m.kind.clone())).collect())
}

#[gpui_kit::test]
fn library_drags_add_modules_and_jacks_patch(cx: &mut TestAppContext) {
    let (handle, main) = open(cx);
    act(cx, handle, |window, cx| {
        window.drag_to("module-library-ramps", "patch-board", cx);
        window.drag_to("module-library-oscillator", "patch-board", cx);
    });
    assert_eq!(kinds(cx, &main), [(1, "ramps".to_owned()), (2, "oscillator".to_owned())]);
    act(cx, handle, |window, cx| window.drag_to("jack-1-out-0", "jack-2-in-0", cx));
    assert_eq!(read(cx, &main, |s| s.patch.cables.len()), 1);
    act(cx, handle, |window, cx| window.click("jack-2-in-0", cx));
    assert_eq!(read(cx, &main, |s| s.patch.cables.len()), 0);
}

#[gpui_kit::test]
fn video_into_control_jack_is_refused(cx: &mut TestAppContext) {
    let (handle, main) = open(cx);
    act(cx, handle, |window, cx| {
        window.drag_to("module-library-oscillator", "patch-board", cx);
        window.drag_to("module-library-lfo", "patch-board", cx);
    });
    assert_eq!(kinds(cx, &main), [(1, "oscillator".to_owned()), (2, "lfo".to_owned())]);
    act(cx, handle, |window, cx| window.drag_to("jack-1-out-0", "jack-2-in-0", cx));
    assert_eq!(read(cx, &main, |s| s.patch.cables.len()), 0);
    assert_eq!(read(cx, &main, |s| s.status.clone()), VIDEO_INTO_CONTROL);
}

#[gpui_kit::test]
fn midi_learn_binds_and_moves_a_knob(cx: &mut TestAppContext) {
    let (handle, main) = open(cx);
    act(cx, handle, |window, cx| window.drag_to("module-library-ramps", "patch-board", cx));
    send(cx, handle, &main, Command::LearnMode(true));
    act(cx, handle, |window, cx| window.click("knob-1-0", cx));
    assert_eq!(read(cx, &main, |s| s.learn), Some((ModuleId(1), 0)));
    send(cx, handle, &main, Command::Midi(MidiEvent::cc(0, 21, 127)));
    assert_eq!(read(cx, &main, |s| s.patch.midi.clone()),
        [MidiBinding { channel: 0, cc: 21, module: ModuleId(1), slot: 0, relative: false }]);
    send(cx, handle, &main, Command::LearnMode(false));
    send(cx, handle, &main, Command::Midi(MidiEvent::cc(0, 21, 0)));
    let (value, min) = read(cx, &main, |s| {
        let m = &s.patch.modules[0];
        (m.values[0], m.def.slot_spec(0).min)
    });
    assert_eq!(value, min);
}

#[gpui_kit::test]
fn programs_add_from_the_library_and_step_by_button_and_midi(cx: &mut TestAppContext) {
    let (handle, main) = open(cx);
    act(cx, handle, |window, cx| window.drag_to("module-library-family-gen", "patch-board", cx));
    let gens: Vec<String> = read(cx, &main, |s| s.registry.family(Family::Gen).iter().map(|d| d.id.clone()).collect());
    let at = gens.iter().position(|g| *g == kinds(cx, &main)[0].1).expect("a gen program");
    act(cx, handle, |window, cx| window.click("program-next-1", cx));
    assert_eq!(kinds(cx, &main)[0].1, gens[(at + 1) % gens.len()]);
    send(cx, handle, &main, Command::LearnMode(true));
    act(cx, handle, |window, cx| window.click("program-prev-1", cx));
    send(cx, handle, &main, Command::Midi(MidiEvent::cc(0, 30, 127)));
    send(cx, handle, &main, Command::LearnMode(false));
    // A button press steps back once; its release does nothing.
    send(cx, handle, &main, Command::Midi(MidiEvent::cc(0, 30, 127)));
    send(cx, handle, &main, Command::Midi(MidiEvent::cc(0, 30, 0)));
    assert_eq!(kinds(cx, &main)[0].1, gens[at]);
}

#[gpui_kit::test]
fn text_settings_commit_on_enter(cx: &mut TestAppContext) {
    let (handle, main) = open(cx);
    act(cx, handle, |window, cx| window.drag_to("module-library-osc", "patch-board", cx));
    act(cx, handle, |window, cx| {
        window.click("setting-1-address", cx);
        window.press("ctrl-a", cx);
        window.input("/fader/7", cx);
        window.press("enter", cx);
    });
    assert_eq!(read(cx, &main, |s| s.patch.modules[0].setting("address").to_owned()), "/fader/7");
}

#[gpui_kit::test]
fn scene_buttons_store_and_recall(cx: &mut TestAppContext) {
    let (handle, main) = open(cx);
    act(cx, handle, |window, cx| window.drag_to("module-library-ramps", "patch-board", cx));
    act(cx, handle, |window, cx| {
        window.click("scene-store", cx);
        window.click("scene-3", cx);
    });
    let stored = read(cx, &main, |s| s.patch.modules[0].values[0]);
    assert!(read(cx, &main, |s| s.patch.scenes[2].is_some() && !s.scene_store));
    send(cx, handle, &main, Command::Edit(Edit::SetParam { module: ModuleId(1), slot: 0, value: stored + 0.25 }));
    act(cx, handle, |window, cx| window.click("scene-3", cx));
    assert_eq!(read(cx, &main, |s| s.patch.modules[0].values[0]), stored);
}

#[gpui_kit::test]
fn output_opens_a_window_per_output_module(cx: &mut TestAppContext) {
    let (handle, main) = open(cx);
    let output = read(cx, &main, |s| s.registry.get("output").unwrap());
    for _ in 0..2 { send(cx, handle, &main, Command::Edit(Edit::Add { kind: output.clone(), position: None })); }
    act(cx, handle, |window, cx| window.click("output-toggle", cx));
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 3);
    send(cx, handle, &main, Command::Edit(Edit::Remove(ModuleId(1))));
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 2);
    act(cx, handle, |window, cx| window.click("output-toggle", cx));
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1);
}

#[gpui_kit::test]
fn scrolling_over_a_knob_turns_it_without_clicking_first(cx: &mut TestAppContext) {
    let (handle, main) = open(cx);
    act(cx, handle, |window, cx| window.drag_to("module-library-ramps", "patch-board", cx));
    let unit = |cx: &mut TestAppContext| read(cx, &main, |s| {
        let m = &s.patch.modules[0];
        m.def.slot_spec(1).to_unit(m.values[1])
    });
    let before = unit(cx);
    // Three notches up before the next redraw add up, 2% of the range each.
    act(cx, handle, |window, cx| for _ in 0..3 { window.scroll("knob-1-1", ScrollDelta::Lines(point(0.0, 1.0)), cx); });
    assert!((unit(cx) - before - 0.06).abs() < 1e-4, "{before} -> {}", unit(cx));
    act(cx, handle, |window, cx| window.scroll("knob-1-1", ScrollDelta::Lines(point(0.0, -1.0)), cx));
    assert!((unit(cx) - before - 0.04).abs() < 1e-4, "{before} -> {}", unit(cx));
}

/// A shortcut with the platform's command modifier, as the app binds it.
fn command(key: &str) -> String { format!("{}-{key}", if cfg!(target_os = "macos") { "cmd" } else { "ctrl" }) }

#[gpui_kit::test]
fn shortcuts_act_on_the_clicked_module(cx: &mut TestAppContext) {
    let (handle, main) = open(cx);
    act(cx, handle, |window, cx| window.drag_to("module-library-ramps", "patch-board", cx));
    act(cx, handle, |window, cx| {
        window.click("module-1", cx);
        window.press(&command("d"), cx);
    });
    assert_eq!(kinds(cx, &main), [(1, "ramps".to_owned()), (2, "ramps".to_owned())]);
    // The copy is selected: Delete removes it, and undo brings it back.
    act(cx, handle, |window, cx| window.press("delete", cx));
    assert_eq!(kinds(cx, &main), [(1, "ramps".to_owned())]);
    act(cx, handle, |window, cx| window.press(&command("z"), cx));
    assert_eq!(kinds(cx, &main), [(1, "ramps".to_owned()), (2, "ramps".to_owned())]);
    // A click on the empty board selects nothing, so Delete does nothing. The drop put the panel at the board's middle.
    act(cx, handle, |window, cx| {
        window.click_at("patch-board", point(px(4.), px(4.)), cx);
        window.press("delete", cx);
    });
    assert_eq!(kinds(cx, &main).len(), 2);
}

#[gpui_kit::test]
fn find_module_adds_the_first_match_on_enter(cx: &mut TestAppContext) {
    let (handle, main) = open(cx);
    act(cx, handle, |window, cx| {
        window.press(&command("f"), cx);
        window.input("ramp", cx);
        window.press("enter", cx);
    });
    assert_eq!(kinds(cx, &main), [(1, "ramps".to_owned())]);
}
