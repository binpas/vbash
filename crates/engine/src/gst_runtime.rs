// SPDX-License-Identifier: GPL-3.0-only

//! The GStreamer vbash runs on: the copy `packaging/gst_bundle.py` puts beside the executable in a packaged
//! app, or else the system's. `vbash --check-media` reports the elements vbash needs and whether they load.

use std::{fmt::Write as _, path::PathBuf};

use gstreamer as gst;

// Where the bundler puts GStreamer, relative to the executable's folder (see packaging/gst_bundle.py):
// - Windows: the DLLs and the plugin scanner beside vbash.exe, where Windows looks for a program's DLLs; the
//   plugins in lib/gstreamer-1.0.
// - Linux (usr/bin in the AppImage): usr/lib, usr/lib/gstreamer-1.0 and usr/libexec/gstreamer-1.0.
// - macOS (Contents/MacOS in the app): the libraries in Contents/Frameworks, the plugins in Contents/PlugIns (no
//   subfolders: codesign rejects them), the scanner beside vbash; data in Contents/Resources, as codesign takes
//   everything elsewhere for code.
const PLUGINS: &str = if cfg!(windows) { "lib/gstreamer-1.0" }
    else if cfg!(target_os = "macos") { "../PlugIns" } else { "../lib/gstreamer-1.0" };
const SCANNER: &str = if cfg!(windows) { "gst-plugin-scanner.exe" }
    else if cfg!(target_os = "macos") { "gst-plugin-scanner" } else { "../libexec/gstreamer-1.0/gst-plugin-scanner" };
/// Written by the bundler, so a system GStreamer in the same layout (`/usr/bin/vbash` next to
/// `/usr/lib/gstreamer-1.0`) is never mistaken for a bundle.
const MARKER: &str = if cfg!(windows) { "lib/gstreamer-1.0/vbash-bundle.txt" }
    else if cfg!(target_os = "macos") { "../Resources/vbash-bundle.txt" } else { "../lib/gstreamer-1.0/vbash-bundle.txt" };

/// The camera source GStreamer offers on this OS.
const CAMERA: &str = if cfg!(windows) { "mfvideosrc" } else if cfg!(target_os = "macos") { "avfvideosrc" } else { "v4l2src" };

/// Every element vbash creates or relies on uridecodebin finding: reading, the common containers and codecs
/// (Vorbis and Opus from GStreamer's own plugins, which gst-libav leaves alone), recording to MP4, and cameras.
/// Recording also needs one H.264 and one AAC encoder, any the recorder accepts.
const NEEDED: [&str; 26] = [
    "uridecodebin", "appsink", "appsrc", "videoconvert", "videoscale", "audioconvert", "audioresample", "fakesink", "queue",
    "qtdemux", "matroskademux", "oggdemux", "avidemux", "wavparse", "id3demux", "h264parse", "mpegaudioparse",
    "avdec_h264", "avdec_aac", "avdec_mp3", "avdec_flac", "vorbisdec", "opusdec",
    "mp4mux", "filesink", CAMERA,
];

/// The executable's folder, when a bundled GStreamer is there.
fn bundle() -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    dir.join(MARKER).is_file().then_some(dir)
}

/// Points GStreamer at the bundled copy, if there is one: its plugins only, its own plugin scanner, and a
/// registry of its own unless the caller chose one, so a GStreamer installed on the system never mixes in.
///
/// # Safety
/// It sets environment variables: call it before any other thread starts.
pub unsafe fn use_bundled_gstreamer() {
    let Some(dir) = bundle() else { return };
    // SAFETY: the caller guarantees no other thread runs yet.
    unsafe {
        std::env::set_var("GST_PLUGIN_SYSTEM_PATH_1_0", dir.join(PLUGINS));
        std::env::set_var("GST_PLUGIN_SCANNER_1_0", dir.join(SCANNER));
        for var in ["GST_PLUGIN_PATH_1_0", "GST_PLUGIN_PATH"] { std::env::remove_var(var); }
        // Plugins' DLLs are found first beside vbash, also when a plugin loads with a search path of its own.
        if cfg!(windows) {
            let path = std::env::var_os("PATH").unwrap_or_default();
            if let Ok(joined) = std::env::join_paths(std::iter::once(dir.clone()).chain(std::env::split_paths(&path))) {
                std::env::set_var("PATH", joined);
            }
        }
        // The bundled GLib must not load the system's GIO modules, which may need a newer GLib.
        if cfg!(target_os = "linux") {
            std::env::set_var("GIO_MODULE_DIR", dir.join("../lib/gio/modules"));
        }
        if std::env::var_os("GST_REGISTRY_1_0").is_none() && std::env::var_os("GST_REGISTRY").is_none() {
            let dir = dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("vbash");
            let _ = std::fs::create_dir_all(&dir);
            std::env::set_var("GST_REGISTRY_1_0", dir.join("gstreamer-registry.bin"));
        }
    }
}

/// Creates every element vbash needs. The report names GStreamer's version and origin and marks each element
/// ok or MISSING; it is the error when any is missing.
pub fn check_media() -> Result<String, String> {
    gst::init().map_err(|e| format!("Cannot start GStreamer: {e}"))?;
    let origin = bundle().map_or_else(|| "the system's".to_owned(), |dir| format!("bundled beside {}", dir.display()));
    let mut report = format!("{}, {origin}\n", gst::version_string());
    let mut missing = false;
    let loads = |name: &str| gst::ElementFactory::make(name).build().is_ok();
    for name in NEEDED {
        let found = loads(name);
        missing |= !found;
        let _ = writeln!(report, "{} {name}", if found { "ok     " } else { "MISSING" });
    }
    for (what, names) in [("H.264 encoder", crate::record::h264_encoders().collect::<Vec<_>>()),
        ("AAC encoder", crate::record::aac_encoders().collect())]
    {
        let any = names.into_iter().find(|&name| loads(name));
        missing |= any.is_none();
        let _ = match any {
            Some(name) => writeln!(report, "ok      {name} ({what})"),
            None => writeln!(report, "MISSING {what}"),
        };
    }
    if missing { Err(report) } else { Ok(report) }
}
