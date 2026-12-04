// SPDX-License-Identifier: GPL-3.0-only

//! Updates. Each release carries `update.json`: its version, its notes, and per platform the file's URL, size and
//! SHA-256. CI signs it with minisign, and only a manifest signed by [`PUBLIC_KEY`] counts, so a download is trusted
//! by its hash. Installing replaces this copy of vbash in place: the Windows installer runs over the old install,
//! the AppImage file is swapped, the macOS app bundle is swapped. Other copies (the portable zip, the tarball, a
//! build from source) only hear that an update exists.

use std::{
    collections::BTreeMap,
    env, fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use serde::Deserialize;
use sha2::{Digest, Sha256};

pub const REPOSITORY: &str = "https://github.com/binpas/vbash";
/// The latest release's files.
const LATEST: &str = "https://github.com/binpas/vbash/releases/latest/download";
const MANIFEST: &str = "update.json";
/// The minisign public key whose secret half signs the release manifests (see `packaging/update.pub`).
const PUBLIC_KEY: &str = include_str!("../../../packaging/update.pub");

/// This build's entry in the manifest.
pub const PLATFORM: &str = if cfg!(target_os = "windows") {
    "windows-x64"
} else if cfg!(target_os = "macos") {
    "macos-arm64"
} else {
    "linux-x86_64"
};

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: String,
    notes: String,
    files: BTreeMap<String, Asset>,
}

/// A release file for one platform.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Asset {
    pub url: String,
    pub size: u64,
    pub sha256: String,
}

/// A release newer than this build.
#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    /// The release page.
    pub notes: String,
    /// This platform's file, if the release has one.
    pub asset: Option<Asset>,
}

/// `major.minor.patch`, ignoring a `-pre` or `+build` suffix.
pub fn version(text: &str) -> Option<(u64, u64, u64)> {
    let core = text.split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|p| p.parse::<u64>().ok());
    let version = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(version)
}

/// Where the manifest is: the latest release, or `VBASH_UPDATE_URL` (a folder of files) for testing. The manifest
/// must still carry the release key's signature.
fn source() -> String {
    env::var("VBASH_UPDATE_URL").ok().filter(|url| !url.is_empty())
        .map_or_else(|| LATEST.to_owned(), |url| url.trim_end_matches('/').to_owned())
}

fn agent(timeout: Option<Duration>) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(timeout)
        .user_agent(format!("vbash/{}", env!("CARGO_PKG_VERSION")))
        .build();
    ureq::Agent::new_with_config(config)
}

fn fetch(agent: &ureq::Agent, url: &str) -> Result<Vec<u8>, String> {
    let failed = |e: ureq::Error| format!("Cannot check for updates: {e}");
    agent.get(url).call().map_err(failed)?.body_mut().read_to_vec().map_err(failed)
}

/// Asks for the latest release; `Some` when it is newer than `current`. Blocks for up to 30 s.
pub fn check(current: &str) -> Result<Option<Release>, String> {
    let agent = agent(Some(Duration::from_secs(30)));
    let base = source();
    let manifest = fetch(&agent, &format!("{base}/{MANIFEST}"))?;
    let signature = fetch(&agent, &format!("{base}/{MANIFEST}.minisig"))?;
    let signature = String::from_utf8(signature).map_err(|_| "The update's signature is unreadable".to_owned())?;
    Ok(newer(verify(&manifest, &signature, PUBLIC_KEY)?, current))
}

/// The manifest, if `signature` is `public_key`'s signature of it.
fn verify(manifest: &[u8], signature: &str, public_key: &str) -> Result<Manifest, String> {
    let key = minisign_verify::PublicKey::decode(public_key).map_err(|e| format!("The update key is unreadable: {e}"))?;
    let signature = minisign_verify::Signature::decode(signature).map_err(|e| format!("The update's signature is unreadable: {e}"))?;
    key.verify(manifest, &signature, false).map_err(|_| "The update's signature does not match; it was ignored".to_owned())?;
    serde_json::from_slice(manifest).map_err(|e| format!("The update manifest is unreadable: {e}"))
}

fn newer(manifest: Manifest, current: &str) -> Option<Release> {
    (version(&manifest.version)? > version(current)?).then(|| Release {
        asset: manifest.files.get(PLATFORM).cloned(),
        version: manifest.version,
        notes: manifest.notes,
    })
}

/// Downloads `asset` into the cache, counting bytes into `received`, and checks its size and SHA-256.
pub fn download(asset: &Asset, received: &AtomicU64) -> Result<PathBuf, String> {
    let name = asset.url.rsplit('/').next().filter(|n| !n.is_empty() && !n.contains(['\\', ':']) && *n != "..")
        .ok_or("The update's file name is invalid")?;
    let dir = dirs::cache_dir().unwrap_or_else(env::temp_dir).join("vbash").join("updates");
    fs::create_dir_all(&dir).map_err(|e| format!("Cannot store the update in {}: {e}", dir.display()))?;
    let path = dir.join(name);
    let partial = dir.join(format!("{name}.part"));
    let failed = |e: &dyn std::fmt::Display| format!("The update download failed: {e}");
    let response = agent(None).get(&asset.url).call().map_err(|e| failed(&e))?;
    let mut body = response.into_body().into_with_config().limit(asset.size).reader();
    let mut file = fs::File::create(&partial).map_err(|e| failed(&e))?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 1 << 16];
    received.store(0, Ordering::Relaxed);
    loop {
        let n = body.read(&mut buffer).map_err(|e| failed(&e))?;
        if n == 0 { break; }
        hash.update(&buffer[..n]);
        file.write_all(&buffer[..n]).map_err(|e| failed(&e))?;
        received.fetch_add(n as u64, Ordering::Relaxed);
    }
    file.sync_all().map_err(|e| failed(&e))?;
    drop(file);
    let digest: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if received.load(Ordering::Relaxed) != asset.size || !digest.eq_ignore_ascii_case(&asset.sha256) {
        let _ = fs::remove_file(&partial);
        return Err("The update download is damaged; try again".into());
    }
    fs::rename(&partial, &path).map_err(|e| failed(&e))?;
    Ok(path)
}

/// How this copy of vbash can update itself.
#[derive(Clone, Debug, PartialEq)]
pub enum Installer {
    /// Run the release's setup over the install in this folder.
    Windows,
    /// Replace this AppImage file.
    AppImage(PathBuf),
    /// Replace this `.app` bundle.
    MacApp(PathBuf),
    /// Download it by hand: why.
    Manual(&'static str),
}

/// How the running copy updates: installed, AppImage or app bundle, else by hand.
pub fn installer() -> Installer {
    let Ok(exe) = env::current_exe() else { return Installer::Manual("vbash cannot find its own file") };
    if cfg!(target_os = "windows") {
        // The installer leaves its uninstaller beside vbash.exe; the portable zip has none.
        return match exe.parent().is_some_and(|dir| dir.join("unins000.exe").exists()) {
            true => Installer::Windows,
            false => Installer::Manual("This copy of vbash wasn't installed with the installer"),
        };
    }
    if cfg!(target_os = "macos") {
        let bundle = exe.parent().and_then(Path::parent).and_then(Path::parent)
            .filter(|b| b.extension().is_some_and(|x| x == "app"));
        return match bundle {
            Some(bundle) => Installer::MacApp(bundle.to_path_buf()),
            None => Installer::Manual("This copy of vbash isn't an app bundle"),
        };
    }
    match env::var_os("APPIMAGE") {
        Some(path) => Installer::AppImage(PathBuf::from(path)),
        None => Installer::Manual("Only the AppImage updates itself"),
    }
}

/// Installs the downloaded `file` and starts the new vbash; the caller then quits.
pub fn install(installer: &Installer, file: &Path) -> Result<(), String> {
    match installer {
        Installer::Windows => {
            // Upgrades in place (the installer finds the old install by its AppId), closes this vbash if it is still
            // running, and starts the new one: see the [Run] section of packaging/windows/vbash.iss.
            Command::new(file).args(["/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/CLOSEAPPLICATIONS", "/RELAUNCH=1"])
                .spawn().map_err(|e| format!("Cannot start the installer: {e}"))?;
            Ok(())
        }
        Installer::AppImage(target) => {
            let failed = |e: std::io::Error| format!("Cannot replace {}: {e}", target.display());
            let dir = target.parent().ok_or_else(|| format!("Cannot replace {}", target.display()))?;
            // Copied beside the old file first, so the rename that replaces it is atomic.
            let staged = dir.join(".vbash-update.AppImage");
            fs::copy(file, &staged).map_err(failed)?;
            set_executable(&staged).map_err(failed)?;
            fs::rename(&staged, target).map_err(failed)?;
            relaunch(target).spawn().map_err(|e| format!("Cannot start the new vbash: {e}"))?;
            Ok(())
        }
        Installer::MacApp(bundle) => install_mac(bundle, file),
        Installer::Manual(why) => Err((*why).to_owned()),
    }
}

/// What the old AppImage's runtime and `use_bundled_gstreamer` set; the new vbash sets its own.
const INHERITED: [&str; 7] =
    ["APPDIR", "APPIMAGE", "ARGV0", "OWD", "GST_PLUGIN_SYSTEM_PATH_1_0", "GST_PLUGIN_SCANNER_1_0", "GIO_MODULE_DIR"];

/// Starts the new AppImage as if from scratch. An open file this vbash inherits from its mount would keep the old
/// AppImage mounted, its daemon running, for as long as the new vbash runs, so the child closes every descriptor
/// above stderr.
#[cfg(target_os = "linux")]
fn relaunch(program: &Path) -> Command {
    use std::os::unix::process::CommandExt;
    let mut command = Command::new(program);
    for var in INHERITED { command.env_remove(var); }
    // SAFETY: only async-signal-safe calls between fork and exec.
    unsafe {
        command.pre_exec(|| {
            if libc::syscall(libc::SYS_close_range, 3, libc::c_uint::MAX, 0) != 0 {
                // Kernels before 5.9 have no close_range.
                for fd in 3..1024 { libc::close(fd); }
            }
            Ok(())
        });
    }
    command
}

#[cfg(not(target_os = "linux"))]
fn relaunch(program: &Path) -> Command {
    let mut command = Command::new(program);
    for var in INHERITED { command.env_remove(var); }
    command
}

#[cfg(unix)]
fn set_executable(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
}

#[cfg(not(unix))]
fn set_executable(_: &Path) -> std::io::Result<()> { Ok(()) }

/// Runs a tool, failing with its output.
fn run(program: &str, args: &[&Path]) -> Result<(), String> {
    let output = Command::new(program).args(args).output().map_err(|e| format!("Cannot run {program}: {e}"))?;
    if output.status.success() { return Ok(()); }
    Err(format!("{program} failed: {}", String::from_utf8_lossy(&output.stderr).trim()))
}

/// Copies the app out of the disk image beside the old bundle, swaps the two, and opens the new one.
fn install_mac(bundle: &Path, dmg: &Path) -> Result<(), String> {
    let dir = bundle.parent().ok_or("The app bundle has no folder")?;
    let mount = env::temp_dir().join(format!("vbash-update-{}", std::process::id()));
    fs::create_dir_all(&mount).map_err(|e| format!("Cannot mount the update: {e}"))?;
    let (nobrowse, readonly, mountpoint) = (Path::new("-nobrowse"), Path::new("-readonly"), Path::new("-mountpoint"));
    run("hdiutil", &[Path::new("attach"), nobrowse, readonly, mountpoint, &mount, dmg])?;
    let staged = dir.join(".vbash-update.app");
    let _ = fs::remove_dir_all(&staged);
    let copied = run("ditto", &[&mount.join("vbash.app"), &staged]);
    let _ = run("hdiutil", &[Path::new("detach"), &mount]);
    let _ = fs::remove_dir(&mount);
    copied?;
    let old = dir.join(".vbash-old.app");
    let _ = fs::remove_dir_all(&old);
    fs::rename(bundle, &old).map_err(|e| format!("Cannot replace {}: {e}", bundle.display()))?;
    if let Err(e) = fs::rename(&staged, bundle) {
        let _ = fs::rename(&old, bundle);
        return Err(format!("Cannot replace {}: {e}", bundle.display()));
    }
    let _ = fs::remove_dir_all(&old);
    run("open", &[Path::new("-n"), bundle])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A throwaway key pair made for these tests with `rsign generate -W`; the release key never signs test data.
    const TEST_KEY: &str = "untrusted comment: minisign public key: FE845E7B3FA68E76\n\
        RWR2jqY/e16E/sac9UiRFanXHwcleBC0F/AQS8hoU+tcm+NaJHhhhLd7\n";

    fn manifest(version: &str) -> Manifest {
        let file = Asset { url: "https://example.com/vbash".into(), size: 3, sha256: "00".into() };
        Manifest { version: version.into(), notes: "https://example.com/notes".into(),
            files: [(PLATFORM.to_owned(), file)].into_iter().collect() }
    }

    #[test]
    fn versions_compare_by_number() {
        assert_eq!(version("0.10.2"), Some((0, 10, 2)));
        assert_eq!(version("1.2.3-dev.abc"), Some((1, 2, 3)));
        assert_eq!(version("1.2"), None);
        assert_eq!(version("1.2.3.4"), None);
        assert!(version("0.10.0") > version("0.9.9"));
    }

    #[test]
    fn only_a_newer_release_is_offered() {
        assert_eq!(newer(manifest("0.2.0"), "0.2.0"), None);
        assert_eq!(newer(manifest("0.1.9"), "0.2.0"), None);
        let release = newer(manifest("0.10.0"), "0.9.1").expect("newer");
        assert_eq!(release.version, "0.10.0");
        assert_eq!(release.asset.map(|a| a.size), Some(3));
        let mut other = manifest("0.3.0");
        other.files.clear();
        assert_eq!(newer(other, "0.2.0").map(|r| r.asset), Some(None));
    }

    #[test]
    fn only_the_keys_signature_counts() {
        let text = include_bytes!("../testdata/update/update.json");
        let signature = include_str!("../testdata/update/update.json.minisig");
        assert_eq!(verify(text, signature, TEST_KEY).expect("signed").version, "9.9.9");
        let mut tampered = text.to_vec();
        let at = tampered.iter().position(|&b| b == b'9').expect("a digit");
        tampered[at] = b'8';
        assert!(verify(&tampered, signature, TEST_KEY).is_err());
        // Signed, but not by the release key.
        assert!(verify(text, signature, PUBLIC_KEY).is_err());
    }
}
