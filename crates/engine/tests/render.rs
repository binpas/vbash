// SPDX-License-Identifier: GPL-3.0-only

//! Headless renders at 64×36, read back through `FullReadback`.

use std::{sync::Arc, time::{Duration, Instant}};

use vbash_core::{
    def::parse_shader,
    patch::{Edit, ModuleId, Patch},
};
use vbash_engine::{registry::Registry, Engine, EngineMsg, Format, FrameBundle};

const W: u32 = 64;
const H: u32 = 36;

fn engine() -> Engine {
    let engine = Engine::spawn(Format { width: W, height: H, fps: 60 }).expect("a GPU");
    engine.send(EngineMsg::FullReadback(true));
    engine
}

fn add(patch: &mut Patch, registry: &Registry, kind: &str) -> ModuleId {
    patch.apply(Edit::Add { kind: registry.get(kind).expect(kind), position: None }).unwrap();
    patch.modules.last().unwrap().id
}

fn set(patch: &mut Patch, module: ModuleId, param: &str, value: f32) {
    let slot = patch.module(module).unwrap().def.slot_index(param).expect(param) as u16;
    patch.apply(Edit::SetParam { module, slot, value }).unwrap();
}

fn connect(patch: &mut Patch, from: (ModuleId, &str), to: (ModuleId, &str)) {
    let out = patch.module(from.0).unwrap().def.output_index(from.1).unwrap() as u8;
    let input = patch.module(to.0).unwrap().def.input_jack_index(to.1).unwrap() as u8;
    patch.apply(Edit::Connect { from: (from.0, out), to: (to.0, input) }).unwrap();
}

fn load(engine: &Engine, patch: &Patch) { engine.send(EngineMsg::Load(Arc::new(patch.clone()))); }

/// The next bundle with a main image.
fn next(engine: &Engine) -> FrameBundle {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < deadline, "no main image within 5 s");
        let bundle = engine.frames().recv_blocking().expect("engine running");
        if bundle.main.is_some() { return bundle; }
    }
}

/// The BGRA bytes of one pixel.
fn pixel(bundle: &FrameBundle, x: u32, y: u32) -> [u8; 4] {
    bundle.main.as_ref().unwrap().get_pixel(x, y).0
}

/// Skips the frames rendered before the patch arrived.
fn settled(engine: &Engine) -> FrameBundle {
    for _ in 0..5 { next(engine); }
    next(engine)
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
    let mut checked = 0;
    while checked < 30 {
        let bundle = next(&engine);
        if bundle.stats.frame < 3 { continue; }
        let expected = ((bundle.stats.frame - 3) % 256) as u8;
        assert_eq!(pixel(&bundle, W / 2, H / 2)[0], expected, "frame {}", bundle.stats.frame);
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
    while center(&next(&engine)) != 255 {}
    patch.apply(Edit::Disconnect((feedback, 0))).unwrap();
    load(&engine, &patch);
    let mut last: Option<(u64, u8)> = None;
    let mut pairs = 0;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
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
    assert!(pairs >= 2, "saw {pairs} decaying frame pairs");
}
