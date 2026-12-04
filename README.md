# vbash

A modular video synthesizer for VJs. Drop modules onto a board, patch them together with cables, and play the result on a
projector, a second screen or a recording, in the spirit of LZX and other hardware video synths. Runs on Linux, Windows and
macOS.

![vbash playing the Rutt-Etra example](docs/screenshot.png)

- **Patch anything into anything sensible.** Cables carry full-resolution video (colour or greyscale) or one value per
  frame, so an LFO, the music's beat or a MIDI fader can drive any knob that has a CV jack.
- **A full set of modules.** Ramps, oscillators, shapes, noise, keyers, colourizers, feedback, frame delay, blur, text,
  3D models, a Rutt-Etra scan processor, VHS and CRT looks, and program families of ready-made generators, effects and
  mixers you can step through like presets.
- **Your media.** Cameras, movies, stills and audio files, with their sound patchable like any other signal.
- **Music-reactive.** Audio and Spectrum modules follow any input, including what the computer itself is playing.
- **Live control.** MIDI and OSC learn on every knob, eight scenes per patch with morphing between them, and OSC out.
- **Outputs.** Up to four output windows, each fullscreen on its own display, and recording to MP4 with sound.
- **Write your own modules.** A module is one WGSL shader file with a short header; save it and vbash reloads it while
  the patch keeps running. ISF and Shadertoy shaders import too.

## Install

Download the latest build from the repository's **Releases** page. Every build carries its own GStreamer, so there's
nothing else to install.

| System | File |
|---|---|
| Windows 10/11 (x64) | `vbash-VERSION-windows-x64-setup.exe` (installer), or the portable `vbash-VERSION-windows-x64.zip` |
| Linux (x86-64) | `vbash-VERSION-x86_64.AppImage`: `chmod +x` it and run it. The examples are in `vbash-VERSION-examples.zip`. |
| macOS (Apple silicon) | `vbash-VERSION-macos-arm64.dmg`: drag vbash to Applications. The app isn't notarized, so the first time, right-click it and choose **Open**. |

vbash renders with Vulkan, Metal or Direct3D 12. `vbash --check-media` reports whether every media plugin it needs is
present.

### Updates

Once a day, at startup, vbash looks for a newer release; when there is one, the status bar offers it. **Update and
Restart** downloads it, checks that it carries the vbash release signature, installs it over the running copy and starts
the new version, which reopens the patch. The installed Windows version, the AppImage and the macOS app update
themselves; the portable Windows zip and builds from source point you to the release page.

vbash never updates without being asked, and holds back while recording or while the patch has unsaved changes.
**Help ▸ Check for Updates…** checks right away; **Settings ▸ Check for Updates Automatically** turns the daily check off.

## Getting started

1. **File ▸ Open Example** opens a ready-made patch. `hello` is a good first look; `audio` reacts to music.
2. Add modules by clicking or dragging them from the library on the left, typing in its search field (**Ctrl+F**, then
   Enter), or right-clicking the board.
3. Drag from an output jack to an input jack to patch a cable; click a patched input to unplug it. Jack colours tell the
   signals apart:
   - **violet** mono: greyscale video, also used as a control voltage;
   - **cyan** rgb: colour video;
   - **yellow** control: one value per frame (LFOs, audio levels, MIDI, OSC);
   - **orange** audio: sound, which only connects to other audio jacks.
4. A knob with a CV jack below it can be driven by a cable. Its small **amt** knob sets how far, and which way, the
   signal pushes it; the knob shades the stretch it's being pushed through.
5. The **Output** module's image is the main output, shown top right. **Output** in the top bar opens it in a window;
   choose a display in the module to put it fullscreen there (**F** toggles fullscreen, **Escape** leaves it).
6. **Record** writes `vbash-DATE-TIME.mp4` to your Videos folder. **Record from start** rewinds each media file to its
   loop start first.

Click a module to select it: the inspector on the right shows what it does, what's bound to it, and buttons to duplicate,
reset, collapse or delete it. Right-click a module for the same actions.

### Media transport

Movies and audio files have **Play/Pause** and a seek bar. Seek to a position and use **In** or **Out** to mark the
loop; **Reset** restores the full clip. The marks are saved with the patch; the playhead and play/pause state aren't.
Pause overrides a patched Play gate. When you press Play again, the gate still has to be high. **Restart** jumps to
the loop start, and **End** pulses on each wrap.

### Sound

**Settings ▸ Audio Input** chooses what the Audio and Spectrum modules hear and what recordings carry:

- **System output**: whatever the computer is playing;
- **Output**: the patch's own sound, from the Output module's audio jack, which also plays through the speakers;
- any microphone or line input.

The meter in the status bar shows the input's level while something in the patch listens to it.

### MIDI, OSC and scenes

- Click **MIDI Learn**, click a knob (or a scene button, or Morph), then move a MIDI control or send an OSC message: the
  two are bound. Endless encoders can be switched to **Relative** while learning. Escape ends learning.
- OSC arrives on UDP port 9000 by default (**Settings ▸ OSC Port**). The MIDI and OSC modules turn notes, controllers and
  OSC addresses into control signals; OSC Out sends four control values to another app.
- **Scenes** save every knob. Click **Store**, then a number, to save; click a number to recall it. Recalls glide over the
  **Morph** time.

The status bar's MIDI and OSC lamps flash as messages arrive.

### Keyboard shortcuts

On macOS, use Cmd where this says Ctrl. **Help ▸ Keyboard Shortcuts** lists them all.

| Keys | Action |
|---|---|
| Ctrl+N / Ctrl+O / Ctrl+S / Ctrl+Shift+S | New, open, save, save as |
| Ctrl+Z / Ctrl+Shift+Z | Undo, redo |
| Ctrl+F | Find a module to add |
| Ctrl+D / Delete / Ctrl+M | Duplicate, delete, collapse the selected module |
| Ctrl+1…8 / Ctrl+Shift+1…8 | Recall, store a scene |
| Ctrl+R / Ctrl+Shift+R | Record, record from start |
| Ctrl+Shift+O | Output windows on or off |
| Ctrl+L | MIDI learn |
| Ctrl+B / Ctrl+I | Show or hide the library, the inspector |

## Writing modules

Put `.wgsl` files in vbash's modules folder:

| System | Folder |
|---|---|
| Linux | `~/.config/vbash/modules` |
| Windows | `%APPDATA%\vbash\modules` |
| macOS | `~/Library/Application Support/vbash/modules` |

New modules appear in the library, and saving a file updates every copy in the patch at once. If a save breaks the
shader, the module shows the compiler's message with the line number and keeps running the last version that worked.

A module is a header of `//!` lines in TOML, then a `render` function:

```wgsl
//! id = "stripes"
//! name = "Stripes"
//! category = "generator"
//! description = "Stripes that drift sideways. Patch a signal into Bend to warp them."
//! [[inputs]]
//! name = "bend"
//! kind = "mono"
//! default = 0
//! [[params]]
//! name = "count"
//! label = "Count"
//! min = 1
//! max = 64
//! default = 8
//! scale = "log"
//! cv = true
//! [[params]]
//! name = "speed"
//! label = "Speed"
//! min = -2
//! max = 2
//! default = 0.2
//! [[outputs]]
//! name = "out"
//! kind = "mono"

fn render(uv: vec2f) -> Out {
    let x = uv.x + 0.1 * in_bend(uv) + vb_time() * p_speed(uv);
    var o: Out;
    o.out = step(0.5, fract(x * p_count(uv)));
    return o;
}
```

- `uv` runs from 0,0 at the top left to 1,1 at the bottom right.
- Each input `name` becomes `in_name(uv)` (a float for mono, a `vec3f` for rgb) and `patched_name()`.
- Each param becomes `p_name(uv)`. With `cv = true` it gets a CV jack, and `p_name` already includes what's patched into
  it.
- `vb_time()`, `vb_aspect()`, `vb_resolution()`, `vb_frame()` and `luma(rgb)` are always there. `history = { output =
  "out", frames = 1 }` adds `history(k, uv)` for feedback; `audio = true` adds the music: `audio_level()`, `audio_low()`,
  `audio_beat()`, `audio_spectrum(f)` and more.
- Categories: `source`, `generator`, `processor`, `color`, `key`, `feedback`, `control`, `output`.

The built-in modules in [`crates/engine/modules`](crates/engine/modules) are worked examples of everything the header can
do, including line-drawing geometry modules and program families.

**ISF and Shadertoy.** Single-pass ISF shaders (`.fs`) and Shadertoy shaders (`.glsl`) in the same folder are imported:
ISF inputs become knobs and jacks. Each Shadertoy `iChannelN` the shader reads becomes an input `chN`; a line
`// vbash: audio iChannelN` makes that channel the music instead.

## Building from source

You need a recent stable Rust toolchain and GStreamer 1.x with its development files. On Ubuntu 24.04,
[`packaging/linux/install-build-deps.sh`](packaging/linux/install-build-deps.sh) installs everything; other systems need
the equivalent GStreamer (base, good, bad, ugly, libav), X11/xkbcommon, fontconfig and ALSA packages.

```sh
make          # build/vbash, plus build/vbash-linux-x64.tar.gz with the examples
make test     # every crate's tests; the GPU tests need a Vulkan driver (Mesa's lavapipe works)
./build/vbash examples/hello.vbash
```

The workspace has three crates: `crates/core` (module definitions, the patch and its file format), `crates/engine` (the
wgpu renderer, media, audio and recording, on its own thread) and `crates/app` (the GPUI interface). Installers are built
by [`.github/workflows/build.yml`](.github/workflows/build.yml) with the scripts in [`packaging`](packaging).

## License

vbash is free software under the [GNU General Public License, version 3](LICENSE) only. The bundled ISF shaders in
[`crates/engine/modules/isf`](crates/engine/modules/isf) are under the MIT license; see their [README](crates/engine/modules/isf/README.md).
