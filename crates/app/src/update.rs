// SPDX-License-Identifier: GPL-3.0-only

//! Updates. Each release carries `update.json`: its version, its notes, and per platform the file's URL, size and
//! SHA-256. CI signs it with minisign, and only a manifest signed by [`PUBLIC_KEY`] counts, so a download is trusted
//! by its hash. Installing replaces this copy of vbash in place: the Windows installer runs over the old install,
//! the AppImage file is swapped, the macOS app bundle is swapped. Other copies (the portable zip, the tarball, a
//! build from source) only hear that an update exists.

use std::{
    collections::BTreeMap,
    env,
    ffi::OsStr,
    fs,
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

/// This build's entry in the manifest; `None` on a system with no published build.
pub const PLATFORM: Option<&str> = if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
    Some("windows-x64")
} else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
    Some("macos-arm64")
} else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
    Some("linux-x86_64")
} else {
    None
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

/// `VBASH_UPDATE_URL` (a folder of files), for testing.
fn override_url() -> Option<String> {
    env::var("VBASH_UPDATE_URL").ok().filter(|url| !url.is_empty()).map(|url| url.trim_end_matches('/').to_owned())
}

/// Where the manifest is: the latest release, or `VBASH_UPDATE_URL`. The manifest must still carry the release key's
/// signature.
fn source() -> String { override_url().unwrap_or_else(|| LATEST.to_owned()) }

/// How long a download may go without receiving a byte before it fails.
const IDLE: Duration = Duration::from_secs(30);

/// `timeout` bounds a whole request, `idle` each wait for the next bytes. Requests are HTTPS only unless
/// `VBASH_UPDATE_URL` points them elsewhere.
fn agent(timeout: Option<Duration>, idle: Option<Duration>) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(timeout)
        .timeout_per_read(idle)
        .https_only(override_url().is_none())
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
    let agent = agent(Some(Duration::from_secs(30)), None);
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
        asset: PLATFORM.and_then(|key| manifest.files.get(key)).cloned(),
        version: manifest.version,
        notes: manifest.notes,
    })
}

/// Downloads `asset` into the cache, counting bytes into `received`, and checks its size and SHA-256. The other files
/// in the cache (older installers, a failed download's leftovers) go afterwards.
pub fn download(asset: &Asset, received: &AtomicU64) -> Result<PathBuf, String> {
    let name = asset.url.rsplit('/').next().filter(|n| !n.is_empty() && !n.contains(['\\', ':']) && *n != "..")
        .ok_or("The update's file name is invalid")?;
    let dir = dirs::cache_dir().ok_or("There is no cache folder to store the update in")?.join("vbash").join("updates");
    fs::create_dir_all(&dir).map_err(|e| format!("Cannot store the update in {}: {e}", dir.display()))?;
    let path = dir.join(name);
    let failed = |e: &dyn std::fmt::Display| format!("The update download failed: {e}");
    let response = agent(None, Some(IDLE)).get(&asset.url).call().map_err(|e| failed(&e))?;
    let mut body = response.into_body().into_with_config().limit(asset.size).reader();
    let (partial, file) = create_partial(&dir, name).map_err(|e| failed(&e))?;
    received.store(0, Ordering::Relaxed);
    let stored = write_body(&mut body, file, received).map_err(|e| failed(&e)).and_then(|()| check_file(&partial, asset))
        .and_then(|()| fs::rename(&partial, &path).map_err(|e| failed(&e)));
    if let Err(error) = stored {
        let _ = fs::remove_file(&partial);
        return Err(error);
    }
    for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
        let age = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).unwrap_or_default();
        if stale(&entry.file_name().to_string_lossy(), entry.path() == path, age) { let _ = fs::remove_file(entry.path()); }
    }
    Ok(path)
}

/// How old a temp file must be before it counts as a crashed download's leftover, not another instance's.
const ABANDONED: Duration = Duration::from_secs(24 * 60 * 60);

/// Whether a cache entry goes after a download: everything but the new file, except a recent `.part` file, which
/// another vbash may still be writing.
fn stale(name: &str, kept: bool, age: Duration) -> bool {
    !kept && (!name.ends_with(".part") || age > ABANDONED)
}

/// A new, empty temp file in `dir`; the name carries the process id so two vbash instances never share one.
fn create_partial(dir: &Path, name: &str) -> std::io::Result<(PathBuf, fs::File)> {
    let mut attempt = 0u32;
    loop {
        let path = dir.join(format!(".{name}.{}-{attempt}.part", std::process::id()));
        match fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => attempt += 1,
            file => return file.map(|file| (path, file)),
        }
    }
}

fn write_body(body: &mut impl Read, mut file: fs::File, received: &AtomicU64) -> std::io::Result<()> {
    let mut buffer = vec![0; 1 << 16];
    loop {
        let n = body.read(&mut buffer)?;
        if n == 0 { break; }
        file.write_all(&buffer[..n])?;
        received.fetch_add(n as u64, Ordering::Relaxed);
    }
    file.sync_all()
}

/// Fails unless the file at `path` has `asset`'s size and SHA-256: the check that binds what was verified to what runs.
fn check_file(path: &Path, asset: &Asset) -> Result<(), String> {
    let read = |e: std::io::Error| format!("Cannot read the update {}: {e}", path.display());
    let mut hash = Sha256::new();
    let size = std::io::copy(&mut fs::File::open(path).map_err(read)?, &mut hash).map_err(read)?;
    let digest: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if size != asset.size || !digest.eq_ignore_ascii_case(&asset.sha256) { return Err("The update file is damaged; try again".into()); }
    Ok(())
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
    appimage_installer(&exe, env::var_os("APPDIR").as_deref(), env::var_os("APPIMAGE").as_deref())
}

/// `Installer::AppImage(appimage)` only when `exe` runs from the mounted `appdir`. The AppImage runtime exports both
/// variables to every process below it, so a copy of vbash started from another AppImage inherits a stranger's.
fn appimage_installer(exe: &Path, appdir: Option<&OsStr>, appimage: Option<&OsStr>) -> Installer {
    let manual = Installer::Manual("Only the AppImage updates itself");
    let (Some(appdir), Some(appimage)) = (appdir.filter(|v| !v.is_empty()), appimage.filter(|v| !v.is_empty())) else { return manual };
    let inside = fs::canonicalize(appdir).and_then(|dir| Ok(fs::canonicalize(exe)?.starts_with(dir))).unwrap_or(false);
    if inside { Installer::AppImage(PathBuf::from(appimage)) } else { manual }
}

/// Installs the downloaded `file`, which must still be `asset`, and starts the new vbash; the caller then quits.
pub fn install(installer: &Installer, file: &Path, asset: &Asset) -> Result<(), String> {
    match installer {
        Installer::Windows => {
            check_file(file, asset)?;
            // Upgrades in place (the installer finds the old install by its AppId), closes this vbash if it is still
            // running, and starts the new one: see the [Run] section of packaging/windows/vbash.iss.
            Command::new(file).args(["/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/CLOSEAPPLICATIONS", "/RELAUNCH=1"])
                .spawn().map_err(|e| format!("Cannot start the installer: {e}"))?;
            Ok(())
        }
        Installer::AppImage(target) => {
            replace_appimage(file, asset, target)?;
            relaunch(target).spawn().map_err(|e| format!("Cannot start the new vbash: {e}"))?;
            Ok(())
        }
        Installer::MacApp(bundle) => {
            check_file(file, asset)?;
            install_mac(bundle, file)
        }
        Installer::Manual(why) => Err((*why).to_owned()),
    }
}

/// Replaces the AppImage `target` with `file`, keeping its permissions. The copy beside it is what gets checked
/// against `asset`, so the bytes installed are the bytes verified.
fn replace_appimage(file: &Path, asset: &Asset, target: &Path) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("Cannot replace {}: {e}", target.display());
    let dir = target.parent().ok_or_else(|| format!("Cannot replace {}", target.display()))?;
    // Copied beside the old file first, so the rename that replaces it is atomic.
    let staged = dir.join(".vbash-update.AppImage");
    let replaced = (|| {
        fs::copy(file, &staged).map_err(failed)?;
        check_file(&staged, asset)?;
        fs::set_permissions(&staged, fs::metadata(target).map_err(failed)?.permissions()).map_err(failed)?;
        fs::rename(&staged, target).map_err(failed)
    })();
    if replaced.is_err() { let _ = fs::remove_file(&staged); }
    replaced
}

/// What the old AppImage's runtime and `use_bundled_gstreamer` set; the new vbash sets its own.
const INHERITED: [&str; 7] =
    ["APPDIR", "APPIMAGE", "ARGV0", "OWD", "GST_PLUGIN_SYSTEM_PATH_1_0", "GST_PLUGIN_SCANNER_1_0", "GIO_MODULE_DIR"];

/// Starts the new AppImage as if from scratch. An open file this vbash inherits from its mount would keep the old
/// AppImage mounted, its daemon running, for as long as the new vbash runs, so the child marks every descriptor above
/// stderr close-on-exec (not closed: std reports an exec failure over one of them).
#[cfg(target_os = "linux")]
fn relaunch(program: &Path) -> Command {
    use std::os::unix::process::CommandExt;
    let mut command = Command::new(program);
    for var in INHERITED { command.env_remove(var); }
    // SAFETY: only async-signal-safe calls (syscall, fcntl) between fork and exec.
    unsafe {
        command.pre_exec(|| {
            if libc::syscall(libc::SYS_close_range, 3, libc::c_uint::MAX, libc::CLOSE_RANGE_CLOEXEC) != 0 {
                // Kernels before 5.9 have no close_range.
                for fd in 3..1024 { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC); }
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
            files: [(PLATFORM.expect("a system with a published build").to_owned(), file)].into_iter().collect() }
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

    /// A throwaway folder for one test.
    fn scratch(name: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("vbash-update-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch folder");
        dir
    }

    fn asset_of(bytes: &[u8]) -> Asset {
        let sha256 = Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
        Asset { url: "https://example.com/vbash.AppImage".into(), size: bytes.len() as u64, sha256 }
    }

    #[test]
    fn only_the_keys_signature_counts() {
        let text = include_bytes!("../testdata/update/update.json");
        let signature = include_str!("../testdata/update/update.json.minisig");
        minisign_verify::PublicKey::decode(PUBLIC_KEY).expect("the embedded release key decodes");
        assert_eq!(verify(text, signature, TEST_KEY).expect("signed").version, "9.9.9");
        let mut tampered = text.to_vec();
        let at = tampered.iter().position(|&b| b == b'9').expect("a digit");
        tampered[at] = b'8';
        let mismatch = "The update's signature does not match; it was ignored";
        assert_eq!(verify(&tampered, signature, TEST_KEY).err().as_deref(), Some(mismatch));
        // Signed, but not by the release key.
        assert_eq!(verify(text, signature, PUBLIC_KEY).err().as_deref(), Some(mismatch));
    }

    #[test]
    fn only_the_running_appimage_updates_itself() {
        let root = scratch("appimage-env");
        let (mount, other) = (root.join("mount"), root.join("other"));
        fs::create_dir_all(mount.join("usr/bin")).expect("mount");
        fs::create_dir_all(&other).expect("other");
        let (inside, outside) = (mount.join("usr/bin/vbash"), other.join("vbash"));
        fs::write(&inside, "").expect("exe");
        fs::write(&outside, "").expect("exe");
        let (appdir, image) = (mount.as_os_str(), OsStr::new("/home/u/vbash.AppImage"));
        assert_eq!(appimage_installer(&inside, Some(appdir), Some(image)), Installer::AppImage(PathBuf::from(image)));
        // Variables inherited from a parent AppImage: this vbash is not inside that mount.
        assert!(matches!(appimage_installer(&outside, Some(appdir), Some(image)), Installer::Manual(_)));
        assert!(matches!(appimage_installer(&inside, None, None), Installer::Manual(_)));
        assert!(matches!(appimage_installer(&inside, Some(appdir), None), Installer::Manual(_)));
        assert!(matches!(appimage_installer(&inside, None, Some(image)), Installer::Manual(_)));
        // A sibling folder that merely shares the mount's name prefix is not inside it.
        let sibling = root.join("mount-2");
        fs::create_dir_all(&sibling).expect("sibling");
        fs::write(sibling.join("vbash"), "").expect("exe");
        assert!(matches!(appimage_installer(&sibling.join("vbash"), Some(appdir), Some(image)), Installer::Manual(_)));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_cache_clean_up_spares_a_download_in_progress() {
        let day = Duration::from_secs(24 * 60 * 60);
        assert!(!stale(".vbash.AppImage.7-0.part", false, Duration::from_secs(60)));
        assert!(stale(".vbash.AppImage.7-0.part", false, day + Duration::from_secs(1)));
        assert!(stale("vbash-0.2.4.AppImage", false, Duration::ZERO));
        assert!(!stale("vbash-0.2.5.AppImage", true, day * 30));
    }

    #[test]
    fn a_file_changed_after_its_download_is_refused() {
        let dir = scratch("check-file");
        let file = dir.join("vbash.AppImage");
        fs::write(&file, b"release bytes").expect("file");
        let asset = asset_of(b"release bytes");
        assert_eq!(check_file(&file, &asset), Ok(()));
        // Same size, other bytes.
        fs::write(&file, b"tampered byte").expect("file");
        assert!(check_file(&file, &asset).is_err());
        // Same prefix, other size.
        fs::write(&file, b"release bytes and more").expect("file");
        assert!(check_file(&file, &asset).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_appimage_is_replaced_with_the_verified_bytes_and_the_old_permissions() {
        let dir = scratch("replace");
        let (file, target) = (dir.join("download"), dir.join("vbash.AppImage"));
        fs::write(&file, b"new").expect("download");
        fs::write(&target, b"old").expect("target");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&target, fs::Permissions::from_mode(0o700)).expect("mode");
            fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).expect("mode");
        }
        // A download that no longer matches what was verified leaves the old AppImage alone and no staged file behind.
        let before = fs::read_dir(&dir).expect("dir").count();
        assert!(replace_appimage(&file, &asset_of(b"other"), &target).is_err());
        assert_eq!(fs::read(&target).expect("target"), b"old");
        assert_eq!(fs::read_dir(&dir).expect("dir").count(), before);
        replace_appimage(&file, &asset_of(b"new"), &target).expect("replaced");
        assert_eq!(fs::read(&target).expect("target"), b"new");
        assert_eq!(fs::read_dir(&dir).expect("dir").count(), before);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&target).expect("target").permissions().mode() & 0o777, 0o700);
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
