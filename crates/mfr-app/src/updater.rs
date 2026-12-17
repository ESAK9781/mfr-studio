//! Self-update from GitHub Releases (native desktop builds made by the release workflow).
//!
//! Every few hours (and on demand from Settings or the command palette) the app reads
//! `releases/latest/download/latest.json`. If it names a newer version, the platform archive and
//! its minisign signature are downloaded with the OS's `curl`, the signature is verified against
//! the public key compiled in below, and the installed app is replaced in place. The new version
//! runs after a restart, which the workspace offers in a banner.
//!
//! The signature's trusted comment must read `"<asset> <tag>"`, so a validly signed archive for
//! another platform or an older release can't be substituted.
//!
//! Updates are only enabled in builds compiled with `MFR_UPDATE_CHANNEL=github` (set by
//! `.github/workflows/release.yml`); local `cargo run` / `cargo build` binaries never update.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
    time::Duration,
};

use gpui::{App, AsyncApp, Global};

/// GitHub `owner/repo` that publishes releases.
pub const REPO: &str = "ESAK9781/mfr-studio";
/// Version of the running build.
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
/// minisign public key for release archives. The secret key is the release workflow's
/// `MINISIGN_SECRET_KEY` repository secret.
const PUBLIC_KEY: &str = "U0wXYh+8b34SK1qlPqEtXsY0DoE4xXDOl8DwKH3uFXOUii1CpJ8ybZ1Z";
/// Delay before the first automatic check after launch.
const FIRST_CHECK_DELAY: Duration = Duration::from_secs(15);
/// Interval between automatic checks.
const CHECK_INTERVAL: Duration = Duration::from_secs(4 * 60 * 60);
/// Archives bigger than this are rejected before verification.
const MAX_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;
const USER_AGENT: &str = concat!("MFR-Studio-Updater/", env!("CARGO_PKG_VERSION"));
/// Suffix of files moved aside during an update; removed on the next launch.
const OLD_SUFFIX: &str = ".mfr-old";
const STAGING_DIR: &str = ".mfr-studio-update";

/// `true` when this binary was built by the release workflow and may update itself.
pub fn supported() -> bool {
    option_env!("MFR_UPDATE_CHANNEL") == Some("github") && asset_name().is_some()
}

/// The release archive for this platform.
pub fn asset_name() -> Option<&'static str> {
    if cfg!(target_os = "macos") {
        Some("MFR-Studio-macos-universal.zip")
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        Some("MFR-Studio-windows-x64.zip")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("MFR-Studio-linux-x64.tar.gz")
    } else {
        None
    }
}

/// `major.minor.patch` from `"v1.2.3"` / `"1.2.3"`. Pre-release and build suffixes are rejected.
pub fn parse_version(s: &str) -> Option<(u64, u64, u64)> {
    let s = s.trim().strip_prefix('v').unwrap_or(s.trim());
    let mut parts = s.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    parts.next().is_none().then_some((major, minor, patch))
}

/// A release newer than the running build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// Git tag, e.g. `v0.2.0`.
    pub tag: String,
    /// Display version, e.g. `0.2.0`.
    pub version: String,
}

impl Release {
    fn download_url(&self, file: &str) -> String {
        format!("https://github.com/{REPO}/releases/download/{}/{file}", self.tag)
    }
}

/// Parses `latest.json` (`{"version": "0.2.0", "tag": "v0.2.0"}`) and returns the release if it
/// is newer than `current`.
pub fn newer_release(latest_json: &str, current: &str) -> Result<Option<Release>, String> {
    let value: serde_json::Value =
        serde_json::from_str(latest_json).map_err(|e| format!("bad latest.json: {e}"))?;
    let tag = value["tag"].as_str().ok_or("latest.json has no tag")?;
    let latest = parse_version(tag).ok_or_else(|| format!("unrecognized release tag {tag:?}"))?;
    let current = parse_version(current).ok_or("unrecognized current version")?;
    // Tags must be plain `vX.Y.Z`; anything else could never be named in a signature comment.
    if tag != format!("v{}.{}.{}", latest.0, latest.1, latest.2) {
        return Err(format!("unrecognized release tag {tag:?}"));
    }
    Ok((latest > current).then(|| Release {
        tag: tag.to_string(),
        version: tag[1..].to_string(),
    }))
}

/// Trusted comment the release workflow signs into each archive's `.minisig`.
pub fn expected_comment(asset: &str, tag: &str) -> String {
    format!("{asset} {tag}")
}

/// Verifies `data` against a minisign signature made by the release key, including the trusted
/// comment that binds it to one asset name and tag.
pub fn verify(data: &[u8], signature: &str, comment: &str) -> Result<(), String> {
    verify_with_key(PUBLIC_KEY, data, signature, comment)
}

fn verify_with_key(key: &str, data: &[u8], signature: &str, comment: &str) -> Result<(), String> {
    let key = minisign_verify::PublicKey::from_base64(key).map_err(|e| format!("bad key: {e}"))?;
    let sig = minisign_verify::Signature::decode(signature)
        .map_err(|e| format!("bad signature file: {e}"))?;
    key.verify(data, &sig, false)
        .map_err(|e| format!("signature check failed: {e}"))?;
    if sig.trusted_comment() != comment {
        return Err(format!(
            "signature is for {:?}, expected {comment:?}",
            sig.trusted_comment()
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Install location
// ---------------------------------------------------------------------------------------------

static LAUNCH_EXE: OnceLock<Option<PathBuf>> = OnceLock::new();

/// Records the executable path before an update can rename it, and removes files left over
/// from a previous update. Call once at startup.
pub fn init_at_launch() {
    let exe = LAUNCH_EXE.get_or_init(|| std::env::current_exe().ok()).clone();
    if let Some(layout) = exe.as_deref().and_then(Layout::from_exe) {
        layout.remove_leftovers();
    }
}

fn launch_exe() -> Option<PathBuf> {
    LAUNCH_EXE.get_or_init(|| std::env::current_exe().ok()).clone()
}

/// Executable to relaunch after an update (Windows/Linux; macOS reopens the bundle).
pub fn restart_path() -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        None
    } else {
        launch_exe()
    }
}

/// Where the running app is installed and how to replace it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Layout {
    /// macOS: `…/MFR Studio.app`, replaced as a whole.
    Bundle(PathBuf),
    /// Windows/Linux: the folder holding the executable; its files are replaced one by one.
    Folder(PathBuf),
}

impl Layout {
    fn from_exe(exe: &Path) -> Option<Self> {
        if cfg!(target_os = "macos") {
            // …/MFR Studio.app/Contents/MacOS/mfr-app
            let app = exe.parent()?.parent()?.parent()?;
            (app.extension()? == "app").then(|| Self::Bundle(app.to_path_buf()))
        } else {
            Some(Self::Folder(exe.parent()?.to_path_buf()))
        }
    }

    fn current() -> Result<Self, String> {
        let exe = launch_exe().ok_or("can't find the running executable")?;
        if exe.to_string_lossy().contains("/AppTranslocation/") {
            return Err(
                "macOS is running MFR Studio from a temporary copy. Move it to your Applications \
                 folder to enable updates."
                    .into(),
            );
        }
        Self::from_exe(&exe).ok_or_else(|| "MFR Studio isn't running from its app bundle".into())
    }

    /// Directory the new version is unpacked into: next to the install, so renames stay on one
    /// filesystem.
    fn staging_dir(&self) -> PathBuf {
        match self {
            Self::Bundle(app) => app.parent().unwrap_or(app).join(STAGING_DIR),
            Self::Folder(dir) => dir.join(STAGING_DIR),
        }
    }

    fn remove_leftovers(&self) {
        let _ = fs::remove_dir_all(self.staging_dir());
        let dir = match self {
            Self::Bundle(app) => app.parent().map(Path::to_path_buf),
            Self::Folder(dir) => Some(dir.clone()),
        };
        let Some(dir) = dir else { return };
        let Ok(entries) = fs::read_dir(&dir) else { return };
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().contains(OLD_SUFFIX) {
                let path = entry.path();
                let _ = fs::remove_dir_all(&path).or_else(|_| fs::remove_file(&path));
            }
        }
    }

    /// Replaces the install with the unpacked archive in `unpacked`.
    fn replace_with(&self, unpacked: &Path) -> Result<(), String> {
        // The archive holds a single top-level entry: `MFR Studio.app` or the app folder.
        let top = single_entry(unpacked)?;
        match self {
            Self::Bundle(app) => {
                if top.extension().is_none_or(|e| e != "app") {
                    return Err("update archive doesn't contain an app bundle".into());
                }
                let old = aside_path(app);
                fs::rename(app, &old).map_err(|e| permission_hint(e, app))?;
                if let Err(e) = fs::rename(&top, app) {
                    let _ = fs::rename(&old, app);
                    return Err(format!("couldn't install the new version: {e}"));
                }
                let _ = fs::remove_dir_all(&old);
                Ok(())
            }
            Self::Folder(dir) => replace_folder_contents(&top, dir),
        }
    }
}

fn single_entry(dir: &Path) -> Result<PathBuf, String> {
    let mut entries = fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'));
    match (entries.next(), entries.next()) {
        (Some(only), None) => Ok(only.path()),
        _ => Err("unexpected update archive layout".into()),
    }
}

/// A free `<name>.mfr-old[-N]` path next to `path`.
fn aside_path(path: &Path) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let mut candidate = path.with_file_name(format!("{name}{OLD_SUFFIX}"));
    let mut n = 1;
    while candidate.exists() {
        // A file from an earlier update that is still locked (Windows): try the next name.
        let _ = fs::remove_dir_all(&candidate).or_else(|_| fs::remove_file(&candidate));
        if !candidate.exists() {
            break;
        }
        n += 1;
        candidate = path.with_file_name(format!("{name}{OLD_SUFFIX}-{n}"));
    }
    candidate
}

/// Moves every entry of `src` into `dest`. Existing files are first renamed aside (a running
/// executable can be renamed but not overwritten on Windows) and restored if a move fails.
fn replace_folder_contents(src: &Path, dest: &Path) -> Result<(), String> {
    let mut moved_aside: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut installed: Vec<PathBuf> = Vec::new();
    let result = (|| {
        for entry in fs::read_dir(src).map_err(|e| e.to_string())?.flatten() {
            let target = dest.join(entry.file_name());
            if target.exists() {
                let old = aside_path(&target);
                fs::rename(&target, &old).map_err(|e| permission_hint(e, dest))?;
                moved_aside.push((target.clone(), old));
            }
            fs::rename(entry.path(), &target)
                .map_err(|e| format!("couldn't install {}: {e}", target.display()))?;
            installed.push(target);
        }
        Ok(())
    })();
    if result.is_err() {
        for path in installed {
            let _ = fs::remove_dir_all(&path).or_else(|_| fs::remove_file(&path));
        }
        for (original, old) in moved_aside {
            let _ = fs::rename(old, original);
        }
    } else {
        for (_, old) in moved_aside {
            // Fails for the running executable on Windows; removed on the next launch.
            let _ = fs::remove_dir_all(&old).or_else(|_| fs::remove_file(&old));
        }
    }
    result
}

fn permission_hint(err: std::io::Error, path: &Path) -> String {
    if err.kind() == std::io::ErrorKind::PermissionDenied {
        format!(
            "no permission to update {}. Download the new version from the website instead.",
            path.display()
        )
    } else {
        format!("couldn't replace {}: {err}", path.display())
    }
}

// ---------------------------------------------------------------------------------------------
// Network + archives (system tools; nothing here pulls in a TLS stack)
// ---------------------------------------------------------------------------------------------

fn system_tool(name: &str) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        PathBuf::from(root).join("System32").join(format!("{name}.exe"))
    }
    #[cfg(not(target_os = "windows"))]
    {
        ["/usr/bin", "/bin", "/usr/local/bin"]
            .iter()
            .map(|dir| Path::new(dir).join(name))
            .find(|p| p.exists())
            .unwrap_or_else(|| PathBuf::from(name))
    }
}

fn command(program: PathBuf) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

fn run(mut cmd: Command, what: &str) -> Result<Vec<u8>, String> {
    let out = cmd
        .output()
        .map_err(|e| format!("couldn't run {what}: {e}"))?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(format!("{what} failed: {}", err.trim()))
    }
}

/// HTTPS GET with the system `curl`. Writes to `out` when given, else returns the body.
fn fetch(url: &str, out: Option<&Path>) -> Result<Vec<u8>, String> {
    let mut cmd = command(system_tool("curl"));
    cmd.args([
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--connect-timeout",
        "20",
        "--max-time",
        "900",
        "--retry",
        "2",
        "--max-filesize",
    ])
    .arg(MAX_ARCHIVE_BYTES.to_string())
    .args(["--user-agent", USER_AGENT]);
    if let Some(out) = out {
        cmd.arg("--output").arg(out);
    }
    cmd.arg(url);
    run(cmd, "download")
}

fn extract(archive: &Path, dest: &Path) -> Result<(), String> {
    fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    let cmd = if cfg!(target_os = "macos") {
        // ditto keeps the bundle's symlinks, permissions and code signature intact.
        let mut cmd = command(system_tool("ditto"));
        cmd.args(["-x", "-k"]).arg(archive).arg(dest);
        cmd
    } else {
        // Windows 10+ ships bsdtar as tar.exe, which also reads zip files.
        let mut cmd = command(system_tool("tar"));
        cmd.arg("-xf").arg(archive).arg("-C").arg(dest);
        cmd
    };
    run(cmd, "unpacking the update").map(|_| ())
}

/// Reads `latest.json` from the newest release.
pub fn check() -> Result<Option<Release>, String> {
    let url = format!("https://github.com/{REPO}/releases/latest/download/latest.json");
    let body = fetch(&url, None)?;
    newer_release(&String::from_utf8_lossy(&body), CURRENT_VERSION)
}

/// Downloads, verifies and installs `release` over the running app.
pub fn install(release: &Release) -> Result<(), String> {
    let asset = asset_name().ok_or("no release build for this platform")?;
    let layout = Layout::current()?;
    let staging = layout.staging_dir();
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging).map_err(|e| permission_hint(e, &staging))?;
    let result = (|| {
        let archive = staging.join(asset);
        fetch(&release.download_url(asset), Some(&archive))?;
        let signature = fetch(&release.download_url(&format!("{asset}.minisig")), None)?;
        let data = fs::read(&archive).map_err(|e| e.to_string())?;
        verify(
            &data,
            &String::from_utf8_lossy(&signature),
            &expected_comment(asset, &release.tag),
        )?;
        let unpacked = staging.join("unpacked");
        extract(&archive, &unpacked)?;
        layout.replace_with(&unpacked)
    })();
    let _ = fs::remove_dir_all(&staging);
    result
}

// ---------------------------------------------------------------------------------------------
// App state (a GPUI global the workspace renders as a banner)
// ---------------------------------------------------------------------------------------------

/// What the updater is doing; shown in the workspace banner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateState {
    Idle,
    Checking,
    UpToDate,
    Downloading(String),
    /// The new version is installed; it runs after a restart.
    Ready(String),
    Failed(String),
}

/// Global updater state.
pub struct Updater {
    pub state: UpdateState,
    /// Automatic checks (Settings → Updates).
    pub auto: bool,
    /// The user asked for this check, so progress, "up to date" and errors are shown.
    pub manual: bool,
    /// Banner closed by the user.
    pub dismissed: bool,
}

impl Global for Updater {}

impl Updater {
    /// Installs the global and starts the periodic background checks.
    pub fn init(auto: bool, cx: &mut App) {
        cx.set_global(Updater {
            state: UpdateState::Idle,
            auto,
            manual: false,
            dismissed: false,
        });
        if !supported() || std::env::var_os("MFR_NO_AUTO_UPDATE").is_some() {
            return;
        }
        cx.spawn(async move |cx: &mut AsyncApp| {
            cx.background_executor().timer(FIRST_CHECK_DELAY).await;
            loop {
                let auto = cx.update(|cx| cx.global::<Updater>().auto);
                if auto {
                    cx.update(|cx| Self::check_now(false, cx));
                }
                cx.background_executor().timer(CHECK_INTERVAL).await;
            }
        })
        .detach();
    }

    pub fn set_auto(auto: bool, cx: &mut App) {
        if let Some(u) = cx.try_global::<Updater>()
            && u.auto != auto
        {
            cx.global_mut::<Updater>().auto = auto;
        }
    }

    /// Banner content, if any should be shown.
    pub fn banner(cx: &App) -> Option<UpdateState> {
        let u = cx.try_global::<Updater>()?;
        if u.dismissed {
            return None;
        }
        match &u.state {
            UpdateState::Idle => None,
            UpdateState::Ready(_) => Some(u.state.clone()),
            state if u.manual => Some(state.clone()),
            _ => None,
        }
    }

    pub fn dismiss(cx: &mut App) {
        if cx.has_global::<Updater>() {
            cx.global_mut::<Updater>().dismissed = true;
            cx.refresh_windows();
        }
    }

    fn set_state(state: UpdateState, cx: &mut App) {
        let u = cx.global_mut::<Updater>();
        u.state = state;
        cx.refresh_windows();
    }

    /// Checks for an update and installs it. `manual` checks report every outcome.
    pub fn check_now(manual: bool, cx: &mut App) {
        if !cx.has_global::<Updater>() {
            return;
        }
        let u = cx.global_mut::<Updater>();
        if manual {
            u.manual = true;
            u.dismissed = false;
        }
        match u.state {
            UpdateState::Checking | UpdateState::Downloading(_) | UpdateState::Ready(_) => {
                cx.refresh_windows();
                return;
            }
            _ => {}
        }
        if !supported() {
            Self::set_state(
                UpdateState::Failed(
                    "This is a development build. Release builds from GitHub update themselves."
                        .into(),
                ),
                cx,
            );
            return;
        }
        Self::set_state(UpdateState::Checking, cx);
        let executor = cx.background_executor().clone();
        cx.spawn(async move |cx: &mut AsyncApp| {
            let checked = executor.spawn(async { check() }).await;
            let release = match checked {
                Ok(Some(release)) => release,
                Ok(None) => {
                    cx.update(|cx| Self::set_state(UpdateState::UpToDate, cx));
                    return;
                }
                Err(err) => {
                    eprintln!("MFR Studio: update check failed: {err}");
                    cx.update(|cx| Self::set_state(UpdateState::Failed(err), cx));
                    return;
                }
            };
            let version = release.version.clone();
            cx.update(|cx| Self::set_state(UpdateState::Downloading(version.clone()), cx));
            let installed = executor.spawn(async move { install(&release) }).await;
            cx.update(|cx| match installed {
                Ok(()) => {
                    cx.global_mut::<Updater>().dismissed = false;
                    Self::set_state(UpdateState::Ready(version), cx);
                }
                Err(err) => {
                    eprintln!("MFR Studio: update to {version} failed: {err}");
                    Self::set_state(UpdateState::Failed(err), cx);
                }
            });
        })
        .detach();
    }

    /// Relaunches into the installed update.
    pub fn restart(cx: &mut App) {
        if let Some(path) = restart_path() {
            cx.set_restart_path(path);
        }
        cx.restart();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_parse_and_compare() {
        assert_eq!(parse_version("v1.2.3"), Some((1, 2, 3)));
        assert_eq!(parse_version("0.10.0"), Some((0, 10, 0)));
        assert_eq!(parse_version("v1.2"), None);
        assert_eq!(parse_version("v1.2.3-beta.1"), None);
        assert_eq!(parse_version("v1.2.3.4"), None);
        assert!(parse_version("0.10.0") > parse_version("0.9.9"));
    }

    #[test]
    fn newer_release_only_when_newer() {
        let json = r#"{"version":"0.2.0","tag":"v0.2.0"}"#;
        assert_eq!(
            newer_release(json, "0.1.9").unwrap(),
            Some(Release { tag: "v0.2.0".into(), version: "0.2.0".into() })
        );
        assert_eq!(newer_release(json, "0.2.0").unwrap(), None);
        assert_eq!(newer_release(json, "1.0.0").unwrap(), None);
        assert!(newer_release(r#"{"tag":"v0.2.0-rc1"}"#, "0.1.0").is_err());
        assert!(newer_release(r#"{"tag":"v00.2.0"}"#, "0.1.0").is_err());
        assert!(newer_release("not json", "0.1.0").is_err());
    }

    /// Fixture signed with a throwaway SLH-DSA key (`minisign -G -W`), trusted comment
    /// `fixture.txt v9.9.9`.
    const FIXTURE_KEY: &str = include_str!("../tests/fixtures/updater/fixture.pub.b64");
    const FIXTURE_DATA: &[u8] = include_bytes!("../tests/fixtures/updater/fixture.txt");
    const FIXTURE_SIG: &str = include_str!("../tests/fixtures/updater/fixture.txt.minisig");

    #[test]
    fn verifies_signature_and_trusted_comment() {
        let key = FIXTURE_KEY.trim();
        verify_with_key(key, FIXTURE_DATA, FIXTURE_SIG, "fixture.txt v9.9.9").unwrap();
        // Replayed for another asset / version.
        assert!(verify_with_key(key, FIXTURE_DATA, FIXTURE_SIG, "fixture.txt v9.9.8").is_err());
        // Tampered data.
        let mut data = FIXTURE_DATA.to_vec();
        data[0] ^= 1;
        assert!(verify_with_key(key, &data, FIXTURE_SIG, "fixture.txt v9.9.9").is_err());
        // The release key didn't sign it.
        assert!(verify(FIXTURE_DATA, FIXTURE_SIG, "fixture.txt v9.9.9").is_err());
    }

    #[test]
    fn release_key_parses() {
        minisign_verify::PublicKey::from_base64(PUBLIC_KEY).unwrap();
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mfr-updater-{name}-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn folder_install_replaces_files_and_cleans_up() {
        let root = temp_dir("folder");
        let install = root.join("app");
        fs::create_dir_all(&install).unwrap();
        fs::write(install.join("mfr-studio"), "old").unwrap();
        fs::write(install.join("user-note.txt"), "keep").unwrap();
        let unpacked = root.join("unpacked");
        fs::create_dir_all(unpacked.join("mfr-studio-dir")).unwrap();
        fs::write(unpacked.join("mfr-studio-dir/mfr-studio"), "new").unwrap();
        fs::write(unpacked.join("mfr-studio-dir/mfr-mcp"), "mcp").unwrap();

        let layout = Layout::Folder(install.clone());
        layout.replace_with(&unpacked).unwrap();
        assert_eq!(fs::read_to_string(install.join("mfr-studio")).unwrap(), "new");
        assert_eq!(fs::read_to_string(install.join("mfr-mcp")).unwrap(), "mcp");
        assert_eq!(fs::read_to_string(install.join("user-note.txt")).unwrap(), "keep");

        fs::write(install.join(format!("mfr-studio{OLD_SUFFIX}")), "stale").unwrap();
        layout.remove_leftovers();
        let names: Vec<_> = fs::read_dir(&install)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.iter().all(|n| !n.contains(OLD_SUFFIX)), "{names:?}");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn bundle_install_swaps_the_app() {
        let root = temp_dir("bundle");
        let app = root.join("MFR Studio.app");
        fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        fs::write(app.join("Contents/MacOS/mfr-app"), "old").unwrap();
        let unpacked = root.join("unpacked");
        fs::create_dir_all(unpacked.join("MFR Studio.app/Contents/MacOS")).unwrap();
        fs::write(unpacked.join("MFR Studio.app/Contents/MacOS/mfr-app"), "new").unwrap();

        Layout::Bundle(app.clone()).replace_with(&unpacked).unwrap();
        assert_eq!(fs::read_to_string(app.join("Contents/MacOS/mfr-app")).unwrap(), "new");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2, "old bundle removed");

        // An archive without a bundle is refused and the install is untouched.
        let bad = root.join("bad");
        fs::create_dir_all(bad.join("folder")).unwrap();
        assert!(Layout::Bundle(app.clone()).replace_with(&bad).is_err());
        assert_eq!(fs::read_to_string(app.join("Contents/MacOS/mfr-app")).unwrap(), "new");
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn layout_from_bundle_exe() {
        let exe = Path::new("/Applications/MFR Studio.app/Contents/MacOS/mfr-app");
        assert_eq!(
            Layout::from_exe(exe),
            Some(Layout::Bundle("/Applications/MFR Studio.app".into()))
        );
        assert_eq!(Layout::from_exe(Path::new("/repo/target/release/mfr-app")), None);
    }
}
