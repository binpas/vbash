// SPDX-License-Identifier: GPL-3.0-only

//! Headless renders at 64×36, read back through `FullReadback`.

use std::{sync::Arc, time::{Duration, Instant}};

use vbash_core::{
    def::{clip_key, parse_shader},
    patch::{Edit, ModuleId, Patch},
    timeline::{Clip, Lane, Timeline, TIMELINE_KEY},
    warp::WARP_KEY,
};
use vbash_engine::{registry::Registry, Engine, EngineEvent, EngineMsg, Format, FrameBundle, MidiEvent, PortKey, Tempo};

mod common;
use common::{add, connect, control, jack, media_patch, output_key, recv, set, setting, still, wait_until, Running, Scratch, STALL};

const W: u32 = 64;
const H: u32 = 36;

fn engine() -> Running {
    let engine = common::start(Format { width: W, height: H, fps: 60 });
    engine.send(EngineMsg::FullReadback(true));
    engine
}

fn load(engine: &Engine, patch: &Patch) { engine.send(EngineMsg::Load(Arc::new(patch.clone()))); }

/// The next bundle with output images.
fn next(engine: &Engine) -> FrameBundle {
    let deadline = Instant::now() + STALL;
    loop {
        let bundle = recv(engine, deadline, "an output image");
        if !bundle.outputs.is_empty() { return bundle; }
        assert!(Instant::now() < deadline, "no output image within 5 s");
    }
}

/// The BGRA bytes of one pixel of the main output.
fn pixel(bundle: &FrameBundle, x: u32, y: u32) -> [u8; 4] {
    bundle.outputs[0].1.get_pixel(x, y).0
}

/// A bundle rendered `frames` frames after the newest one: messages sent before the call have arrived by then.
fn later(engine: &Engine, frames: u64) -> FrameBundle {
    while engine.frames().try_recv().is_ok() {}
    let start = next(engine).stats.frame;
    loop {
        let bundle = next(engine);
        if bundle.stats.frame >= start + frames { return bundle; }
    }
}

/// Skips the frames rendered before the patch arrived.
fn settled(engine: &Engine) -> FrameBundle {
    for _ in 0..5 { next(engine); }
    next(engine)
}

/// The module previews of a bundle rendered after the patch arrived, failing on any `ModuleError` on the way.
fn previews_without_errors(engine: &Engine) -> Vec<(PortKey, image::RgbaImage)> {
    let deadline = Instant::now() + STALL;
    let mut frames = 0;
    loop {
        let bundle = recv(engine, deadline, "module previews");
        let errors: Vec<_> = bundle.events.iter().filter(|e| matches!(e, EngineEvent::ModuleError { .. })).collect();
        assert!(errors.is_empty(), "{errors:?}");
        frames += 1;
        if frames > 6 && !bundle.previews.is_empty() { return bundle.previews; }
        assert!(Instant::now() < deadline, "no previews within 5 s");
    }
}

fn flat(tile: &image::RgbaImage) -> bool {
    let first = tile.get_pixel(0, 0);
    tile.pixels().all(|p| p == first)
}

#[test]
fn ramps_h_is_a_horizontal_ramp() {
    let registry = Registry::builtins();
    let engine = engine();
    let mut patch = Patch::default();
    let ramps = add(&mut patch, &registry, "ramps");
    let output = add(&mut patch, &registry, "output");
    connect(&mut patch, (ramps, "h"), (output, "in"));
    load(&engine, &patch);
    let bundle = settled(&engine);
    for x in 0..W {
        let expected = (x as f32 + 0.5) / W as f32 * 255.0;
        let blue = f32::from(pixel(&bundle, x, 18)[0]);
        assert!((blue - expected).abs() <= 2.0, "x {x}: {blue} vs {expected}");
    }
}

#[test]
fn previews_are_independent_of_each_other_and_full_output() {
    let registry = Registry::builtins();
    let engine = engine();
    let mut patch = Patch::default();
    let ramps = add(&mut patch, &registry, "ramps");
    let lfo = add(&mut patch, &registry, "lfo");
    let output = add(&mut patch, &registry, "output");
    connect(&mut patch, (ramps, "h"), (output, "in"));
    load(&engine, &patch);

    let check = |modules: bool, main: bool, full: bool| {
        while engine.frames().try_recv().is_ok() {}
        let deadline = Instant::now() + STALL;
        let mut first = None;
        loop {
            assert!(Instant::now() < deadline, "no settled frame with modules={modules}, main={main}, full={full}");
            let bundle = recv(&engine, deadline, "a settled frame");
            let frame = bundle.stats.frame;
            // Skip queued/in-flight bundles and frames that would not draw previews anyway.
            if frame < *first.get_or_insert(frame) + 4 { continue; }
            if !modules && !main && !full { assert_eq!(frame % 2, 0, "UI-only cadence"); }
            if frame % 2 != 0 { continue; }
            assert_eq!(!bundle.previews.is_empty(), modules);
            assert_eq!(bundle.main_preview.is_some(), main);
            assert_eq!(!bundle.outputs.is_empty(), full);
            assert!(bundle.controls.iter().any(|(key, _)| *key == (lfo, 0)));
            if modules {
                assert!(bundle.previews.iter().any(|(key, _)| *key == (ramps, 0)));
                assert!(bundle.previews.iter().any(|(key, _)| *key == (lfo, 0)));
            }
            if full {
                assert_eq!(bundle.outputs[0].0, output);
                assert!((127..=132).contains(&pixel(&bundle, W / 2, H / 2)[0]));
            }
            break;
        }
    };
    check(false, true, true);
    engine.send(EngineMsg::SetPreviews { modules: true, main: true });
    check(true, true, true);
    engine.send(EngineMsg::SetPreviews { modules: false, main: true });
    check(false, true, true);
    engine.send(EngineMsg::SetPreviews { modules: true, main: false });
    check(true, false, true);
    engine.send(EngineMsg::SetPreviews { modules: false, main: false });
    check(false, false, true);
    engine.send(EngineMsg::FullReadback(false));
    check(false, false, false);
    engine.send(EngineMsg::SetPreviews { modules: false, main: true });
    check(false, true, false);
}

#[test]
fn each_output_shows_its_own_input() {
    let registry = Registry::builtins();
    let engine = engine();
    let mut patch = Patch::default();
    let ramps = add(&mut patch, &registry, "ramps");
    let main = add(&mut patch, &registry, "output");
    let second = add(&mut patch, &registry, "output");
    connect(&mut patch, (ramps, "h"), (main, "in"));
    connect(&mut patch, (ramps, "v"), (second, "in"));
    load(&engine, &patch);
    let bundle = settled(&engine);
    let ids: Vec<ModuleId> = bundle.outputs.iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, [main, second]);
    let image = &bundle.outputs[1].1;
    // The main output ramps left to right, the second one top to bottom.
    assert!(pixel(&bundle, W - 1, 0)[0] > 200 && pixel(&bundle, 0, H - 1)[0] < 50);
    assert!(image.get_pixel(W - 1, 0)[0].abs_diff(image.get_pixel(0, 0)[0]) <= 2);
    assert!(image.get_pixel(0, 0)[0].abs_diff(image.get_pixel(0, H - 1)[0]) > 200);
}

#[test]
fn replacing_two_outputs_with_a_patch_without_any_keeps_the_engine_running() {
    let registry = Registry::builtins();
    let engine = engine();
    let mut patch = Patch::default();
    let ramps = add(&mut patch, &registry, "ramps");
    let main = add(&mut patch, &registry, "output");
    let second = add(&mut patch, &registry, "output");
    connect(&mut patch, (ramps, "h"), (main, "in"));
    connect(&mut patch, (ramps, "v"), (second, "in"));
    load(&engine, &patch);
    assert_eq!(settled(&engine).outputs.len(), 2);
    load(&engine, &Patch::default());
    // A panic in the engine ends its thread: it reports `Fatal`, which `recv` turns into a failure, and the channel then closes.
    let deadline = Instant::now() + STALL;
    let mut first = None;
    loop {
        let bundle = recv(&engine, deadline, "the engine to run on");
        if bundle.stats.frame >= *first.get_or_insert(bundle.stats.frame) + 10 { break; }
        assert!(Instant::now() < deadline, "the engine did not run on");
    }
}

#[test]
fn text_draws_where_x_puts_it_and_reveal_hides_it() {
    let registry = Registry::builtins();
    let engine = engine();
    let mut patch = Patch::default();
    let text = add(&mut patch, &registry, "text");
    patch.apply(Edit::SetSetting { module: text, key: "text".into(), value: "HH".into() }).unwrap();
    set(&mut patch, text, "size", 400.0);
    let output = add(&mut patch, &registry, "output");
    connect(&mut patch, (text, "out"), (output, "in"));
    // The mean x of the lit pixels, and how many there are.
    let lit = |bundle: &FrameBundle| {
        let xs: Vec<u32> = (0..W).flat_map(|x| (0..H).map(move |y| (x, y))).filter(|&(x, y)| pixel(bundle, x, y)[0] > 128)
            .map(|(x, _)| x).collect();
        (xs.iter().sum::<u32>() as f32 / xs.len().max(1) as f32, xs.len())
    };
    load(&engine, &patch);
    let (center, count) = lit(&settled(&engine));
    assert!(count > 10 && (center - W as f32 / 2.0).abs() < 3.0, "{center} {count}");
    set(&mut patch, text, "x", 0.25);
    load(&engine, &patch);
    let (moved, _) = lit(&settled(&engine));
    assert!((moved - center - W as f32 / 4.0).abs() < 3.0, "{moved}");
    set(&mut patch, text, "reveal", 0.0);
    load(&engine, &patch);
    assert_eq!(lit(&settled(&engine)).1, 0);
}

#[test]
fn model_draws_a_lit_cube_with_depth_and_reports_files_that_are_not_obj() {
    let registry = Registry::builtins();
    let engine = engine();
    let mut patch = Patch::default();
    let model = add(&mut patch, &registry, "model");
    set(&mut patch, model, "spin", 0.0);
    let output = add(&mut patch, &registry, "output");
    connect(&mut patch, (model, "out"), (output, "in"));
    // The light falls on the front face from the camera's side, or from behind the cube, where only the ambient floor is left.
    set(&mut patch, model, "light", 0.0);
    load(&engine, &patch);
    let lit = pixel(&settled(&engine), W / 2, H / 2)[0];
    set(&mut patch, model, "light", 0.5);
    load(&engine, &patch);
    let bundle = settled(&engine);
    let unlit = pixel(&bundle, W / 2, H / 2)[0];
    assert!(unlit > 10 && lit > unlit + 100, "lit {lit}, unlit {unlit}");
    assert_eq!(pixel(&bundle, 0, 0), [0, 0, 0, 255]);
    // The front face sits about 2.4 units from the camera: depth (5 − 2.4) / 4.
    connect(&mut patch, (model, "depth"), (output, "in"));
    load(&engine, &patch);
    let depth = pixel(&settled(&engine), W / 2, H / 2)[0];
    assert!((140..190).contains(&depth), "{depth}");
    let path = std::env::temp_dir().join(format!("vbash-not-a-model-{}.obj", std::process::id()));
    std::fs::write(&path, "hello").unwrap();
    set(&mut patch, model, "shape", 4.0);
    setting(&mut patch, model, "path", path.to_string_lossy());
    load(&engine, &patch);
    let deadline = Instant::now() + STALL;
    let message = loop {
        let bundle = recv(&engine, deadline, "a module error");
        let error = bundle.events.into_iter().find_map(|e| match e { EngineEvent::ModuleError { message, .. } => Some(message), _ => None });
        if let Some(message) = error { break message; }
        assert!(Instant::now() < deadline, "no error within 5 s");
    };
    let _ = std::fs::remove_file(&path);
    assert!(message.ends_with(".obj: not an OBJ file"), "{message}");
}

#[test]
fn square_oscillator_splits_the_frame() {
    let registry = Registry::builtins();
    let engine = engine();
    let mut patch = Patch::default();
    let osc = add(&mut patch, &registry, "oscillator");
    let output = add(&mut patch, &registry, "output");
    set(&mut patch, osc, "shape", 3.0);
    set(&mut patch, osc, "freq", 1.0);
    connect(&mut patch, (osc, "out"), (output, "in"));
    load(&engine, &patch);
    let bundle = settled(&engine);
    for x in 0..W {
        let expected = if x < W / 2 { 255 } else { 0 };
        assert_eq!(pixel(&bundle, x, 18), [expected, expected, expected, 255], "x {x}");
    }
}

const COUNTER: &str = "//! id = \"counter\"\n//! name = \"Counter\"\n//! category = \"generator\"\n\
//! [[outputs]]\n//! name = \"out\"\n//! kind = \"mono\"\n\
fn render(uv: vec2f) -> Out { var o: Out; o.out = f32(vb_frame() % 256u) / 255.0; return o; }\n";

#[test]
fn frame_delay_shows_older_frames() {
    let registry = Registry::builtins();
    let engine = engine();
    let mut patch = Patch::default();
    let counter = Arc::new(parse_shader("counter.wgsl", COUNTER).unwrap());
    patch.apply(Edit::Add { kind: counter, position: None }).unwrap();
    let counter = patch.modules.last().unwrap().id;
    let delay = add(&mut patch, &registry, "delay");
    let output = add(&mut patch, &registry, "output");
    set(&mut patch, delay, "frames", 3.0);
    connect(&mut patch, (counter, "out"), (delay, "in"));
    connect(&mut patch, (delay, "out"), (output, "in"));
    load(&engine, &patch);
    // The delay shows black until its history has filled, and the patch may arrive any number of frames into the
    // run: the first frame with a picture is the origin.
    let deadline = Instant::now() + STALL;
    let (mut shown, mut checked) = (false, 0);
    while checked < 30 {
        assert!(Instant::now() < deadline, "the delay never showed a picture");
        let bundle = next(&engine);
        let value = pixel(&bundle, W / 2, H / 2)[0];
        shown |= value != 0;
        if !shown { continue; }
        let expected = bundle.stats.frame.checked_sub(3).map(|frame| (frame % 256) as u8);
        assert_eq!(Some(value), expected, "frame {}", bundle.stats.frame);
        checked += 1;
    }
}

#[test]
fn feedback_decays_by_its_amount() {
    let registry = Registry::builtins();
    let engine = engine();
    let mut patch = Patch::default();
    let osc = add(&mut patch, &registry, "oscillator");
    let feedback = add(&mut patch, &registry, "feedback");
    let output = add(&mut patch, &registry, "output");
    set(&mut patch, osc, "shape", 3.0);
    set(&mut patch, osc, "freq", 0.0);
    set(&mut patch, feedback, "amount", 0.5);
    set(&mut patch, feedback, "zoom", 1.0);
    set(&mut patch, feedback, "mode", 0.0);
    connect(&mut patch, (osc, "out"), (feedback, "in"));
    connect(&mut patch, (feedback, "out"), (output, "in"));
    load(&engine, &patch);
    let center = |b: &FrameBundle| pixel(b, W / 2, H / 2)[0];
    let looped = jack(&patch, feedback, "in");
    // Each round feeds the white in, then cuts it off so the picture halves every frame. The readback skips frames
    // when it is busy, so rounds repeat until two consecutive frames of a decay were seen twice.
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut pairs = 0;
    while pairs < 2 {
        assert!(Instant::now() < deadline, "saw {pairs} decaying frame pairs");
        while center(&next(&engine)) != 255 { assert!(Instant::now() < deadline, "the picture never reached white"); }
        patch.apply(Edit::Disconnect((feedback, looped))).unwrap();
        load(&engine, &patch);
        let mut last: Option<(u64, u8)> = None;
        let round = Instant::now() + Duration::from_secs(3);
        while Instant::now() < round {
            let bundle = next(&engine);
            let now = (bundle.stats.frame, center(&bundle));
            if let Some((frame, value)) = last {
                if now.0 == frame + 1 && value > 16 && value < 255 {
                    let half = f32::from(value) / 2.0;
                    assert!((f32::from(now.1) - half).abs() <= 1.0, "{value} then {}", now.1);
                    pairs += 1;
                }
            }
            last = Some(now);
            if now.1 == 0 { break; }
        }
        connect(&mut patch, (osc, "out"), (feedback, "in"));
        load(&engine, &patch);
    }
}

/// White in columns 28..=36.
const BAR: &str = "//! id = \"bar\"\n//! name = \"Bar\"\n//! category = \"generator\"\n\
//! [[outputs]]\n//! name = \"out\"\n//! kind = \"mono\"\n\
fn render(uv: vec2f) -> Out { var o: Out; let x = floor(uv.x * vb_resolution().x); o.out = select(0.0, 1.0, x >= 28.0 && x <= 36.0); return o; }\n";

#[test]
fn blur_softens_a_bar_and_radius_zero_passes_it() {
    let registry = Registry::builtins();
    let engine = engine();
    let mut patch = Patch::default();
    patch.apply(Edit::Add { kind: Arc::new(parse_shader("bar.wgsl", BAR).unwrap()), position: None }).unwrap();
    let dot = patch.modules[0].id;
    let blur = add(&mut patch, &registry, "blur");
    let output = add(&mut patch, &registry, "output");
    connect(&mut patch, (dot, "out"), (blur, "in"));
    connect(&mut patch, (blur, "out"), (output, "in"));
    set(&mut patch, blur, "radius", 1.0);
    load(&engine, &patch);
    let bundle = settled(&engine);
    let row: Vec<u8> = (0..W).map(|x| pixel(&bundle, x, 18)[0]).collect();
    // The edges soften outward and inward, and far pixels stay black.
    assert!(row[32] > 128 && row[36] < 255 && row[28] < 255, "{row:?}");
    for x in 37..40 { assert!(row[x] > 0 && row[x + 1] <= row[x], "{row:?}"); }
    for x in 25..28 { assert!(row[x] > 0 && row[x - 1] <= row[x], "{row:?}"); }
    assert_eq!(row[5], 0, "{row:?}");
    set(&mut patch, blur, "radius", 0.0);
    load(&engine, &patch);
    let bundle = settled(&engine);
    assert_eq!(pixel(&bundle, 32, 18)[0], 255);
    assert_eq!(pixel(&bundle, 37, 18)[0], 0);
}

const LISTENER: &str = "//! id = \"listener\"\n//! name = \"Listener\"\n//! category = \"generator\"\n//! audio = true\n\
//! [[outputs]]\n//! name = \"out\"\n//! kind = \"mono\"\n\
fn render(uv: vec2f) -> Out { var o: Out; o.out = audio_wave(uv.x).x + audio_spectrum(uv.x) + audio_level() + since_beat() * 0.0; return o; }\n";

#[test]
fn audio_shaders_build() {
    let registry = Registry::builtins();
    let engine = engine();
    let mut patch = Patch::default();
    patch.apply(Edit::Add { kind: Arc::new(parse_shader("listener.wgsl", LISTENER).unwrap()), position: None }).unwrap();
    let listener = patch.modules[0].id;
    let output = add(&mut patch, &registry, "output");
    connect(&mut patch, (listener, "out"), (output, "in"));
    load(&engine, &patch);
    let deadline = Instant::now() + STALL;
    for _ in 0..10 {
        let bundle = recv(&engine, deadline, "the audio shader's pipeline");
        let errors: Vec<_> = bundle.events.iter().filter(|e| matches!(e, EngineEvent::ModuleError { .. })).collect();
        assert!(errors.is_empty(), "{errors:?}");
    }
}

/// A geometry module with `vertices` of `primitive`; `body` returns the `Point` of vertex `v`.
fn geometry(primitive: &str, vertices: u32, body: &str) -> Arc<vbash_core::def::ModuleDef> {
    let text = format!("//! id = \"shape_{primitive}\"\n//! name = \"G\"\n//! category = \"generator\"\n//! type = \"geometry\"\n\
        //! geometry = {{ primitive = \"{primitive}\", vertices = {vertices} }}\n\
        //! [[outputs]]\n//! name = \"out\"\n//! kind = \"rgb\"\n\
        fn vertex(v: u32, i: u32) -> Point {{ {body} }}\n");
    Arc::new(parse_shader("g.wgsl", &text).unwrap())
}

fn draw(kind: Arc<vbash_core::def::ModuleDef>) -> FrameBundle {
    let registry = Registry::builtins();
    let engine = engine();
    let mut patch = Patch::default();
    patch.apply(Edit::Add { kind, position: None }).unwrap();
    let shape = patch.modules[0].id;
    let output = add(&mut patch, &registry, "output");
    connect(&mut patch, (shape, "out"), (output, "in"));
    load(&engine, &patch);
    settled(&engine)
}

#[test]
fn geometry_draws_a_thick_line_and_a_round_point() {
    // From x = -0.25·aspect to +0.25·aspect (pixels 16..48), 120 px wide at 1080 rows: 4 px here.
    let line = draw(geometry("lines", 2,
        "let x = select(-0.25, 0.25, v == 1u) * vb_aspect(); return Point(vec2f(x, 0.0), vec3f(1.0), 1.0, 120.0);"));
    assert_eq!(pixel(&line, 32, 18)[0], 255);
    assert_eq!(pixel(&line, 20, 18)[0], 255);
    assert_eq!(pixel(&line, 4, 18)[0], 0);
    assert_eq!(pixel(&line, 32, 10)[0], 0);
    // A 300 px point at the centre: 10 px here.
    let point = draw(geometry("points", 1, "return Point(vec2f(0.0), vec3f(1.0), 1.0, 300.0);"));
    assert_eq!(pixel(&point, 32, 18)[0], 255);
    assert_eq!(pixel(&point, 32, 4)[0], 0);
    // Round: (27, 13) is inside a 10 px square around the centre but 6.4 px away, outside the circle.
    assert!(pixel(&point, 27, 13)[0] < 64, "{:?}", pixel(&point, 27, 13));
}

/// Rutt-Etra lines lifted by a white `z` times displace 0.25, or flat with `z` unpatched (the black input):
/// the column at x = 32, rows 26..36.
fn rutt_etra_bottom(lifted: bool) -> Vec<u8> {
    let registry = Registry::builtins();
    let engine = engine();
    let mut patch = Patch::default();
    let osc = add(&mut patch, &registry, "oscillator");
    let rutt = add(&mut patch, &registry, "rutt_etra");
    let output = add(&mut patch, &registry, "output");
    set(&mut patch, osc, "shape", 3.0);
    set(&mut patch, osc, "freq", 0.0);
    set(&mut patch, rutt, "lines", 16.0);
    set(&mut patch, rutt, "points", 64.0);
    set(&mut patch, rutt, "displace", 0.25);
    set(&mut patch, rutt, "color", 1.0);
    if lifted { connect(&mut patch, (osc, "out"), (rutt, "z")); }
    connect(&mut patch, (rutt, "out"), (output, "in"));
    load(&engine, &patch);
    let bundle = settled(&engine);
    (26..H).map(|y| pixel(&bundle, 32, y)[0]).collect()
}

#[test]
fn rutt_etra_lifts_lines_by_z() {
    // 16 lines reach the bottom rows; lifted by a quarter of the frame (9 px), the bottom 8 rows go dark.
    let flat = rutt_etra_bottom(false);
    assert!(flat[7..].iter().any(|&b| b > 128), "{flat:?}");
    let lifted = rutt_etra_bottom(true);
    assert!(lifted[2..].iter().all(|&b| b == 0), "{lifted:?}");
}

#[test]
fn output_brightness_dims_and_blacks_out() {
    let registry = Registry::builtins();
    let engine = engine();
    let mut patch = Patch::default();
    let ramps = add(&mut patch, &registry, "ramps");
    let output = add(&mut patch, &registry, "output");
    connect(&mut patch, (ramps, "h"), (output, "in"));
    set(&mut patch, output, "brightness", 0.5);
    load(&engine, &patch);
    let half = pixel(&settled(&engine), 63, 18)[0];
    assert!((120..=135).contains(&half), "{half}");
    set(&mut patch, output, "brightness", 0.0);
    load(&engine, &patch);
    assert_eq!(pixel(&settled(&engine), 63, 18), [0, 0, 0, 255]);
}

#[test]
fn every_program_runs_fed_by_ramps() {
    let registry = Registry::builtins();
    let engine = engine();
    engine.send(EngineMsg::SetPreviews { modules: true, main: false });
    let mut patch = Patch::default();
    let ramps = add(&mut patch, &registry, "ramps");
    // Trigger programs draw on rising edges: a fast square LFO gives them some.
    let gate = add(&mut patch, &registry, "lfo");
    set(&mut patch, gate, "rate", 10.0);
    set(&mut patch, gate, "shape", 3.0);
    let mut programs = Vec::new();
    for family in vbash_core::def::Family::ALL {
        for def in registry.family(family) {
            patch.apply(Edit::Add { kind: def.clone(), position: None }).unwrap();
            let program = patch.modules.last().unwrap().id;
            // Different ramps per input, so a mixer's two sides differ.
            for (k, input) in def.inputs.iter().enumerate() {
                let from = if family == vbash_core::def::Family::Trigger { (gate, "out") } else { (ramps, ["radial", "h", "v"][k % 3]) };
                connect(&mut patch, from, (program, input.name.as_str()));
            }
            programs.push((program, def.name.clone()));
        }
    }
    load(&engine, &patch);
    let previews = previews_without_errors(&engine);
    let flat_programs: Vec<&str> = programs.iter().filter(|(program, name)| {
        let (_, tile) = previews.iter().find(|(key, _)| *key == (*program, 0)).unwrap_or_else(|| panic!("no preview of {name}"));
        flat(tile)
    }).map(|(_, name)| name.as_str()).collect();
    assert!(flat_programs.is_empty(), "these programs draw one flat colour: {flat_programs:?}");
}

#[test]
fn kifs_draws_over_the_whole_fold_range() {
    let registry = Registry::builtins();
    let engine = engine();
    let mut patch = Patch::default();
    let kifs = add(&mut patch, &registry, "gen_kifs");
    let output = add(&mut patch, &registry, "output");
    connect(&mut patch, (kifs, "out"), (output, "in"));
    // Past a certain fold angle the shape is empty: no knob position may reach it.
    for fold in [0.0, 0.25, 0.5, 0.75, 1.0] {
        set(&mut patch, kifs, "a", fold);
        load(&engine, &patch);
        assert!(!flat(&later(&engine, 5).outputs[0].1), "Fold {fold} draws nothing");
    }
}

#[test]
fn bundled_isf_shaders_run_and_draw() {
    let registry = Registry::builtins();
    let engine = engine();
    engine.send(EngineMsg::SetPreviews { modules: true, main: false });
    let mut patch = Patch::default();
    let ramps = add(&mut patch, &registry, "ramps");
    // A shader that failed to compile has no def, so its entry's error is what shows it.
    let errors: Vec<_> = registry.entries.values().filter_map(|e| e.error.clone()).collect();
    assert!(errors.is_empty(), "{errors:?}");
    let defs: Vec<_> = registry.entries.values().filter_map(|e| e.def.clone()).filter(|d| d.id.starts_with("isf_")).collect();
    assert!(!defs.is_empty(), "no bundled ISF shader");
    for def in &defs {
        patch.apply(Edit::Add { kind: def.clone(), position: None }).unwrap();
        let module = patch.modules.last().unwrap().id;
        for input in &def.inputs { connect(&mut patch, (ramps, "radial"), (module, input.name.as_str())); }
    }
    load(&engine, &patch);
    let previews = previews_without_errors(&engine);
    // Without audio the FFT lines stay dark, and at 64×36 the mosaic's outlines cover its 1.6-pixel cells;
    // every other shader draws something.
    let dark = ["isf_fft_color_lines", "isf_triangle_mosaic"];
    for (module, def) in patch.modules.iter().skip(1).zip(&defs).filter(|(_, d)| !dark.contains(&d.id.as_str())) {
        let (_, tile) = previews.iter().find(|((id, _), _)| *id == module.id).unwrap_or_else(|| panic!("no preview of {}", def.name));
        assert!(tile.pixels().any(|p| p.0[..3].iter().any(|&c| c > 10)), "{} is black", def.name);
    }
}

#[test]
fn crt_curvature_blacks_out_the_corners() {
    let registry = Registry::builtins();
    let engine = engine();
    let mut patch = Patch::default();
    let osc = add(&mut patch, &registry, "oscillator");
    let crt = add(&mut patch, &registry, "crt");
    let output = add(&mut patch, &registry, "output");
    set(&mut patch, osc, "shape", 3.0);
    set(&mut patch, osc, "freq", 0.0);
    set(&mut patch, crt, "curvature", 1.0);
    for param in ["vignette", "scanlines", "mask_strength"] { set(&mut patch, crt, param, 0.0); }
    connect(&mut patch, (osc, "out"), (crt, "in"));
    connect(&mut patch, (crt, "out"), (output, "in"));
    load(&engine, &patch);
    let bundle = settled(&engine);
    assert_eq!(pixel(&bundle, 0, 0), [0, 0, 0, 255]);
    assert_eq!(pixel(&bundle, W - 1, H - 1), [0, 0, 0, 255]);
    assert!(pixel(&bundle, 32, 18)[0] > 200, "{:?}", pixel(&bundle, 32, 18));
}

#[test]
fn trigger_programs_count_rising_edges_from_a_midi_gate() {
    // A trigger program that paints the whole frame with its trigger count / 255.
    let text = "//! id = \"count\"\n//! name = \"Count\"\n//! category = \"generator\"\n//! family = \"trigger\"\n\
        //! type = \"geometry\"\n//! geometry = { primitive = \"triangles\", vertices = 3 }\n\
        //! [[inputs]]\n//! name = \"trigger\"\n//! kind = \"mono\"\n".to_owned()
        + &["a", "b", "c", "speed"].map(|p| format!("//! [[params]]\n//! name = \"{p}\"\n//! min = 0\n//! max = 1\n//! cv = true\n")).concat()
        + "//! [[outputs]]\n//! name = \"out\"\n//! kind = \"rgb\"\n\
        fn vertex(v: u32, i: u32) -> Point {\n\
            var corners = array<vec2f, 3>(vec2f(-3.0, -3.0), vec2f(3.0, -3.0), vec2f(0.0, 3.0));\n\
            return Point(corners[v], vec3f(f32(trigger_count()) / 255.0), 1.0, 1.0);\n}\n";
    let registry = Registry::builtins();
    let engine = engine();
    let mut patch = Patch::default();
    let midi = add(&mut patch, &registry, "midi");
    patch.apply(Edit::Add { kind: Arc::new(parse_shader("count.wgsl", &text).unwrap()), position: None }).unwrap();
    let count = patch.modules.last().unwrap().id;
    let output = add(&mut patch, &registry, "output");
    connect(&mut patch, (midi, "gate"), (count, "trigger"));
    connect(&mut patch, (count, "out"), (output, "in"));
    load(&engine, &patch);
    settled(&engine);
    // Gate 0, 1, 0, 1: two rising edges.
    for message in [[0x90, 60, 100], [0x80, 60, 0], [0x90, 62, 90]] {
        engine.send(EngineMsg::Midi(MidiEvent::parse(&message).unwrap()));
        later(&engine, 4);
    }
    assert_eq!(pixel(&later(&engine, 4), 32, 18)[0], 2);
}

const WHITE: &str = "//! id = \"white\"\n//! name = \"White\"\n//! category = \"generator\"\n\
//! [[outputs]]\n//! name = \"out\"\n//! kind = \"rgb\"\n\
fn render(uv: vec2f) -> Out { var o: Out; o.out = vec3f(1.0); return o; }\n";

fn add_shader(patch: &mut Patch, file: &str, text: &str) -> ModuleId {
    patch.apply(Edit::Add { kind: Arc::new(parse_shader(file, text).unwrap()), position: None }).unwrap();
    patch.modules.last().unwrap().id
}

#[test]
fn vb_beats_follows_set_tempo() {
    let registry = Registry::builtins();
    let engine = engine();
    let mut patch = Patch::default();
    let beats = add_shader(&mut patch, "beats.wgsl", "//! id = \"beats\"\n//! name = \"Beats\"\n//! category = \"generator\"\n\
        //! [[outputs]]\n//! name = \"out\"\n//! kind = \"mono\"\n\
        fn render(uv: vec2f) -> Out { var o: Out; o.out = fract(vb_beats()); return o; }\n");
    let output = add(&mut patch, &registry, "output");
    connect(&mut patch, (beats, "out"), (output, "in"));
    load(&engine, &patch);
    // A near-still clock half a beat in: only `beats_at_anchor` reaches the shader.
    engine.send(EngineMsg::SetTempo(Tempo { bpm: 0.0001, anchor: Instant::now(), beats_at_anchor: 0.5 }));
    let blue = pixel(&later(&engine, 5), W / 2, H / 2)[0];
    assert!(blue.abs_diff(128) <= 3, "{blue}");
    // One beat a second from beat 0: the beats advance by the seconds between two bundles, wrapping at 1.
    engine.send(EngineMsg::SetTempo(Tempo { bpm: 60.0, anchor: Instant::now(), beats_at_anchor: 0.0 }));
    let beat = |bundle: &FrameBundle| f32::from(pixel(bundle, W / 2, H / 2)[0]) / 255.0;
    let first = beat(&later(&engine, 5));
    let at = Instant::now();
    let (second, elapsed) = loop {
        let bundle = later(&engine, 5);
        let elapsed = at.elapsed();
        if elapsed >= Duration::from_millis(500) { break (beat(&bundle), elapsed.as_secs_f32()); }
    };
    let advance = (second - first).rem_euclid(1.0);
    assert!((advance - elapsed).abs() < 0.1, "the beats advanced {advance} in {elapsed} s at 60 bpm");
}

#[test]
fn clip_bank_switches_clips_and_stops() {
    let dir = Scratch::new("clips");
    let (red, blue) = (still(dir.path(), "red.png", [255, 0, 0, 255]), still(dir.path(), "blue.png", [0, 0, 255, 255]));
    let registry = Registry::builtins();
    let engine = engine();
    let mut patch = Patch::default();
    let bank = add(&mut patch, &registry, "clip_bank");
    let output = add(&mut patch, &registry, "output");
    setting(&mut patch, bank, &clip_key(0), red.clone());
    setting(&mut patch, bank, &clip_key(1), blue);
    connect(&mut patch, (bank, "out"), (output, "in"));
    // The Output stays as it was until the reader thread has opened the new clip: wait for the new centre pixel.
    let see = |patch: &Patch, bgra: [u8; 4], what: &str| {
        load(&engine, patch);
        wait_until(&engine, 5, what, |bundle| !bundle.outputs.is_empty() && pixel(bundle, W / 2, H / 2) == bgra);
    };
    set(&mut patch, bank, "clip", 1.0);
    see(&patch, [0, 0, 255, 255], "pad 1 shows the red still");
    set(&mut patch, bank, "clip", 2.0);
    see(&patch, [255, 0, 0, 255], "pad 2 replaces pad 1 with the blue still");
    setting(&mut patch, bank, &clip_key(1), red);
    see(&patch, [0, 0, 255, 255], "replacing the active pad shows the new file");
    set(&mut patch, bank, "clip", 0.0);
    see(&patch, [0, 0, 0, 255], "stop clears the output");
    set(&mut patch, bank, "clip", 1.0);
    see(&patch, [0, 0, 255, 255], "pad 1 plays again after a stop");
}

#[test]
fn ab_mixer_crossfades_buses() {
    let registry = Registry::builtins();
    let engine = engine();
    let mut patch = Patch::default();
    let ramps = add(&mut patch, &registry, "ramps");
    let white = add_shader(&mut patch, "white.wgsl", WHITE);
    let mixer = add(&mut patch, &registry, "ab_mixer");
    let output = add(&mut patch, &registry, "output");
    connect(&mut patch, (ramps, "h"), (mixer, "a1"));
    connect(&mut patch, (white, "out"), (mixer, "b1"));
    connect(&mut patch, (mixer, "out"), (output, "in"));
    load(&engine, &patch);
    assert!(pixel(&settled(&engine), 0, H / 2)[0] <= 3);
    set(&mut patch, mixer, "crossfade", 1.0);
    load(&engine, &patch);
    assert!(pixel(&later(&engine, 5), 0, H / 2)[0] >= 252);
    // Bus A goes dark; halfway on the power curve keeps bus B at 1/√2.
    let a1 = patch.module(mixer).unwrap().def.input_jack_index("a1").unwrap() as u8;
    patch.apply(Edit::Disconnect((mixer, a1))).unwrap();
    set(&mut patch, mixer, "curve", 1.0);
    set(&mut patch, mixer, "crossfade", 0.5);
    load(&engine, &patch);
    let px = pixel(&later(&engine, 5), W / 2, H / 2);
    assert!(px[..3].iter().all(|c| c.abs_diff(180) <= 8), "{px:?}");
}

#[test]
fn output_warp_insets_the_window_image() {
    let registry = Registry::builtins();
    let engine = engine();
    let mut patch = Patch::default();
    let white = add_shader(&mut patch, "white.wgsl", WHITE);
    let output = add(&mut patch, &registry, "output");
    connect(&mut patch, (white, "out"), (output, "in"));
    patch.apply(Edit::SetSetting { module: output, key: WARP_KEY.into(), value: "0.25 0.25 0.75 0.25 0.75 0.75 0.25 0.75".into() }).unwrap();
    load(&engine, &patch);
    let bundle = settled(&engine);
    assert_eq!(pixel(&bundle, 2, 2), [0, 0, 0, 255]);
    assert_eq!(pixel(&bundle, 32, 18), [255, 255, 255, 255]);
    patch.apply(Edit::SetSetting { module: output, key: WARP_KEY.into(), value: String::new() }).unwrap();
    load(&engine, &patch);
    assert_eq!(pixel(&later(&engine, 5), 2, 2), [255, 255, 255, 255]);
}

#[test]
fn timeline_composites_lanes_and_reports_zero_rate_in_a_gap() {
    let dir = Scratch::new("timeline");
    let (red, blue) = (still(dir.path(), "red.png", [255, 0, 0, 255]), still(dir.path(), "blue.png", [0, 0, 255, 255]));
    let (mut patch, module, _) = media_patch(&red);
    let clip = |path, start, length| Clip { start, length: Some(length), ..Clip::new(path) };
    let lanes = Timeline { lanes: vec![
        Lane { opacity: 0.5, clips: vec![clip(red.clone(), 0.0, 0.3), clip(red, 0.6, 1.0)] },
        Lane { clips: vec![clip(blue, 0.0, 2.0)], ..Lane::default() },
    ] };
    setting(&mut patch, module, TIMELINE_KEY, lanes.to_setting());
    let (top, bottom) = (output_key(&patch, module, "status_1"), output_key(&patch, module, "status_2"));
    let engine = engine();
    load(&engine, &patch);
    let centre = |bundle: &FrameBundle| bundle.outputs.first().map(|(_, image)| image.get_pixel(32, 18).0);
    wait_until(&engine, 2, "both lanes blend", |bundle| {
        control(bundle, top) == Some(0.5) && control(bundle, bottom) == Some(0.5)
            && centre(bundle).is_some_and(|[b, g, r, _]| b > 80 && g < 10 && r > 80)
    });
    wait_until(&engine, 2, "the gap reveals the lower lane", |bundle| {
        control(bundle, top) == Some(0.0) && control(bundle, bottom) == Some(0.5)
            && centre(bundle).is_some_and(|[b, g, r, _]| b > 240 && g < 10 && r < 10)
    });
    wait_until(&engine, 2, "the next clip restores Lane 1 Status", |bundle| {
        control(bundle, top) == Some(0.5) && centre(bundle).is_some_and(|[b, g, r, _]| b > 80 && g < 10 && r > 80)
    });
}
