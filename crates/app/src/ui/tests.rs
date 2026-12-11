// SPDX-License-Identifier: GPL-3.0-only

use std::sync::atomic::{AtomicUsize, Ordering};

use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    point, px, size, AnyWindowHandle, App, AppContext, Bounds, Entity, Point, ScrollDelta, TestAppContext, Window, WindowBounds,
    WindowOptions,
};
use vbash_core::{def::Family, patch::{Edit, MidiBinding, ModuleId, MORPH_SLOT, PATCH, VIDEO_INTO_CONTROL}};
use vbash_engine::MidiEvent;

use super::{bind_keys, controls::Owner, patch_view::GAP, window::{VbashWindow, GUTTER, NAV, RULER}};
use crate::session::{Command, Session};

fn open(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<VbashWindow>) { open_width(cx, 1440.) }

fn open_width(cx: &mut TestAppContext, width: f32) -> (AnyWindowHandle, Entity<VbashWindow>) {
    // A folder that does not exist: the session finds no user modules, and nothing is left behind.
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let modules = std::env::temp_dir().join(format!("vbash-ui-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    cx.update(|cx| {
        gpui_kit::init(cx);
        bind_keys(cx);
        // Tall enough to show the whole module library without scrolling.
        let bounds = Bounds { origin: Point::default(), size: size(px(width), px(4000.)) };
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
fn export_reports_missing_gpu_without_opening_settings(cx: &mut TestAppContext) {
    let (handle, main) = open(cx);
    act(cx, handle, |window, cx| {
        main.update(cx, |main, _| main.session.status.clear());
        window.dispatch_action(Box::new(super::menus::ExportPatch), cx);
        window.render_frame(cx);
        assert!(window.try_find("export-settings").is_none());
    });
    assert_eq!(read(cx, &main, |s| s.status.clone()), crate::session::NO_GPU);
}

#[gpui_kit::test]
fn timeline_rack_drag_snaps_to_another_lane_and_is_undoable(cx: &mut TestAppContext) {
    use vbash_core::timeline::{Timeline, TIMELINE_KEY, LANES};
    let (handle, main) = open(cx);
    let kind = read(cx, &main, |s| s.registry.get("timeline").unwrap());
    send(cx, handle, &main, Command::Edit(Edit::Add { kind, position: None }));
    let module = ModuleId(1);
    for (lane, start, file, duration) in [(0, 1.0, "first.png", 2.0), (1, 4.0, "marker.png", 1.0)] {
        send(cx, handle, &main, Command::InsertTimelineClips {
            module, lane, start, files: vec![(file.into(), duration)], lengths: Vec::new(),
        });
    }
    act(cx, handle, |window, cx| {
        window.render_frame(cx);
        let canvas = window.find("timeline-rack-canvas-1").bounds();
        // At the initial fit the canvas shows six seconds. Target just short of the other lane's start.
        let left = canvas.left() + px(GUTTER);
        let scale = (canvas.right() - left) / 6.;
        let row = (canvas.size.height - px(RULER + NAV)) / LANES as f32;
        let y = canvas.top() + px(RULER);
        window.drag(point(left + scale * 2., y + row * 0.5), point(left + scale * 4.96, y + row * 3.5), cx);
    });
    cx.run_until_parked();
    let current = |s: &Session| Timeline::parse(s.patch.module(module).unwrap().setting(TIMELINE_KEY));
    read(cx, &main, |s| {
        let timeline = current(s);
        assert!(timeline.lanes[0].clips.is_empty());
        assert_eq!(timeline.lanes[3].clips[0].start, timeline.lanes[1].clips[0].start);
        assert_eq!(timeline.lanes[3].clips[0].path, "first.png");
    });
    send(cx, handle, &main, Command::Undo);
    read(cx, &main, |s| {
        let timeline = current(s);
        assert_eq!(timeline.lanes[0].clips[0].start, 1.0);
        assert_eq!(timeline.lanes.len(), 2);
    });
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
fn module_displays_toggle_without_hiding_dense_controls(cx: &mut TestAppContext) {
    let (handle, main) = open(cx);
    let (model, inputs, outputs, slots) = read(cx, &main, |s| {
        let def = s.registry.get("model").unwrap();
        let inputs = def.input_jacks().count();
        let outputs = def.outputs.len();
        let slots = (0..def.slot_count()).map(|slot| {
            let prefix = if def.slot_spec(slot).choices.is_empty() { "knob" } else { "choice" };
            format!("{prefix}-1-{slot}")
        }).collect::<Vec<_>>();
        (def, inputs, outputs, slots)
    });
    send(cx, handle, &main, Command::Edit(Edit::Add { kind: model, position: None }));
    act(cx, handle, |window, cx| {
        window.click("pane-library-close", cx);
        window.click("pane-inspector-close", cx);
        window.click("pane-preview-close", cx);
        window.render_frame(cx);
        let panel = window.find("module-panel-1").bounds();
        let mut ids = slots;
        ids.extend((0..inputs).map(|k| format!("jack-1-in-{k}")));
        ids.extend((0..outputs).map(|k| format!("jack-1-out-{k}")));
        ids.push("setting-1-path-open".into());
        for on in [false, true, false] {
            assert_eq!(window.try_find("module-display-1").is_some_and(|element| element.visible()), on);
            assert_eq!(window.find("module-panel-1").bounds(), panel);
            for id in &ids {
                let element = window.find(gpui_kit::SharedString::from(id.clone()));
                let bounds = element.bounds();
                assert!(element.visible() && bounds.top() >= panel.top() && bounds.bottom() <= panel.bottom()
                    && bounds.left() >= panel.left() && bounds.right() <= panel.right(), "{id} clipped: {bounds:?} in {panel:?}");
            }
            window.click("module-displays-toggle", cx);
        }
    });
    assert!(!read(cx, &main, |s| s.patch.modules[0].collapsed));
}

#[gpui_kit::test]
fn rack_drag_snaps_rows_and_wheel_reveals_later_panels(cx: &mut TestAppContext) {
    let (handle, main) = open(cx);
    let ramps = read(cx, &main, |s| s.registry.get("ramps").unwrap());
    send(cx, handle, &main, Command::Edit(Edit::Add { kind: ramps.clone(), position: None }));
    act(cx, handle, |window, cx| {
        window.render_frame(cx);
        let before = window.find("module-panel-1").bounds();
        let pitch = before.size.height + px(GAP as f32);
        let grip = window.find("module-1").bounds().center();
        window.drag(grip, grip + point(px(0.), pitch), cx);
        let after = window.find("module-panel-1").bounds();
        assert_eq!(after.origin, before.origin + point(px(0.), pitch));
        assert_eq!(after.size, before.size);
    });

    for _ in 0..14 { send(cx, handle, &main, Command::Edit(Edit::Add { kind: ramps.clone(), position: None })); }
    act(cx, handle, |window, cx| {
        window.render_frame(cx);
        let last = window.find("module-panel-15");
        assert!(!last.visible());
        let start = last.bounds();
        window.scroll("patch-board", ScrollDelta::Pixels(point(px(0.), px(-4000.))), cx);
        let last = window.find("module-panel-15");
        assert!(last.visible());
        let end = last.bounds();
        assert!(end.origin.x < start.origin.x);
        assert_eq!(end.origin.y, start.origin.y);
    });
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

#[gpui_kit::test]
fn morph_slider_moves_scene_time_and_still_supports_learning(cx: &mut TestAppContext) {
    let (handle, main) = open(cx);
    act(cx, handle, |window, cx| window.click("scene-morph-slider", cx));
    assert!((read(cx, &main, |s| s.patch.morph_seconds) - 5.0).abs() < 0.25);
    act(cx, handle, |window, cx| window.press(&command("z"), cx));
    assert_eq!(read(cx, &main, |s| s.patch.morph_seconds), 0.0);
    act(cx, handle, |window, cx| {
        window.click("scene-morph-slider", cx);
        window.click("midi-learn", cx);
        window.click("scene-morph", cx);
    });
    assert_eq!(read(cx, &main, |s| s.learn), Some((PATCH, MORPH_SLOT)));
    send(cx, handle, &main, Command::Midi(MidiEvent::cc(0, 21, 127)));
    send(cx, handle, &main, Command::LearnMode(false));
    send(cx, handle, &main, Command::Midi(MidiEvent::cc(0, 21, 0)));
    assert_eq!(read(cx, &main, |s| s.patch.morph_seconds), 0.0);
}

#[gpui_kit::test]
fn binary_choice_switches_immediately_in_both_directions(cx: &mut TestAppContext) {
    let (handle, main) = open(cx);
    let kind = read(cx, &main, |s| s.registry.get("keyer").unwrap());
    let slot = kind.params.iter().position(|param| param.name == "invert").unwrap();
    let switch = gpui_kit::SharedString::from(format!("choice-1-{slot}"));
    send(cx, handle, &main, Command::Edit(Edit::Add { kind, position: None }));
    for expected in [1.0, 0.0] {
        act(cx, handle, |window, cx| window.click(switch.clone(), cx));
        assert_eq!(read(cx, &main, |s| s.patch.modules[0].values[slot]), expected);
    }
}

#[gpui_kit::test]
fn built_in_faceplates_align_controls_and_keep_patch_points_inside_the_plate(cx: &mut TestAppContext) {
    let (handle, main) = open_width(cx, 2400.);
    let defs = read(cx, &main, |s| s.registry.entries.values()
        .filter(|entry| entry.file.is_none()).filter_map(|entry| entry.def.clone()).collect::<Vec<_>>());
    act(cx, handle, |window, cx| window.click("module-displays-toggle", cx));

    for def in defs {
        send(cx, handle, &main, Command::Edit(Edit::Add { kind: def.clone(), position: None }));
        let module = read(cx, &main, |s| s.patch.modules[0].id);
        let id = module.0;
        let panel_id = gpui_kit::SharedString::from(format!("module-panel-{id}"));

        for collapsed in [false, true] {
            if collapsed { send(cx, handle, &main, Command::Edit(Edit::Collapse(module, true))); }
            act(cx, handle, |window, cx| {
                window.render_frame(cx);
                let panel = window.find(panel_id.clone()).bounds();
                let inside = |key: &str, element: gpui_kit::test::ElementSnapshot| {
                    let bounds = element.bounds();
                    assert!(element.visible() && bounds.top() >= panel.top() && bounds.bottom() <= panel.bottom()
                        && bounds.left() >= panel.left() && bounds.right() <= panel.right(),
                        "{}: {key} clipped: {bounds:?} in {panel:?}", def.name);
                    bounds.center()
                };
                let socket = |window: &mut Window, direction, j| {
                    let key = gpui_kit::SharedString::from(format!("jack-{id}-{direction}-{j}"));
                    inside(&key, window.find(key.clone()));
                    inside(&key, window.within(key.clone()).find("socket"))
                };
                let timeline_open = !collapsed && def.native() == Some(vbash_core::def::Native::Timeline);
                if timeline_open {
                    let layout = |window: &mut Window| {
                        let canvas = gpui_kit::SharedString::from(format!("timeline-rack-canvas-{id}"));
                        let expand = gpui_kit::SharedString::from(format!("timeline-edit-{id}"));
                        let transport = gpui_kit::SharedString::from(format!("timeline-transport-{id}"));
                        let bounds = window.find(canvas.clone()).bounds();
                        inside(&canvas, window.find(canvas.clone()));
                        let expand = inside(&expand, window.find(expand.clone()));
                        let transport = inside(&transport, window.find(transport.clone()));
                        assert!(bounds.size.width >= panel.size.width * 0.6 && bounds.size.height > panel.size.height / 2.,
                            "Timeline lanes must dominate its faceplate: {bounds:?} in {panel:?}");
                        let play = [0, 1].map(|j| socket(window, "in", j));
                        let output = [0, 1, 2].map(|j| socket(window, "out", j));
                        assert!(play.iter().chain(&output).all(|p| p.x > bounds.right() && p.y == play[0].y));
                        let lanes = std::array::from_fn::<_, { vbash_core::timeline::LANES }, _>(|lane| {
                            let control = socket(window, "in", lane + 2);
                            let status = socket(window, "out", lane + 3);
                            assert!(control.x == status.x && control.x > bounds.right()
                                && play[0].y < control.y && control.y < status.y, "Lane {} sockets are not paired", lane + 1);
                            (control, status)
                        });
                        for ((left_in, left_out), (right_in, right_out)) in lanes.iter().zip(lanes.iter().skip(1)) {
                            assert!(left_in.x < right_in.x && left_in.y == right_in.y && left_out.y == right_out.y);
                        }
                        (bounds, expand, transport, play, output, lanes)
                    };
                    let display = gpui_kit::SharedString::from(format!("module-display-{id}"));
                    inside(&display, window.find(display.clone()));
                    let shown = layout(window);
                    window.click("module-displays-toggle", cx);
                    window.render_frame(cx);
                    assert!(window.try_find(display).is_none());
                    assert_eq!(layout(window), shown, "Timeline patch points or controls moved without Displays");
                    window.click("module-displays-toggle", cx);
                    window.render_frame(cx);
                } else {
                    let mut cv_y = None;
                    for (direction, count) in [("in", def.input_jacks().count()), ("out", def.outputs.len())] {
                        let mut previous: Option<Point<gpui_kit::Pixels>> = None;
                        for j in 0..count {
                            let center = socket(window, direction, j);
                            if !collapsed && direction == "in" && j >= def.inputs.len() {
                                assert_eq!(center.y, *cv_y.get_or_insert(center.y), "{}: jack-{id}-{direction}-{j} CV socket off row", def.name);
                            } else {
                                if let Some(prior) = previous && center.x > prior.x {
                                    assert_eq!(center.y, prior.y, "{}: jack-{id}-{direction}-{j} socket off row", def.name);
                                }
                                previous = Some(center);
                            }
                        }
                    }
                }

                if !collapsed {
                    let slot_center = |slot, prefix| {
                        let key = gpui_kit::SharedString::from(format!("{prefix}-{id}-{slot}"));
                        inside(&key, window.find(key.clone()))
                    };
                    let mut previous: Option<Point<gpui_kit::Pixels>> = None;
                    for (slot, param) in def.params.iter().enumerate().filter(|(_, p)| !p.cv) {
                        let center = slot_center(slot, if param.choices.is_empty() { "knob" } else { "choice" });
                        if let Some(prior) = previous && center.x > prior.x {
                            assert_eq!(center.y, prior.y, "{}: {} off the control row", def.name, param.label);
                        }
                        previous = Some(center);
                    }
                    for (cv, (slot, param)) in def.cv_params().enumerate() {
                        let base = slot_center(slot, "knob");
                        let amount = slot_center(def.params.len() + cv, "knob");
                        assert_eq!(base.y, amount.y, "{}: {} base and amount are misaligned", def.name, param.label);
                    }
                }
            });
        }
        send(cx, handle, &main, Command::Edit(Edit::Remove(module)));
    }
}

#[gpui_kit::test]
fn tempo_buttons_halve_and_double_the_tempo(cx: &mut TestAppContext) {
    let (handle, main) = open(cx);
    act(cx, handle, |window, cx| window.click("tempo-double", cx));
    assert_eq!(read(cx, &main, |s| s.patch.bpm), 240.0);
    act(cx, handle, |window, cx| {
        window.render_frame(cx);
        window.click("tempo-half", cx);
    });
    assert_eq!(read(cx, &main, |s| s.patch.bpm), 120.0);
}

#[gpui_kit::test]
fn clip_pads_and_columns_launch_clips(cx: &mut TestAppContext) {
    let (handle, main) = open(cx);
    let bank = read(cx, &main, |s| s.registry.get("clip_bank").unwrap());
    send(cx, handle, &main, Command::Edit(Edit::Add { kind: bank, position: None }));
    send(cx, handle, &main, Command::Edit(Edit::SetSetting { module: ModuleId(1), key: "clip1".into(), value: "/clips/a.mp4".into() }));
    let clip = |cx: &mut TestAppContext| read(cx, &main, |s| {
        let m = &s.patch.modules[0];
        m.values[m.def.slot_index("clip").unwrap()]
    });
    act(cx, handle, |window, cx| window.click("clip-pad-1-0", cx));
    assert_eq!(clip(cx), 1.0);
    // Column 1 finds clip 1 playing already and restarts it.
    act(cx, handle, |window, cx| {
        window.render_frame(cx);
        window.click("column-1", cx);
    });
    assert_eq!((clip(cx), read(cx, &main, |s| s.undo_label())), (1.0, Some("Launch clip 1".to_owned())));
    act(cx, handle, |window, cx| {
        window.render_frame(cx);
        window.click("clip-stop-1", cx);
    });
    assert_eq!(clip(cx), 0.0);
}

#[gpui_kit::test]
fn editing_an_outputs_warp_opens_its_window(cx: &mut TestAppContext) {
    let (handle, main) = open(cx);
    let output = read(cx, &main, |s| s.registry.get("output").unwrap());
    send(cx, handle, &main, Command::Edit(Edit::Add { kind: output, position: None }));
    act(cx, handle, |window, cx| window.click("setting-1-warp-edit", cx));
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 2);
    assert_eq!(read(cx, &main, |s| (s.warp_edit, s.output_open)), (Some(ModuleId(1)), true));
}

#[gpui_kit::test]
fn new_patch_asks_before_it_discards_unsaved_changes(cx: &mut TestAppContext) {
    let (handle, main) = open(cx);
    let ramps = read(cx, &main, |s| s.registry.get("ramps").unwrap());
    send(cx, handle, &main, Command::Edit(Edit::Add { kind: ramps, position: None }));
    assert!(read(cx, &main, |s| s.modified));
    let ask = |cx: &mut TestAppContext, answer: &'static str| act(cx, handle, |window, cx| {
        window.render_frame(cx);
        // The click puts the keyboard focus into the window.
        window.click_at("patch-board", point(px(4.), px(4.)), cx);
        window.press(&command("n"), cx);
        window.render_frame(cx);
        window.click(answer, cx);
    });
    // Cancel leaves the patch as it was.
    ask(cx, "unsaved-cancel");
    assert_eq!(kinds(cx, &main), [(1, "ramps".to_owned())]);
    // Don't Save goes on with New.
    ask(cx, "unsaved-discard");
    assert!(kinds(cx, &main).is_empty());
    assert!(!read(cx, &main, |s| s.modified));
}
