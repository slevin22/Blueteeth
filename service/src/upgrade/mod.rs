//! Upgrading Blueteeth itself from its window (docs/releases.md, "Upgrading
//! from the window"; owner, 2026-12-24).
//!
//! Somebody presses a button; this server then does the rest by itself: it
//! looks for a newer version ([`crate::updates`]), downloads the installer
//! for its system, checks it against the signed manifest, and hands it to
//! the system ([`system`]). The request says only "go": which version, from
//! where and what is run comes from the signed manifest and the settings.
//!
//! - It never installs the version it has, or an older one.
//! - The installer replaces and restarts this service, so what is under way
//!   is kept in a file, and the next start says how it went ([`Upgrades::load`]).
//! - [`fleet`]: every server of the cluster, one after the other.
//! - [`install`]: the part that runs as root on Linux, which trusts nothing
//!   this service gives it.

// =============================================================================
// Imports
// =============================================================================

use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use log::{info, warn};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::private_files;
use crate::updates::{self, Installer, Manifest, ManifestError, Newest, VERSION};

pub mod fleet;
#[cfg(target_os = "linux")]
pub mod install;
pub mod system;

use fleet::Fleet;
use system::{Files, System};

// =============================================================================
// Constants
// =============================================================================

/// The file beside the settings that keeps what is under way over a restart.
pub const FILE: &str = "upgrade.json";
/// The manifest's name in the download folder.
pub const MANIFEST_FILE: &str = "release-manifest.json";

/// How long a finished upgrade is still shown.
const SHOWN_FOR: Duration = Duration::from_secs(24 * 60 * 60);
/// How long after installing the service waits to be restarted.
const RESTART_WAIT: Duration = Duration::from_secs(90);
/// How long after a start the download of the last upgrade is deleted: its
/// installer may still be finishing.
const TIDY_AFTER: Duration = Duration::from_secs(10 * 60);

// =============================================================================
// Types
// =============================================================================

/// Where an upgrade is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Fetching and checking the manifest.
    Checking,
    /// Finished: there is nothing newer.
    UpToDate,
    /// Downloading and checking the installer.
    Downloading,
    /// The system is installing it; the service restarts meanwhile.
    Installing,
    /// Finished: this is the new version.
    Done,
    /// Finished: why not is in [`Progress::error`].
    Failed,
}

/// One server's upgrade, as the window shows it and the file keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    /// Which one this is, so that a server asking knows it from an earlier.
    pub id: String,
    /// Where it is.
    pub state: State,
    /// The version it started from.
    pub from: String,
    /// The version found, once known.
    pub version: Option<String>,
    /// How much is downloaded, while it is.
    pub percent: Option<u8>,
    /// Why it failed, a sentence.
    pub error: Option<String>,
    /// When it came to this state, seconds since 1970.
    pub at: u64,
}

/// Where manifests and installers come from.
pub trait Source: Send + Sync {
    /// The text of the manifest at `url`.
    ///
    /// # Errors
    /// Why not, a sentence.
    fn manifest(&self, url: &str) -> Result<String, String>;

    /// Writes the `size` bytes at `url` to `file`, telling `progress` how
    /// many there are.
    ///
    /// # Errors
    /// Why not, a sentence.
    fn installer(
        &self,
        url: &str,
        size: u64,
        file: &mut File,
        progress: &dyn Fn(u64),
    ) -> Result<(), String>;
}

/// The update address, over HTTPS.
struct Web;

/// This server's upgrades: the one under way or last done, and the last
/// round of every server started here.
pub struct Upgrades {
    keys: Vec<[u8; 65]>,
    dev_key: Option<[u8; 65]>,
    system: Box<dyn System>,
    source: Box<dyn Source>,
    /// Why this server can't upgrade itself, looked up once.
    obstacle: OnceLock<Option<String>>,
    inner: Mutex<Inner>,
    restart_wait: Duration,
}

#[derive(Default)]
struct Inner {
    /// Where [`Kept`] is written; `None` until [`Upgrades::load`].
    file: Option<PathBuf>,
    kept: Kept,
}

/// What the file holds.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Kept {
    #[serde(default)]
    one: Option<Progress>,
    #[serde(default)]
    all: Option<Fleet>,
}

/// Told of a verified manifest, so the daily check knows it too.
pub type Found = Box<dyn Fn(&str, &Manifest) + Send>;

// =============================================================================
// Helpers
// =============================================================================

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn new_id() -> String {
    let mut bytes = [0u8; 8];
    if getrandom::fill(&mut bytes).is_err() {
        // Only told apart from this server's other upgrades.
        return format!("{:016x}", now());
    }
    crate::hex::encode(&bytes)
}

/// Makes `folder` afresh, for this service only, and empty.
fn fresh_folder(folder: &Path) -> Result<(), String> {
    let why = |e: std::io::Error| format!("Can't make a folder for the download: {e}");
    if private_files::is_untrusted(folder) {
        return Err("The folder for the download isn't Blueteeth's own".into());
    }
    match fs::remove_dir_all(folder) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(why(e)),
        _ => {}
    }
    private_files::create_dir(folder).map_err(why)
}

/// Checks the file at `path` against `expected`, as it is on the disk.
fn check_file(path: &Path, expected: &Installer) -> Result<(), String> {
    let mut file = File::open(path).map_err(|e| format!("Can't read the download: {e}"))?;
    check_open(&mut file, expected)
}

/// [`check_file`] for a file that is open.
fn check_open(file: &mut File, expected: &Installer) -> Result<(), String> {
    let found = updates::copy_hashed(file, &mut std::io::sink(), expected.size)
        .map_err(|e| format!("Can't read the download: {e}"))?;
    updates::check_copy(&found, expected)
}

impl State {
    /// Whether nothing more happens.
    #[must_use]
    pub fn finished(self) -> bool {
        matches!(self, Self::UpToDate | Self::Done | Self::Failed)
    }
}

impl Progress {
    fn begin() -> Self {
        Self {
            id: new_id(),
            state: State::Checking,
            from: VERSION.to_owned(),
            version: None,
            percent: None,
            error: None,
            at: now(),
        }
    }

    /// Whether it is still worth showing at `now`.
    fn current(&self, now: u64) -> bool {
        !self.state.finished() || now.saturating_sub(self.at) < SHOWN_FOR.as_secs()
    }
}

impl Source for Web {
    fn manifest(&self, url: &str) -> Result<String, String> {
        updates::fetch_https(url)
    }

    fn installer(
        &self,
        url: &str,
        size: u64,
        file: &mut File,
        progress: &dyn Fn(u64),
    ) -> Result<(), String> {
        updates::download_https(url, size, file, progress)
    }
}

// =============================================================================
// Public API
// =============================================================================

impl Default for Upgrades {
    fn default() -> Self {
        Self::new(
            system::install_keys(),
            Box::new(system::This),
            Box::new(Web),
        )
    }
}

impl Upgrades {
    /// Upgrades that trust `keys`, download from `source` and install with
    /// `system`.
    #[must_use]
    pub fn new(keys: Vec<[u8; 65]>, system: Box<dyn System>, source: Box<dyn Source>) -> Self {
        Self {
            keys,
            dev_key: updates::dev_key(),
            system,
            source,
            obstacle: OnceLock::new(),
            inner: Mutex::default(),
            restart_wait: RESTART_WAIT,
        }
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads what was under way from `file`, as the service starts, and works
    /// out how it went: this is the version that was being installed, or not.
    /// From then on it is kept there.
    pub fn load(self: &Arc<Self>, file: PathBuf) {
        let mut kept: Kept = private_files::read_to_string(&file)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        if let Some(one) = &mut kept.one {
            self.settle(one);
        }
        if let Some(all) = &mut kept.all {
            all.settle(kept.one.as_ref());
        }
        let mut inner = self.inner();
        inner.file = Some(file);
        inner.kept = kept;
        Self::save(&inner);
        drop(inner);
        let me = Arc::clone(self);
        let tidying = thread::Builder::new()
            .name("upgrade tidy".into())
            .spawn(move || {
                thread::sleep(TIDY_AFTER);
                let inner = me.inner();
                if let Some(folder) = me.system.folder().filter(|f| f.exists() && !inner.busy()) {
                    if let Err(e) = fs::remove_dir_all(&folder) {
                        log::debug!("upgrade: can't delete {}: {e}", folder.display());
                    }
                }
            });
        if let Err(e) = tidying {
            warn!("upgrade: can't start tidying up: {e}");
        }
    }

    /// How an upgrade that was under way when the service stopped went.
    fn settle(&self, one: &mut Progress) {
        if one.state.finished() {
            return;
        }
        let version = one.version.clone().unwrap_or_default();
        if one.state == State::Installing && !updates::newer(&version, VERSION) {
            info!("upgrade: Blueteeth {} is now {VERSION}", one.from);
            one.state = State::Done;
            one.version = Some(VERSION.to_owned());
        } else {
            let why = if one.state == State::Installing {
                self.system.why_failed(one.at).unwrap_or_else(|| {
                    format!("Blueteeth {version} wasn't installed; this is still {VERSION}")
                })
            } else {
                "Blueteeth stopped before the download was finished".to_owned()
            };
            warn!("upgrade: {why}");
            one.state = State::Failed;
            one.error = Some(why);
        }
        one.percent = None;
        one.at = now();
    }

    /// Why this server can't upgrade itself; `None` if it can.
    #[must_use]
    pub fn obstacle(&self) -> Option<String> {
        self.obstacle.get_or_init(|| self.system.obstacle()).clone()
    }

    /// Starts upgrading this server from the manifest at `url`, on a thread
    /// of its own. Answers the upgrade's id.
    ///
    /// # Errors
    /// Why not: it can't, or one is under way.
    pub fn start(self: &Arc<Self>, url: String, found: Found) -> Result<String, String> {
        if let Some(why) = self.obstacle() {
            return Err(why);
        }
        let id = {
            let mut inner = self.inner();
            if let Some(why) = inner.under_way() {
                return Err(why.to_owned());
            }
            inner.begin()
        };
        let me = Arc::clone(self);
        self.on_a_thread(move || {
            me.run(&url, &found);
        })?;
        Ok(id)
    }

    fn on_a_thread(&self, work: impl FnOnce() + Send + 'static) -> Result<(), String> {
        thread::Builder::new()
            .name("upgrade".into())
            .spawn(work)
            .map(|_| ())
            .map_err(|e| {
                let why = format!("Can't start the upgrade: {e}");
                self.finish(State::Failed, Some(why.clone()));
                why
            })
    }

    /// The upgrade that was begun, start to end. If it works, the service is
    /// replaced and this never returns.
    fn run(&self, url: &str, found: &Found) {
        match self.upgrade(url, found) {
            Ok(state) => self.finish(state, None),
            Err(why) => {
                warn!("upgrade: {why}");
                self.finish(State::Failed, Some(why));
            }
        }
    }

    fn upgrade(&self, url: &str, found: &Found) -> Result<State, String> {
        info!("upgrade: looking for a new version of Blueteeth");
        let Newest {
            url: from,
            text,
            manifest,
            keys,
        } = updates::newest(url, &self.keys, self.dev_key, |url| {
            self.source.manifest(url)
        })?;
        found(url, &manifest);
        self.step(|one| one.version = Some(manifest.version.clone()));
        if !updates::newer(&manifest.version, VERSION) {
            info!("upgrade: Blueteeth {VERSION} is the newest");
            return Ok(State::UpToDate);
        }
        let version = &manifest.version;
        updates::verify_installers(&manifest, &keys).map_err(|e| match e {
            ManifestError::NoInstallers => format!(
                "Blueteeth {version} is out, but its release can't be installed from here. Install it by hand"
            ),
            e => format!("The installers of Blueteeth {version} can't be trusted: {e}"),
        })?;
        let system = self.system.installer();
        let installer = manifest.installers.get(system).ok_or_else(|| {
            format!("Blueteeth {version} is out, but has no installer for this system ({system})")
        })?;

        let folder = self
            .system
            .folder()
            .ok_or("There is no folder for the download")?;
        fresh_folder(&folder)?;
        let files = Files {
            installer: folder.join(self.system.installer_file()),
            expected: installer.clone(),
            folder,
        };
        self.download(&from, &files)?;
        private_files::write_private(&files.folder.join(MANIFEST_FILE), text.as_bytes())
            .map_err(|e| format!("Can't keep the release's description: {e}"))?;

        info!("upgrade: installing Blueteeth {version}");
        self.step(|one| {
            one.state = State::Installing;
            one.percent = None;
            one.at = now();
        });
        self.system.install(&files)?;
        // Installed, and so restarted, any moment now.
        thread::sleep(self.restart_wait);
        Err(format!(
            "Blueteeth {version} was installed, but the service didn't restart. Restart it, or this PC"
        ))
    }

    fn download(&self, url: &str, files: &Files) -> Result<(), String> {
        let installer = &files.expected;
        let from = updates::beside(url, &installer.file);
        info!("upgrade: downloading {} ({} bytes)", from, installer.size);
        self.step(|one| {
            one.state = State::Downloading;
            one.percent = Some(0);
            one.at = now();
        });
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options
            .open(&files.installer)
            .map_err(|e| format!("Can't write the download: {e}"))?;
        let shown = std::cell::Cell::new(0);
        self.source
            .installer(&from, installer.size, &mut file, &|so_far| {
                let percent = u8::try_from((so_far * 100 / installer.size).min(100)).unwrap_or(100);
                if percent != shown.get() {
                    shown.set(percent);
                    self.inner().kept.set_percent(percent);
                }
            })?;
        file.sync_all()
            .map_err(|e| format!("Can't write the download: {e}"))?;
        drop(file);
        check_file(&files.installer, installer)
    }

    /// Changes the upgrade under way, and keeps it.
    fn step(&self, change: impl FnOnce(&mut Progress)) {
        let mut inner = self.inner();
        if let Some(one) = &mut inner.kept.one {
            change(one);
        }
        inner.kept.mirror();
        Self::save(&inner);
    }

    fn finish(&self, state: State, error: Option<String>) {
        self.step(|one| {
            one.state = state;
            one.percent = None;
            one.error = error;
            one.at = now();
        });
    }

    fn save(inner: &Inner) {
        let Some(file) = &inner.file else { return };
        let text = match serde_json::to_vec(&inner.kept) {
            Ok(text) => text,
            Err(e) => return warn!("upgrade: can't keep how it goes: {e}"),
        };
        if let Err(e) = private_files::write_private(file, &text) {
            warn!("upgrade: can't write {}: {e}", file.display());
        }
    }

    /// What this server tells the others of its upgrade: `why_not` and `one`.
    #[must_use]
    pub fn status_json(&self) -> Value {
        let one = self.inner().kept.one.clone();
        json!({
            "why_not": self.obstacle(),
            "one": one.filter(|one| one.current(now())),
        })
    }

    /// What the window shows: [`Self::status_json`], and in `all` the last
    /// round of every server started here.
    #[must_use]
    pub fn json(&self) -> Value {
        let mut all = self.status_json();
        let fleet = self.inner().kept.all.clone();
        all["all"] = json!(fleet.filter(|fleet| fleet.current(now())));
        all
    }
}

impl Inner {
    fn busy(&self) -> bool {
        self.under_way().is_some()
    }

    /// Why no other upgrade can start now.
    fn under_way(&self) -> Option<&'static str> {
        if self.kept.all.as_ref().is_some_and(|all| all.running) {
            return Some("All servers are being upgraded from this one now");
        }
        let one = self.kept.one.as_ref();
        one.is_some_and(|one| !one.state.finished())
            .then_some("This server is being upgraded already")
    }

    fn begin(&mut self) -> String {
        let one = Progress::begin();
        let id = one.id.clone();
        self.kept.one = Some(one);
        self.kept.mirror();
        id
    }
}

impl Kept {
    fn set_percent(&mut self, percent: u8) {
        if let Some(one) = &mut self.one {
            one.percent = Some(percent);
        }
        self.mirror();
    }

    /// Shows this server's own upgrade in the round it is part of.
    fn mirror(&mut self) {
        if let (Some(one), Some(all)) = (&self.one, &mut self.all) {
            all.mirror(one);
        }
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
pub(crate) mod tests {
    use super::*;
    use crate::signing::SigningKey;
    use std::io::Write;
    use std::sync::atomic::{AtomicUsize, Ordering};

    pub(crate) const URL: &str = "https://updates.example/latest/release-manifest.json";
    const NEW: &[u8] = b"the new Blueteeth";

    fn key() -> SigningKey {
        SigningKey::from_bytes(&[0x51; 32]).unwrap()
    }

    /// A signed manifest of `version` whose installer is `file`.
    fn manifest(version: &str, file: &[u8]) -> String {
        let (size, sha256) =
            updates::copy_hashed(&mut { file }, &mut std::io::sink(), u64::MAX).unwrap();
        let text = json!({
            "version": version,
            "notes_url": "https://updates.example/notes",
            "service_sha256": "ab".repeat(32),
            "firmware_version": "0.14.0",
            "installers": {"test": {"file": "new.bin", "size": size, "sha256": sha256}},
        });
        serde_json::to_string(&updates::sign_manifest(&text.to_string(), &key()).unwrap()).unwrap()
    }

    /// An update address that has `manifest` and, beside it, `file`.
    struct Fake {
        manifest: Result<String, String>,
        file: Vec<u8>,
    }

    impl Source for Fake {
        fn manifest(&self, url: &str) -> Result<String, String> {
            assert_eq!(url, URL);
            self.manifest.clone()
        }

        fn installer(
            &self,
            url: &str,
            _: u64,
            file: &mut File,
            progress: &dyn Fn(u64),
        ) -> Result<(), String> {
            assert_eq!(url, "https://updates.example/latest/new.bin");
            file.write_all(&self.file).unwrap();
            progress(self.file.len() as u64);
            Ok(())
        }
    }

    /// A system that counts what it is asked to install.
    struct Counting {
        folder: PathBuf,
        installs: Arc<AtomicUsize>,
        result: Result<(), String>,
        obstacle: Option<String>,
    }

    impl System for Counting {
        fn obstacle(&self) -> Option<String> {
            self.obstacle.clone()
        }
        fn installer(&self) -> &'static str {
            "test"
        }
        fn installer_file(&self) -> &'static str {
            "installer"
        }
        fn folder(&self) -> Option<PathBuf> {
            Some(self.folder.join("download"))
        }
        fn install(&self, files: &Files) -> Result<(), String> {
            assert_eq!(fs::read(&files.installer).unwrap(), NEW);
            assert!(files.folder.join(MANIFEST_FILE).is_file());
            self.installs.fetch_add(1, Ordering::SeqCst);
            self.result.clone()
        }
        fn why_failed(&self, _: u64) -> Option<String> {
            Some("the setup said no".into())
        }
    }

    /// Tells nobody of the manifest.
    pub(crate) fn nothing() -> Found {
        Box::new(|_: &str, _: &Manifest| ())
    }

    pub(crate) struct Bench {
        pub(crate) upgrades: Arc<Upgrades>,
        pub(crate) installs: Arc<AtomicUsize>,
        pub(crate) dir: PathBuf,
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    impl Bench {
        pub(crate) fn file(&self) -> PathBuf {
            self.dir.join(FILE)
        }

        pub(crate) fn one(&self) -> Progress {
            self.upgrades.inner().kept.one.clone().unwrap()
        }

        /// The upgrade, start to end, on this thread.
        fn go(&self) -> Progress {
            self.upgrades.inner().begin();
            self.upgrades.run(URL, &nothing());
            self.one()
        }
    }

    pub(crate) fn bench(
        manifest: Result<String, String>,
        file: &[u8],
        result: Result<(), String>,
        obstacle: Option<&str>,
    ) -> Bench {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "blueteeth-upgrade-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        fs::create_dir_all(&dir).unwrap();
        let installs = Arc::new(AtomicUsize::new(0));
        let system = Counting {
            folder: dir.clone(),
            installs: installs.clone(),
            result,
            obstacle: obstacle.map(str::to_owned),
        };
        let source = Fake {
            manifest,
            file: file.to_vec(),
        };
        let mut upgrades = Upgrades::new(vec![key().public()], Box::new(system), Box::new(source));
        upgrades.restart_wait = Duration::ZERO;
        Bench {
            upgrades: Arc::new(upgrades),
            installs,
            dir,
        }
    }

    /// A bench whose release is `version`, installed if it is newer.
    pub(crate) fn releasing(version: &str) -> Bench {
        bench(Ok(manifest(version, NEW)), NEW, Ok(()), None)
    }

    #[test]
    fn a_newer_version_is_downloaded_checked_and_installed() {
        let b = releasing("99.0.0");
        b.upgrades.load(b.file());
        let end = b.go();
        assert_eq!(b.installs.load(Ordering::SeqCst), 1);
        assert_eq!(end.version.as_deref(), Some("99.0.0"));
        // The fake doesn't restart the service, which is said.
        assert_eq!(end.state, State::Failed);
        assert!(end.error.unwrap().contains("didn't restart"));
    }

    /// The dev channel with a dev build, and the release channel with a
    /// release, whose installer is the only one there is.
    struct BothChannels;

    impl Source for BothChannels {
        fn manifest(&self, url: &str) -> Result<String, String> {
            let version = if url == updates::DEV_URL {
                "99.0.0-dev.3"
            } else {
                "99.0.0"
            };
            Ok(manifest(version, NEW))
        }

        fn installer(
            &self,
            url: &str,
            _: u64,
            file: &mut File,
            _: &dyn Fn(u64),
        ) -> Result<(), String> {
            assert_eq!(url, updates::beside(updates::DEFAULT_URL, "new.bin"));
            file.write_all(NEW).map_err(|e| e.to_string())
        }
    }

    #[test]
    fn a_dev_server_installs_a_newer_release_from_the_releases() {
        let mut b = releasing("99.0.0");
        Arc::get_mut(&mut b.upgrades).unwrap().source = Box::new(BothChannels);
        b.upgrades.inner().begin();
        let told = Arc::new(Mutex::new(String::new()));
        let heard = told.clone();
        let found: Found = Box::new(move |url: &str, m: &Manifest| {
            *heard.lock().unwrap() = format!("{} at {url}", m.version);
        });
        b.upgrades.run(updates::DEV_URL, &found);
        assert_eq!(b.installs.load(Ordering::SeqCst), 1);
        assert_eq!(b.one().version.as_deref(), Some("99.0.0"));
        // For the address that is set, or the window wouldn't show it.
        let at = format!("99.0.0 at {}", updates::DEV_URL);
        assert_eq!(*told.lock().unwrap(), at);
    }

    #[test]
    fn the_same_or_an_older_version_is_never_installed() {
        for version in [VERSION, "0.0.1"] {
            let b = releasing(version);
            assert_eq!(b.go().state, State::UpToDate, "{version}");
            assert_eq!(b.installs.load(Ordering::SeqCst), 0);
            assert!(!b.dir.join("download").exists(), "nothing downloaded");
        }
    }

    #[test]
    fn what_isnt_signed_or_isnt_the_signed_file_is_never_installed() {
        let good = manifest("99.0.0", NEW);
        let edit = |change: &dyn Fn(&mut Value)| {
            let mut value: Value = serde_json::from_str(&good).unwrap();
            change(&mut value);
            Ok(value.to_string())
        };
        let cases: [(&str, Result<String, String>, &[u8]); 7] = [
            ("the signed file", Ok(good.clone()), b"another Blueteeth"),
            ("the size", Ok(good.clone()), b"short"),
            (
                "can't be trusted",
                edit(&|m| m["version"] = json!("99.0.1")),
                NEW,
            ),
            (
                "installers of Blueteeth 99.0.0 can't be trusted",
                edit(&|m| m["installers"]["test"]["sha256"] = json!("00".repeat(32))),
                NEW,
            ),
            (
                "can't be installed from here",
                edit(&|m| {
                    m.as_object_mut().unwrap().remove("installers");
                }),
                NEW,
            ),
            ("nothing there", Err("nothing there (404)".into()), NEW),
            ("can't be trusted", Ok("<html>".into()), NEW),
        ];
        for (says, manifest, file) in cases {
            let b = bench(manifest, file, Ok(()), None);
            let end = b.go();
            assert_eq!(end.state, State::Failed, "{says}");
            let error = end.error.unwrap();
            if says != "the signed file" {
                assert!(error.contains(says), "{error}");
            }
            assert_eq!(b.installs.load(Ordering::SeqCst), 0, "{says}");
        }
    }

    #[test]
    fn a_release_with_nothing_for_this_system_says_so() {
        let text: Value = serde_json::from_str(&manifest("99.0.0", NEW)).unwrap();
        let mut other = text.clone();
        other["installers"] = json!({"mac": text["installers"]["test"]});
        let signed = updates::sign_manifest(&other.to_string(), &key()).unwrap();
        let b = bench(
            Ok(serde_json::to_string(&signed).unwrap()),
            NEW,
            Ok(()),
            None,
        );
        assert!(b
            .go()
            .error
            .unwrap()
            .contains("no installer for this system"));
    }

    #[test]
    fn the_result_is_known_after_the_restart() {
        let under_way = |state: State, version: &str| {
            let mut one = Progress::begin();
            one.state = state;
            one.from = "0.0.1".into();
            one.version = Some(version.into());
            one
        };
        let after = |one: Progress| {
            let b = releasing("99.0.0");
            let kept = Kept {
                one: Some(one),
                all: None,
            };
            fs::write(b.file(), serde_json::to_vec(&kept).unwrap()).unwrap();
            b.upgrades.load(b.file());
            let again: Kept = serde_json::from_slice(&fs::read(b.file()).unwrap()).unwrap();
            assert_eq!(again.one, Some(b.one()), "kept as settled");
            b.one()
        };
        // This is the version that was being installed.
        let done = after(under_way(State::Installing, VERSION));
        assert_eq!((done.state, done.error), (State::Done, None));
        // It isn't: the system says why.
        let failed = after(under_way(State::Installing, "99.0.0"));
        assert_eq!(failed.state, State::Failed);
        assert_eq!(failed.error.as_deref(), Some("the setup said no"));
        // Stopped before anything was installed.
        let stopped = after(under_way(State::Downloading, "99.0.0"));
        assert!(stopped.error.unwrap().contains("stopped before"));
        // Finished long ago: not shown any more.
        let b = releasing("99.0.0");
        let mut old = under_way(State::Done, VERSION);
        old.at -= SHOWN_FOR.as_secs() + 1;
        b.upgrades.inner().kept.one = Some(old);
        assert_eq!(b.upgrades.json()["one"], Value::Null);
    }

    #[test]
    fn a_file_that_cant_be_read_is_no_upgrade() {
        let b = releasing("99.0.0");
        fs::write(b.file(), "{not json").unwrap();
        b.upgrades.load(b.file());
        assert_eq!(b.upgrades.json()["one"], Value::Null);
    }

    #[test]
    fn one_at_a_time_and_only_where_it_can() {
        let b = releasing("99.0.0");
        b.upgrades.inner().begin();
        let again = b.upgrades.start(URL.into(), nothing());
        assert!(again.unwrap_err().contains("already"));

        let cant = bench(Err(String::new()), NEW, Ok(()), Some("not from a package"));
        let refused = cant.upgrades.start(URL.into(), nothing());
        assert_eq!(refused.unwrap_err(), "not from a package");
        assert_eq!(cant.upgrades.json()["why_not"], "not from a package");
    }

    #[test]
    fn a_failed_install_says_why() {
        let b = bench(
            Ok(manifest("99.0.0", NEW)),
            NEW,
            Err("the setup ended with 5".into()),
            None,
        );
        assert_eq!(b.go().error.as_deref(), Some("the setup ended with 5"));
    }
}
