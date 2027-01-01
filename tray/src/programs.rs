//! Which programs run on this PC and which are in full screen, for the
//! automations (docs/automations.md "Programs").
//!
//! The service says what to look for ([`Watch`], in its status); only then is
//! anything looked at, and only the programs asked about are told, with those
//! in full screen when an automation goes by that. The programs with a window
//! are listed only while the owner picks one in Blueteeth's window.
//!
//! - **Windows:** Windows' own PowerShell stays open while there is something
//!   to look for, and answers a line at a time ([`Looker`]).
//! - **Linux:** `/proc` for the programs; `xprop` for the windows, so full
//!   screen isn't seen in a Wayland session's own windows.

// =============================================================================
// Imports
// =============================================================================

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

// =============================================================================
// Constants
// =============================================================================

/// Windows that cover the screen and are no program's of the owner's: the
/// desktop, parts of Windows and overlays.
const NOT_PROGRAMS: &[&str] = &[
    "explorer.exe",
    "textinputhost.exe",
    "shellexperiencehost.exe",
    "startmenuexperiencehost.exe",
    "searchhost.exe",
    "lockapp.exe",
    "nvidia overlay.exe",
    "blueteeth-tray.exe",
];

/// How far a window in full screen may be off the screen's edges. One that
/// is only maximized reaches past them by more.
const EDGE: i32 = 2;

/// An unchanged report is sent again this long after the last: the service
/// forgets one after 12 s, and then takes this PC's tray for gone.
const KEEP_ALIVE: Duration = Duration::from_secs(6);

// =============================================================================
// Types
// =============================================================================

/// What the service wants to know, from its status.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Watch {
    /// Programs by name, in small letters.
    #[serde(default)]
    pub programs: Vec<String>,
    /// Whether to look for programs in full screen.
    #[serde(default)]
    pub full_screen: bool,
    /// Whether to list the programs with a window.
    #[serde(default)]
    pub list: bool,
}

/// A screen, or where a window is, in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    /// Its left edge.
    pub x: i32,
    /// Its top edge.
    pub y: i32,
    /// Its width.
    pub w: i32,
    /// Its height.
    pub h: i32,
}

/// A program's window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    /// The program's name.
    pub name: String,
    /// The window's title.
    pub title: String,
    /// Whether it's in full screen.
    pub full: bool,
}

/// What was seen.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Seen {
    /// Every program running, by name.
    pub names: BTreeSet<String>,
    /// Their windows, if those were asked for.
    pub windows: Vec<Window>,
}

/// What the service was last told, to send only what is news.
#[derive(Debug, Default)]
pub struct Reports {
    last: Option<(Value, Instant)>,
}

// =============================================================================
// Public API
// =============================================================================

impl Reports {
    /// Whether `report` is to be sent at `now`: it differs from the last one
    /// sent, or that was [`KEEP_ALIVE`] ago.
    #[must_use]
    pub fn due(&self, report: &Value, now: Instant) -> bool {
        self.last
            .as_ref()
            .is_none_or(|(sent, at)| sent != report || now.duration_since(*at) >= KEEP_ALIVE)
    }

    /// Notes that the service took `report`, sent at `now`.
    pub fn sent(&mut self, report: Value, now: Instant) {
        self.last = Some((report, now));
    }
}

impl Watch {
    /// Whether there is nothing to look for.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.programs.is_empty() && !self.windows()
    }

    /// Whether windows matter, not only which programs run.
    #[must_use]
    pub fn windows(&self) -> bool {
        self.full_screen || self.list
    }
}

/// Whether a window at `at` fills one of `screens` exactly.
#[must_use]
pub fn fills(at: Area, screens: &[Area]) -> bool {
    let near = |a: i32, b: i32| a.saturating_sub(b).abs() <= EDGE;
    screens
        .iter()
        .any(|s| near(at.x, s.x) && near(at.y, s.y) && near(at.w, s.w) && near(at.h, s.h))
}

/// Whether `wanted`, as an automation names a program, is `name`: also
/// without its `.exe`.
fn is_named(wanted: &str, name: &str) -> bool {
    let bare = |n: &str| n.strip_suffix(".exe").unwrap_or(n).to_owned();
    bare(&wanted.to_lowercase()) == bare(&name.to_lowercase())
}

/// What the service is told: only what it asked about.
#[must_use]
pub fn report(watch: &Watch, seen: &Seen) -> Value {
    let running: Vec<&String> = watch
        .programs
        .iter()
        .filter(|p| seen.names.iter().any(|n| is_named(p, n)))
        .collect();
    let mine = |w: &&Window| !NOT_PROGRAMS.contains(&w.name.to_lowercase().as_str());
    let mut full = BTreeSet::new();
    if watch.full_screen {
        for window in seen.windows.iter().filter(mine).filter(|w| w.full) {
            // As the automation names it, where one does.
            let named = watch.programs.iter().find(|p| is_named(p, &window.name));
            full.insert(named.cloned().unwrap_or_else(|| window.name.to_lowercase()));
        }
    }
    let mut listed = BTreeMap::new();
    if watch.list {
        for window in seen.windows.iter().filter(mine) {
            if !window.title.is_empty() {
                listed
                    .entry(window.name.to_lowercase())
                    .or_insert_with(|| json!({ "name": window.name, "title": window.title }));
            }
        }
    }
    let listed: Vec<Value> = listed.into_values().collect();
    // What was looked for: a program that isn't among them may run all the same.
    json!({
        "tray": std::process::id(), // each person signed in has one
        "running": running, "full_screen": full, "windows": listed,
        "looked_for": watch.programs, "looked_full": watch.full_screen,
    })
}

// =============================================================================
// Windows
// =============================================================================

/// Answers each line it is sent: `N`, a tab and a name for every program,
/// and for the line `windows` also `W`, name, x, y, width, height and title
/// for every window, then a dot. Ends with its input, so with the tray.
#[cfg(target_os = "windows")]
const LOOK_SCRIPT: &str = r#"
$ErrorActionPreference = 'SilentlyContinue'
$out = New-Object IO.StreamWriter([Console]::OpenStandardOutput(), (New-Object Text.UTF8Encoding $false))
$in = New-Object IO.StreamReader([Console]::OpenStandardInput())
$ready = $false
while ($null -ne ($ask = $in.ReadLine())) {
  $all = [Diagnostics.Process]::GetProcesses()
  foreach ($n in ($all | ForEach-Object { $_.ProcessName } | Sort-Object -Unique)) { $out.WriteLine("N`t$n.exe") }
  if ($ask -eq 'windows') {
    if (-not $ready) { Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes; $ready = $true }
    foreach ($p in $all) {
      if ($p.MainWindowHandle -eq [IntPtr]::Zero) { continue }
      try {
        $r = [System.Windows.Automation.AutomationElement]::FromHandle($p.MainWindowHandle).Current.BoundingRectangle
        if ($r.IsEmpty) { continue }
        $title = $p.MainWindowTitle -replace '[\x00-\x1f]', ' '
        $out.WriteLine((@('W', ($p.ProcessName + '.exe'), [int]$r.X, [int]$r.Y, [int]$r.Width, [int]$r.Height, $title) -join "`t"))
      } catch { }
    }
  }
  foreach ($p in $all) { $p.Dispose() }
  $out.WriteLine('.')
  $out.Flush()
}
"#;

/// Reads [`LOOK_SCRIPT`]'s answer.
#[must_use]
pub fn parse<'a>(lines: impl IntoIterator<Item = &'a str>, screens: &[Area]) -> Seen {
    let mut seen = Seen::default();
    for line in lines {
        let mut parts = line.splitn(7, '\t');
        match parts.next() {
            Some("N") => seen.names.extend(parts.next().map(str::to_owned)),
            Some("W") => {
                let Some(name) = parts.next() else { continue };
                let mut number = || parts.next().and_then(|p| p.parse().ok());
                let (Some(x), Some(y), Some(w), Some(h)) = (number(), number(), number(), number())
                else {
                    continue;
                };
                seen.windows.push(Window {
                    name: name.to_owned(),
                    title: parts.next().unwrap_or_default().trim().to_owned(),
                    full: fills(Area { x, y, w, h }, screens),
                });
            }
            _ => {}
        }
    }
    seen
}

/// Looks at the programs. On Windows it keeps its helper open between looks;
/// dropping it ends that.
#[cfg(target_os = "windows")]
#[derive(Debug, Default)]
pub struct Looker {
    helper: Option<Helper>,
}

#[cfg(target_os = "windows")]
#[derive(Debug)]
struct Helper {
    child: std::process::Child,
    asks: std::process::ChildStdin,
    lines: std::sync::mpsc::Receiver<String>,
}

#[cfg(target_os = "windows")]
impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(target_os = "windows")]
impl Helper {
    fn start() -> io::Result<Self> {
        use std::io::BufRead;
        use std::process::Stdio;
        let mut child = crate::platform::powershell(LOOK_SCRIPT)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let piped = || io::Error::other("the helper has no pipes");
        let asks = child.stdin.take().ok_or_else(piped)?;
        let answers = child.stdout.take().ok_or_else(piped)?;
        let (send, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in io::BufReader::new(answers).lines().map_while(Result::ok) {
                if send.send(line).is_err() {
                    return;
                }
            }
        });
        Ok(Self { child, asks, lines })
    }

    fn look(&mut self, windows: bool) -> io::Result<Vec<String>> {
        use std::io::Write;
        self.asks
            .write_all(if windows { b"windows\n" } else { b"names\n" })?;
        self.asks.flush()?;
        // A program that hangs can keep it waiting.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut lines = Vec::new();
        loop {
            let left = until.saturating_duration_since(std::time::Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) if line == "." => return Ok(lines),
                Ok(line) => lines.push(line),
                Err(e) => return Err(io::Error::other(e)),
            }
        }
    }
}

#[cfg(target_os = "windows")]
impl Looker {
    /// Looks once. `windows`: also at the windows.
    ///
    /// # Errors
    /// If the helper can't be started or doesn't answer; the next look
    /// starts another.
    pub fn look(&mut self, windows: bool, screens: &[Area]) -> io::Result<Seen> {
        let mut helper = match self.helper.take() {
            Some(helper) => helper,
            None => Helper::start()?,
        };
        let lines = helper.look(windows)?;
        self.helper = Some(helper);
        Ok(parse(lines.iter().map(String::as_str), screens))
    }

    /// Nothing to look for now: ends the helper.
    pub fn rest(&mut self) {
        self.helper = None;
    }
}

// =============================================================================
// Linux
// =============================================================================

/// A program's names from its `/proc` files: what it calls itself, and its
/// command's, which for a Windows game under Proton is the game's `.exe`.
#[must_use]
pub fn names_of(comm: &str, cmdline: &[u8]) -> Vec<String> {
    let first = cmdline.split(|b| *b == 0).next().unwrap_or_default();
    let command = String::from_utf8_lossy(first);
    let command = command
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .trim()
        .to_owned();
    let mut names = vec![command, comm.trim().to_owned()];
    names.retain(|n| !n.is_empty());
    names.dedup();
    names
}

/// What `xprop` says of one window: its program's ID, its title and whether
/// it's in full screen.
#[must_use]
pub fn parse_xprop(text: &str) -> (Option<u32>, String, bool) {
    let value = |key: &str| {
        text.lines()
            .find(|l| l.starts_with(key))
            .and_then(|l| l.split_once(['=', ':']))
            .map(|(_, v)| v.trim())
    };
    let title = text
        .lines()
        .find(|l| l.starts_with("_NET_WM_NAME"))
        .and_then(|l| l.split_once(" = "))
        .map_or("", |(_, v)| v.trim().trim_matches('"'));
    (
        value("_NET_WM_PID").and_then(|v| v.parse().ok()),
        title.to_owned(),
        text.contains("_NET_WM_STATE_FULLSCREEN"),
    )
}

/// The window IDs after `key` in `xprop -root` output.
#[cfg(any(test, not(target_os = "windows")))]
fn ids_of<'a>(text: &'a str, key: &str) -> impl Iterator<Item = &'a str> {
    text.lines()
        .find(|line| line.starts_with(key))
        .unwrap_or_default()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|id| id.starts_with("0x"))
}

/// What `xprop` said of each window, kept between looks: asking costs a
/// process a window.
#[cfg(any(test, not(target_os = "windows")))]
#[derive(Debug, Default)]
struct WindowCache {
    /// By window ID: what [`parse_xprop`] read.
    known: BTreeMap<String, (Option<u32>, String, bool)>,
    /// The window that was active at the last look.
    active: Option<String>,
    /// Counts looks, to take the others in turn.
    turn: usize,
}

#[cfg(any(test, not(target_os = "windows")))]
impl WindowCache {
    /// Brings the cache up to date for the windows `ids`, and answers them
    /// in that order. `ask` asks about one window. Asked are: a new window,
    /// the active one and the one active before (where full screen changes),
    /// those in full screen (to see them leave it), and one more in turn, so
    /// a change to any other window (its title, say) is seen a little later.
    fn update(
        &mut self,
        ids: &[&str],
        active: Option<&str>,
        mut ask: impl FnMut(&str) -> Option<(Option<u32>, String, bool)>,
    ) -> Vec<(Option<u32>, String, bool)> {
        self.known.retain(|id, _| ids.contains(&id.as_str()));
        let before = std::mem::replace(&mut self.active, active.map(str::to_owned));
        self.turn = self.turn.wrapping_add(1);
        let next = self.turn.checked_rem(ids.len());
        let mut seen = Vec::new();
        for (at, &id) in ids.iter().enumerate() {
            let fresh = next != Some(at)
                && active != Some(id)
                && before.as_deref() != Some(id)
                && self.known.get(id).is_some_and(|(_, _, full)| !full);
            if !fresh {
                // One that couldn't be asked (just closed) is forgotten.
                match ask(id) {
                    Some(said) => self.known.insert(id.to_owned(), said),
                    None => self.known.remove(id),
                };
            }
            seen.extend(self.known.get(id).cloned());
        }
        seen
    }
}

/// Looks at the programs. Between looks it keeps what it learned of the
/// windows.
#[cfg(not(target_os = "windows"))]
#[derive(Debug, Default)]
pub struct Looker {
    windows: WindowCache,
}

#[cfg(not(target_os = "windows"))]
impl Looker {
    /// Looks once. `windows`: also at the windows, if `xprop` is there.
    ///
    /// # Errors
    /// If `/proc` can't be read.
    pub fn look(&mut self, windows: bool, _screens: &[Area]) -> io::Result<Seen> {
        let mut seen = Seen::default();
        for entry in std::fs::read_dir("/proc")?.flatten() {
            let folder = entry.path();
            let is_process = entry
                .file_name()
                .to_str()
                .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()));
            if is_process {
                seen.names.extend(names_at(&folder));
            }
        }
        if windows {
            seen.windows = windows_now(&mut self.windows);
        } else {
            self.windows = WindowCache::default();
        }
        Ok(seen)
    }

    /// Nothing to look for now: what was learned would go stale.
    pub fn rest(&mut self) {
        self.windows = WindowCache::default();
    }
}

#[cfg(not(target_os = "windows"))]
fn names_at(folder: &std::path::Path) -> Vec<String> {
    let comm = std::fs::read_to_string(folder.join("comm")).unwrap_or_default();
    let cmdline = std::fs::read(folder.join("cmdline")).unwrap_or_default();
    names_of(&comm, &cmdline)
}

#[cfg(not(target_os = "windows"))]
fn windows_now(cache: &mut WindowCache) -> Vec<Window> {
    let xprop = |args: &[&str]| -> Option<String> {
        let output = std::process::Command::new("xprop")
            .args(args)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?;
        Some(String::from_utf8_lossy(&output.stdout).into_owned())
    };
    let Some(root) = xprop(&["-root", "_NET_CLIENT_LIST", "_NET_ACTIVE_WINDOW"]) else {
        static TOLD: std::sync::Once = std::sync::Once::new();
        TOLD.call_once(|| {
            log::warn!("can't see programs' windows or full screen: xprop isn't installed");
        });
        return Vec::new();
    };
    let ids: Vec<&str> = ids_of(&root, "_NET_CLIENT_LIST").take(60).collect();
    let active = ids_of(&root, "_NET_ACTIVE_WINDOW").next();
    let ask = |id: &str| {
        xprop(&["-id", id, "_NET_WM_PID", "_NET_WM_NAME", "_NET_WM_STATE"])
            .map(|text| parse_xprop(&text))
    };
    cache
        .update(&ids, active, ask)
        .into_iter()
        .filter_map(|(pid, title, full)| {
            let folder = std::path::PathBuf::from("/proc").join(pid?.to_string());
            let name = names_at(&folder).into_iter().next()?;
            Some(Window { name, title, full })
        })
        .collect()
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used)] // tests fail loudly by design
mod tests {
    use super::*;

    const SCREENS: [Area; 2] = [
        Area {
            x: 0,
            y: 0,
            w: 2560,
            h: 1600,
        },
        Area {
            x: 2560,
            y: 0,
            w: 1920,
            h: 1080,
        },
    ];

    #[test]
    fn full_screen_is_a_whole_screen_and_not_only_maximized() {
        let at = |x, y, w, h| fills(Area { x, y, w, h }, &SCREENS);
        assert!(at(0, 0, 2560, 1600));
        assert!(at(2560, 0, 1920, 1080), "on the second screen");
        assert!(!at(-11, -11, 2582, 1622), "maximized, no taskbar");
        assert!(!at(-11, -11, 2582, 1550), "maximized");
        assert!(!at(-32000, -32000, 160, 28), "minimized");
        assert!(!fills(SCREENS[0], &[]));
    }

    #[test]
    fn only_what_was_asked_about_is_told() {
        let text = "N\tGame.exe\nN\tsecret.exe\n\
                    W\tGame.exe\t0\t0\t2560\t1600\tThe\tGame\n\
                    W\texplorer.exe\t0\t0\t2560\t1600\t\n\
                    W\tsecret.exe\t10\t10\t300\t300\tDiary\nW\tbroken.exe\tx";
        let seen = parse(text.lines(), &SCREENS);
        assert_eq!(seen.windows.len(), 3);
        assert_eq!(seen.windows[0].title, "The\tGame");
        let mut watch = Watch {
            programs: vec!["game".into(), "other.exe".into()],
            ..Watch::default()
        };
        assert!(!watch.windows());
        assert_eq!(
            report(&watch, &seen),
            json!({"tray": std::process::id(),
                   "running": ["game"], "full_screen": [], "windows": [],
                   "looked_for": ["game", "other.exe"], "looked_full": false})
        );
        watch.full_screen = true;
        assert_eq!(report(&watch, &seen)["full_screen"], json!(["game"]));
        watch.list = true;
        let listed = report(&watch, &seen)["windows"].clone();
        assert_eq!(listed.as_array().unwrap().len(), 2);
        assert_eq!(listed[1], json!({"name": "secret.exe", "title": "Diary"}));
        assert!(Watch::default().is_empty());
    }

    #[test]
    fn an_unchanged_report_is_only_a_keep_alive() {
        let (mut reports, start) = (Reports::default(), Instant::now());
        let at = |s| start + Duration::from_secs(s);
        let report = json!({"running": []});
        assert!(reports.due(&report, start));
        reports.sent(report.clone(), start);
        assert!(!reports.due(&report, at(2)));
        assert!(reports.due(&json!({"running": ["a"]}), at(2)));
        assert!(reports.due(&report, at(6)));
    }

    #[test]
    fn windows_already_seen_are_mostly_not_asked_again() {
        let root = "_NET_CLIENT_LIST(WINDOW): window id # 0x1, 0x2, 0x3, 0x4\n\
                    _NET_ACTIVE_WINDOW(WINDOW): window id # 0x2\n";
        let ids: Vec<&str> = ids_of(root, "_NET_CLIENT_LIST").collect();
        assert_eq!(ids, ["0x1", "0x2", "0x3", "0x4"]);
        assert_eq!(ids_of(root, "_NET_ACTIVE_WINDOW").next(), Some("0x2"));

        let mut cache = WindowCache::default();
        let mut look = |ids: &[&str], active, full: &str| {
            let mut asked = Vec::new();
            let seen = cache.update(ids, active, |id| {
                asked.push(id.to_owned());
                Some((Some(1), id.to_owned(), id == full))
            });
            assert_eq!(seen.len(), ids.len());
            asked
        };
        assert_eq!(look(&ids, Some("0x2"), "0x4"), ids, "all new");
        // The active one, the full one, and 0x3 whose turn it is.
        assert_eq!(look(&ids, Some("0x2"), "0x4"), ["0x2", "0x3", "0x4"]);
        // The one active before is asked once more; 0x4 left full screen.
        assert_eq!(look(&ids, Some("0x1"), ""), ["0x1", "0x2", "0x4"]);
        // Gone windows are dropped; 0x3 is neither active, full nor in turn.
        assert_eq!(look(&["0x1", "0x3"], Some("0x1"), ""), ["0x1"]);
        assert_eq!(cache.known.len(), 2);
    }

    #[test]
    fn linux_names_and_windows_are_read() {
        assert_eq!(
            names_of("Game.exe\n", b"Z:\\games\\Game.exe\0-window\0"),
            ["Game.exe"]
        );
        assert_eq!(
            names_of("GameThread\n", b"/usr/bin/supertux\0"),
            ["supertux", "GameThread"]
        );
        let text = "_NET_WM_PID(CARDINAL) = 4242\n\
                    _NET_WM_NAME(UTF8_STRING) = \"Tux = fun\"\n\
                    _NET_WM_STATE(ATOM) = _NET_WM_STATE_FULLSCREEN, _NET_WM_STATE_FOCUSED\n";
        assert_eq!(parse_xprop(text), (Some(4242), "Tux = fun".into(), true));
    }

    /// By hand: `cargo test looks_at_this_pc -- --ignored --nocapture`.
    #[cfg(target_os = "windows")]
    #[test]
    #[ignore = "looks at the real programs"]
    fn looks_at_this_pc() {
        let mut looker = Looker::default();
        for windows in [false, true, true] {
            let at = std::time::Instant::now();
            let seen = looker.look(windows, &SCREENS).unwrap();
            println!(
                "windows {windows}: {} names, {} windows, {} full in {:?}",
                seen.names.len(),
                seen.windows.len(),
                seen.windows.iter().filter(|w| w.full).count(),
                at.elapsed()
            );
            assert!(seen.names.iter().any(|n| n == "explorer.exe"));
        }
    }
}
