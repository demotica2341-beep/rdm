//! The saved download list, `%APPDATA%\rdm\downloads.json`
//! (`~/.config/rdm/downloads.json` on Linux).
//!
//! Every download started from the command line, the TUI or the browser
//! extension is recorded here
//! with its link, folder and status, so a download interrupted by closing the
//! terminal or shutting down the PC can be found and resumed later, with a new
//! link if the old one expired.
//!
//! Several `rdm` processes can use the list at once. Changes are made under an
//! exclusive lock on `downloads.lock` and written atomically. A process that
//! runs a download also holds a lock on `locks\<id>.lock`. The OS drops that
//! lock when the process ends, even on a crash or power loss, so a download
//! marked "downloading" whose lock is free was interrupted.
//!
//! The list stores full links, which may contain access tokens. It lives in
//! the user's private settings folder, like a browser's download history.

use rdm_core::files;
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

pub mod notify;
pub mod queue;
pub mod rate;
pub mod schedule;
pub mod service;
pub mod sites;
pub mod update;

const VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    Downloading,
    Paused,
    Done,
    Failed,
    /// The server refused the link (HTTP 401/403/410). A new link is needed.
    LinkExpired,
}

/// Which part of rdm started a download.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Source {
    /// `rdm <link>` or the TUI.
    #[default]
    Rdm,
    /// The browser extension, through `rdm-host`.
    Browser,
}

/// Per-download settings, reused on resume.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Options {
    pub connections: Option<usize>,
    pub limit: Option<u32>,
    pub sequential: bool,
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: u64,
    pub url: String,
    pub dir: PathBuf,
    /// Known once the server answered.
    #[serde(default)]
    pub file_name: Option<String>,
    #[serde(default)]
    pub total: Option<u64>,
    pub status: Status,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub options: Options,
    #[serde(default)]
    pub source: Source,
    /// Its place in the queue, while the user wants it running. See
    /// [`queue`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue: Option<i64>,
    /// Last run by the background service.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub service: bool,
    /// Unix seconds.
    pub added: u64,
    pub updated: u64,
}

impl Entry {
    /// A download not in the list yet.
    pub fn new(url: String, dir: PathBuf) -> Self {
        let now = now();
        Self {
            id: 0,
            url,
            dir,
            file_name: None,
            total: None,
            status: Status::Downloading,
            error: None,
            options: Options::default(),
            source: Source::Rdm,
            queue: None,
            service: false,
            added: now,
            updated: now,
        }
    }

    /// The engine request that starts or continues this download.
    /// `connections` is used if the download has no number of its own.
    pub fn request(&self, sites: &sites::Sites, connections: usize) -> rdm_core::Request {
        let mut req = rdm_core::Request::new(self.url.clone(), &self.dir);
        // The saved name, so a new link finds the partial file even if the
        // server names the file differently now.
        req.file_name = self.file_name.clone();
        req.connections = self.options.connections.or(Some(connections));
        // The download's own limit. The default for new downloads was
        // copied into it when it was added, so `/limit 3 off` really is off.
        req.rate_limit = self.options.limit.and_then(std::num::NonZeroU32::new);
        req.sequential = self.options.sequential;
        req.sha256 = self.options.sha256.clone();
        sites.for_url(&self.url).cap(&mut req);
        req
    }

    /// The finished file's path, once the name is known.
    pub fn path(&self) -> Option<PathBuf> {
        self.file_name.as_ref().map(|n| self.dir.join(n))
    }

    /// Bytes on disk according to the resume state, if there is one.
    pub fn saved_bytes(&self) -> Option<u64> {
        self.saved_progress().map(|(b, _)| b)
    }

    /// Bytes on disk according to the resume state, and when that state was
    /// saved (the state file's modification time).
    pub fn saved_progress(&self) -> Option<(u64, SystemTime)> {
        let part = rdm_core::sink::part_path(&self.path()?);
        let sp = rdm_core::state::state_path(&part);
        let state = rdm_core::state::State::load(&sp)?;
        let at = fs::metadata(&sp).and_then(|m| m.modified()).ok()?;
        Some((state.downloaded(), at))
    }
}

/// The speed of a download run by another program, worked out from its
/// saved progress.
///
/// The other program saves about once a second, and the reader looks about
/// once a second, so dividing what changed between two looks by the time
/// between them reads none, one or two saves: zero, the speed, or double
/// it. This uses the saves' own times instead, over a few seconds.
#[derive(Debug, Default, Clone)]
pub struct SavedRate {
    saves: std::collections::VecDeque<(SystemTime, u64)>,
}

impl SavedRate {
    /// How far back the speed looks.
    const WINDOW: std::time::Duration = std::time::Duration::from_secs(4);
    /// No save for this long means the download isn't moving.
    const STALE: std::time::Duration = std::time::Duration::from_secs(5);

    /// Records a save (repeats of the last one are ignored) and returns the
    /// speed in bytes per second as of `now`.
    pub fn update(&mut self, bytes: u64, saved_at: SystemTime, now: SystemTime) -> f64 {
        match self.saves.back() {
            Some(&(t, b)) if t == saved_at && b == bytes => {}
            // Started over, or the clock went back: begin again.
            Some(&(t, b)) if saved_at < t || bytes < b => {
                self.saves.clear();
                self.saves.push_back((saved_at, bytes));
            }
            _ => self.saves.push_back((saved_at, bytes)),
        }
        while self.saves.len() > 2
            && saved_at.duration_since(self.saves[1].0).unwrap_or_default() >= Self::WINDOW
        {
            self.saves.pop_front();
        }
        if now.duration_since(saved_at).unwrap_or_default() >= Self::STALE {
            return 0.0;
        }
        let (t0, b0) = self.saves[0];
        let dt = saved_at.duration_since(t0).unwrap_or_default().as_secs_f64();
        if dt <= 0.0 {
            return 0.0;
        }
        (bytes - b0) as f64 / dt
    }
}

impl Entry {
    pub fn display_name(&self) -> String {
        self.file_name.clone().unwrap_or_else(|| {
            let path = self.url.split(['?', '#']).next().unwrap_or_default();
            path.rsplit('/')
                .find(|s| !s.is_empty())
                .unwrap_or(&self.url)
                .to_owned()
        })
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct List {
    pub version: u32,
    pub next_id: u64,
    pub downloads: Vec<Entry>,
}

impl List {
    pub fn get(&self, id: u64) -> Option<&Entry> {
        self.downloads.iter().find(|e| e.id == id)
    }

    pub fn get_mut(&mut self, id: u64) -> Option<&mut Entry> {
        self.downloads.iter_mut().find(|e| e.id == id)
    }

    pub fn remove(&mut self, id: u64) -> Option<Entry> {
        let i = self.downloads.iter().position(|e| e.id == id)?;
        Some(self.downloads.remove(i))
    }

    /// Adds an entry and returns its new ID.
    pub fn add(&mut self, url: String, dir: PathBuf, file_name: Option<String>, options: Options) -> u64 {
        self.next_id = self
            .next_id
            .max(self.downloads.iter().map(|e| e.id).max().unwrap_or(0))
            + 1;
        self.downloads.push(Entry {
            id: self.next_id,
            file_name,
            options,
            ..Entry::new(url, dir)
        });
        self.next_id
    }

    /// Removes download `id` if it failed before the server named the file:
    /// nothing was saved, so the entry would only clutter the list. Returns
    /// whether it was removed.
    pub fn drop_if_never_started(&mut self, id: u64) -> bool {
        let never = self
            .get(id)
            .is_some_and(|e| e.status == Status::Failed && e.file_name.is_none());
        if never {
            self.remove(id);
        }
        never
    }

    /// An unfinished download of `url` into `dir`.
    pub fn find_unfinished(&self, url: &str, dir: &Path, name: Option<&str>) -> Option<u64> {
        self.downloads
            .iter()
            .filter(|e| e.status != Status::Done && e.dir == dir)
            .find(|e| e.url == url || (name.is_some() && e.file_name.as_deref() == name))
            .map(|e| e.id)
    }
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Handle to the saved list.
#[derive(Debug, Clone)]
pub struct Library {
    dir: PathBuf,
    /// Told when a download run by this process ends.
    notifier: Option<notify::Notifier>,
    /// This process is the background service.
    service: bool,
}

impl Library {
    /// The list in the user's settings folder, or `RDM_HOME` if set.
    pub fn open() -> Result<Self> {
        let dir = match std::env::var_os("RDM_HOME") {
            Some(d) => PathBuf::from(d),
            None => dirs::config_dir()
                .context("no settings folder for this user")?
                .join("rdm"),
        };
        // Tests that run the real programs turn notifications off this way.
        let quiet = std::env::var_os("RDM_NO_NOTIFY").is_some();
        Ok(Self {
            notifier: (!quiet).then(notify::system),
            ..Self::at(dir)?
        })
    }

    /// The same list, with notifications going to `n`.
    pub fn with_notifier(self, n: notify::Notifier) -> Self {
        Self {
            notifier: Some(n),
            ..self
        }
    }

    /// The same list, as used by the background service: downloads it runs
    /// are marked as the service's.
    pub fn as_service(self) -> Self {
        Self {
            service: true,
            ..self
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Writes a settings file in one step, so readers never see half of it.
    fn write_json(&self, name: &str, value: &impl Serialize) -> Result<()> {
        let tmp = self.dir.join(format!("{name}.{}.tmp", std::process::id()));
        files::replace(&self.dir.join(name), &tmp, &serde_json::to_vec_pretty(value)?)
            .with_context(|| format!("writing {name}"))
    }

    pub fn at(dir: PathBuf) -> Result<Self> {
        fs::create_dir_all(dir.join("locks")).with_context(|| format!("cannot create {}", dir.display()))?;
        Ok(Self {
            dir,
            notifier: None,
            service: false,
        })
    }

    pub fn file(&self) -> PathBuf {
        self.dir.join("downloads.json")
    }

    fn guard(&self) -> Result<File> {
        let f = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.dir.join("downloads.lock"))?;
        f.lock()?;
        Ok(f)
    }

    fn read(&self) -> Result<List> {
        Ok(List {
            version: VERSION,
            ..self.read_json("downloads.json")?
        })
    }

    /// A saved file, or its default if there is none yet. A damaged one is
    /// kept aside for inspection instead of being lost on the next write.
    /// One that can't be read right now is an error: saving over it would
    /// lose what it holds.
    fn read_json<T: Default + serde::de::DeserializeOwned>(&self, name: &str) -> Result<T> {
        let path = self.dir.join(name);
        let Some(bytes) = files::read(&path).with_context(|| format!("reading {}", path.display()))? else {
            return Ok(T::default());
        };
        Ok(serde_json::from_slice(&bytes).unwrap_or_else(|_| {
            let _ = fs::rename(&path, self.dir.join(format!("{name}.bad")));
            T::default()
        }))
    }

    /// A snapshot of the list.
    pub fn load(&self) -> Result<List> {
        let _g = self.guard()?;
        self.read()
    }

    /// Reads, changes and saves the list under the lock.
    pub fn update<T>(&self, f: impl FnOnce(&mut List) -> T) -> Result<T> {
        let _g = self.guard()?;
        let mut list = self.read()?;
        let out = f(&mut list);
        let tmp = self.dir.join("downloads.json.tmp");
        files::replace(&self.file(), &tmp, &serde_json::to_vec_pretty(&list)?)
            .context("writing downloads.json")?;
        Ok(out)
    }

    /// Marks download `id` as run by this process. `None` if another process
    /// is running it.
    pub fn claim(&self, id: u64) -> Result<Option<Claim>> {
        let f = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.dir.join("locks").join(format!("{id}.lock")))?;
        match f.try_lock() {
            Ok(()) => Ok(Some(Claim(f))),
            Err(fs::TryLockError::WouldBlock) => Ok(None),
            Err(fs::TryLockError::Error(e)) => Err(e.into()),
        }
    }

    /// Whether some process (this one included) is running download `id`.
    pub fn is_running(&self, id: u64) -> bool {
        matches!(self.claim(id), Ok(None))
    }

    /// The status to show: "downloading" with nobody running it means the
    /// process was closed or the PC shut down.
    pub fn effective(&self, e: &Entry) -> Status {
        if e.status == Status::Downloading && !self.is_running(e.id) {
            Status::Paused
        } else {
            e.status
        }
    }

    /// Downloads in the queue that nobody is running, first to last.
    pub fn waiting(&self, list: &List) -> Vec<u64> {
        list.queued()
            .into_iter()
            .filter(|&id| !self.is_running(id))
            .collect()
    }

    pub fn forget_lock(&self, id: u64) {
        let _ = fs::remove_file(self.dir.join("locks").join(format!("{id}.lock")));
    }

    /// Marks the download manager (TUI) as open in this process. `None` if
    /// another one is open. The OS releases it when the process ends.
    pub fn claim_tui(&self) -> Result<Option<Claim>> {
        self.claim_file("tui.lock")
    }

    fn claim_file(&self, name: &str) -> Result<Option<Claim>> {
        let f = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.dir.join(name))?;
        match f.try_lock() {
            Ok(()) => Ok(Some(Claim(f))),
            Err(fs::TryLockError::WouldBlock) => Ok(None),
            Err(fs::TryLockError::Error(e)) => Err(e.into()),
        }
    }

    /// Whether a download manager window is open.
    pub fn tui_open(&self) -> bool {
        matches!(self.claim_tui(), Ok(None))
    }
}

/// Settings the manager remembers between sessions.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Prefs {
    /// Folder new downloads are saved into.
    pub dir: Option<PathBuf>,
    /// Speed limit for new downloads, bytes per second.
    pub limit: Option<u32>,
    /// Connections for new downloads.
    pub connections: Option<usize>,
    /// Downloads the manager runs at once; the rest wait. 0 is no limit.
    pub max_active: Option<usize>,
    /// Offer download links copied to the clipboard.
    pub clipboard: Option<bool>,
    /// Look for a newer rdm when the manager starts.
    pub updates: Option<bool>,
    /// When that was last done (Unix seconds), to do it once a day.
    pub update_checked: Option<u64>,
    /// Install a newer rdm found by that look, without asking. Off unless
    /// turned on (`/update auto on`).
    pub auto_update: Option<bool>,
    /// A newer version found by the last look, for the browser popup.
    pub update_available: Option<String>,
    /// Desktop notifications when a download ends (on unless `false`).
    pub notify: Option<bool>,
    /// Run downloads in the background service.
    pub service: Option<bool>,
    /// When downloads may run, and how fast.
    pub schedule: Vec<schedule::Rule>,
}

/// A request to the process that is running a download, from another rdm
/// process. The manager uses these for downloads the browser host runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub enum Control {
    Pause {
        id: u64,
    },
    /// Start a download the receiver stopped earlier and still remembers
    /// (with the browser's cookies, which are never written to disk).
    Resume {
        id: u64,
    },
    Cancel {
        id: u64,
    },
    SetLimit {
        id: u64,
        limit: Option<u32>,
    },
    /// Continue with a new link (background service only).
    Relink {
        id: u64,
        url: String,
    },
    /// Pause everything, saving progress, and end the background service.
    StopService,
}

impl Control {
    /// The ID [`Control::StopService`] is addressed to; no download has it.
    pub const SERVICE: u64 = 0;

    pub fn id(&self) -> u64 {
        match self {
            Self::Pause { id }
            | Self::Resume { id }
            | Self::Cancel { id }
            | Self::SetLimit { id, .. }
            | Self::Relink { id, .. } => *id,
            Self::StopService => Self::SERVICE,
        }
    }
}

/// Requests older than this are dropped unread: a request nobody picked up
/// (no host was running) must not take effect minutes later.
const CONTROL_TTL: std::time::Duration = std::time::Duration::from_secs(10);

impl Library {
    fn control_dir(&self) -> PathBuf {
        self.dir.join("control")
    }

    /// Leaves a request for whichever process runs that download. Returns
    /// the request's file, so the sender can withdraw it.
    ///
    /// Requests are small files in the user's private settings folder,
    /// which the receiver checks about twice a second. That needs no
    /// socket or pipe to secure: the folder's own permissions decide who
    /// may write one.
    pub fn send_control(&self, c: &Control) -> Result<PathBuf> {
        let dir = self.control_dir();
        fs::create_dir_all(&dir)?;
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = dir.join(format!("{stamp:020}-{}.json", std::process::id()));
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, serde_json::to_vec(c)?)?;
        fs::rename(&tmp, &path)?;
        Ok(path)
    }

    /// Takes the pending requests for downloads `mine` says this process
    /// runs or remembers, oldest first. Others are left for their owner;
    /// stale ones are deleted.
    pub fn take_controls(&self, mine: impl Fn(u64) -> bool) -> Vec<Control> {
        let Ok(rd) = fs::read_dir(self.control_dir()) else {
            return Vec::new();
        };
        let mut files: Vec<PathBuf> = rd
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .collect();
        files.sort();
        let mut out = Vec::new();
        for f in files {
            let stale = fs::metadata(&f)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_none_or(|age| age > CONTROL_TTL);
            if stale {
                let _ = fs::remove_file(&f);
                continue;
            }
            let Some(c) = fs::read(&f)
                .ok()
                .and_then(|b| serde_json::from_slice::<Control>(&b).ok())
            else {
                let _ = fs::remove_file(&f);
                continue;
            };
            // Removing the file is what claims the request: if another
            // process got there first, it is theirs.
            if mine(c.id()) && fs::remove_file(&f).is_ok() {
                out.push(c);
            }
        }
        out
    }
}

impl Library {
    pub fn prefs(&self) -> Prefs {
        files::read(&self.dir.join("prefs.json"))
            .ok()
            .flatten()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save_prefs(&self, prefs: &Prefs) -> Result<()> {
        self.write_json("prefs.json", prefs)
    }

    /// Changes saved settings, starting from what is saved now, and returns
    /// them. The manager, the service and the browser's host all do this,
    /// so it holds the lock.
    pub fn update_prefs(&self, f: impl FnOnce(&mut Prefs)) -> Result<Prefs> {
        let _g = self.guard()?;
        let mut prefs = self.read_json("prefs.json")?;
        f(&mut prefs);
        self.save_prefs(&prefs)?;
        Ok(prefs)
    }

    /// Marks a waiting download as failed: it couldn't even be started.
    pub fn fail(&self, id: u64, why: &str) -> Result<()> {
        let name = self.update(|l| {
            l.get_mut(id).map(|e| {
                e.queue = None;
                e.status = Status::Failed;
                e.error = Some(why.to_owned());
                e.updated = now();
                e.display_name()
            })
        })?;
        if let Some(name) = name {
            self.tell(&name, &Err(std::io::Error::other(why).into()));
        }
        Ok(())
    }

    /// The desktop notification for how a download ended.
    fn tell(&self, name: &str, result: &rdm_core::Result<PathBuf>) {
        if let Some(n) = &self.notifier
            && self.prefs().notify != Some(false)
            && let Some(note) = notify::note(name, result)
        {
            (n.0)(note);
        }
    }
}

/// Held while this process runs a download. Dropping it releases the lock.
#[derive(Debug)]
pub struct Claim(#[allow(dead_code)] File);

/// Another process is already running this download.
#[derive(Debug)]
pub struct Busy;

impl std::fmt::Display for Busy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("this download is already running in another rdm window")
    }
}

impl std::error::Error for Busy {}

/// Records one run of one download in the list.
#[derive(Debug)]
pub struct Tracker {
    lib: Library,
    pub id: u64,
    _claim: Claim,
}

impl Tracker {
    /// Finds the unfinished entry for this download, or adds one, and claims
    /// it. Fails with [`Busy`] if another process is running it.
    pub fn begin(lib: &Library, url: &str, dir: &Path, name: Option<&str>, options: Options) -> Result<Self> {
        Self::begin_from(lib, Source::Rdm, url, dir, name, options)
    }

    /// Like [`Tracker::begin`], recording where the download came from.
    pub fn begin_from(
        lib: &Library,
        source: Source,
        url: &str,
        dir: &Path,
        name: Option<&str>,
        options: Options,
    ) -> Result<Self> {
        let id = lib.update(|l| {
            let id = match l.find_unfinished(url, dir, name) {
                Some(id) => id,
                None => l.add(
                    url.to_owned(),
                    dir.to_owned(),
                    name.map(str::to_owned),
                    options.clone(),
                ),
            };
            if let Some(e) = l.get_mut(id) {
                e.source = source;
            }
            id
        })?;
        Self::resume(lib, id, Some(url), options)
    }

    /// Claims entry `id` to run it, optionally with a new link.
    pub fn resume(lib: &Library, id: u64, url: Option<&str>, options: Options) -> Result<Self> {
        let claim = lib.claim(id)?.ok_or(Busy)?;
        lib.update(|l| {
            if let Some(e) = l.get_mut(id) {
                if let Some(u) = url {
                    e.url = u.to_owned();
                }
                e.options = options;
                e.status = Status::Downloading;
                e.error = None;
                e.service = lib.service;
                e.updated = now();
            }
        })?;
        Ok(Self {
            lib: lib.clone(),
            id,
            _claim: claim,
        })
    }

    /// The server answered: record the file name and size. If an older
    /// entry describes the same file (started from an earlier, now expired
    /// link), it is merged into this one. Fails with [`Busy`] if that older
    /// entry is running in another process.
    pub fn started(&self, file_name: &str, total: Option<u64>) -> Result<()> {
        let lib = &self.lib;
        lib.update(|l| {
            let me = l.get(self.id)?;
            let dir = me.dir.clone();
            let twins: Vec<u64> = l
                .downloads
                .iter()
                .filter(|e| {
                    e.id != self.id
                        && e.status != Status::Done
                        && e.dir == dir
                        && e.file_name.as_deref() == Some(file_name)
                })
                .map(|e| e.id)
                .collect();
            if twins.iter().any(|&t| lib.is_running(t)) {
                return Some(Err(Busy));
            }
            let added = twins.iter().filter_map(|&t| l.remove(t)).map(|e| e.added).min();
            let e = l.get_mut(self.id)?;
            e.file_name = Some(file_name.to_owned());
            e.total = total;
            if let Some(a) = added {
                e.added = e.added.min(a);
            }
            e.updated = now();
            Some(Ok(twins))
        })?
        .unwrap_or(Ok(Vec::new()))
        .map(|twins| twins.into_iter().for_each(|t| lib.forget_lock(t)))
        .map_err(Into::into)
    }

    /// Records how the run ended, and tells the user if it ended by itself.
    /// The download loses its place in the queue.
    pub fn finish(self, result: &rdm_core::Result<PathBuf>) {
        self.end(result, false);
    }

    /// Like [`Tracker::finish`] for a download stopped only because this
    /// program is closing or the schedule says so: it keeps its place in
    /// the queue, to carry on later.
    pub fn finish_for_now(self, result: &rdm_core::Result<PathBuf>) {
        self.end(result, true);
    }

    fn end(self, result: &rdm_core::Result<PathBuf>, keep_place: bool) {
        let (status, error) = match result {
            Ok(_) => (Status::Done, None),
            Err(rdm_core::Error::Paused) => (Status::Paused, None),
            Err(rdm_core::Error::Cancelled) => {
                let _ = self.lib.update(|l| l.remove(self.id));
                self.lib.forget_lock(self.id);
                return;
            }
            Err(rdm_core::Error::LinkExpired(_)) => (Status::LinkExpired, Some(result_text(result))),
            Err(_) => (Status::Failed, Some(result_text(result))),
        };
        let name = self.lib.update(|l| {
            l.get_mut(self.id).map(|e| {
                if let Ok(p) = result
                    && let Some(n) = p.file_name()
                {
                    e.file_name = Some(n.to_string_lossy().into_owned());
                }
                if !(keep_place && status == Status::Paused) {
                    e.queue = None;
                }
                e.status = status;
                e.error = error;
                e.updated = now();
                e.display_name()
            })
        });
        if let Ok(Some(name)) = name {
            self.lib.tell(&name, result);
        }
    }
}

fn result_text(r: &rdm_core::Result<PathBuf>) -> String {
    match r {
        Ok(p) => p.display().to_string(),
        Err(e) => e.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_rate_is_steady_however_the_looks_fall() {
        use std::time::Duration;
        // A download at 2 MiB/s saved every 1.0 to 1.5 s, looked at every
        // 0.9 s: the old way read 0, 2 or 4 MiB/s.
        let t0 = UNIX_EPOCH + Duration::from_secs(1_000_000);
        let saves: Vec<f64> = (0..30)
            .map(|i| i as f64 * 1.25 + if i % 2 == 0 { 0.0 } else { 0.25 })
            .collect();
        let mut r = SavedRate::default();
        for look in 1..40 {
            let now = look as f64 * 0.9;
            let Some(&last) = saves.iter().rev().find(|&&s| s <= now) else {
                continue;
            };
            let bytes = (last * 2.0 * 1048576.0) as u64;
            let v = r.update(
                bytes,
                t0 + Duration::from_secs_f64(last),
                t0 + Duration::from_secs_f64(now),
            );
            if now > 5.0 {
                let mib = v / 1048576.0;
                assert!((1.95..=2.05).contains(&mib), "look at {now:.1}s: {mib:.2} MiB/s");
            }
        }
        // No new save for a while: it is not moving.
        let v = r.update(
            70 << 20,
            t0 + Duration::from_secs(35),
            t0 + Duration::from_secs(45),
        );
        assert_eq!(v, 0.0);
    }

    fn lib() -> (tempfile::TempDir, Library) {
        let d = tempfile::tempdir().unwrap();
        let l = Library::at(d.path().to_owned()).unwrap();
        (d, l)
    }

    #[test]
    fn same_link_reuses_its_entry() {
        let (_d, lib) = lib();
        let dir = Path::new("D:/dl");
        let a = Tracker::begin(&lib, "https://x/f?t=1", dir, None, Options::default()).unwrap();
        let id = a.id;
        a.finish(&Err(rdm_core::Error::Paused));
        let b = Tracker::begin(&lib, "https://x/f?t=1", dir, None, Options::default()).unwrap();
        assert_eq!(b.id, id);
        assert_eq!(lib.load().unwrap().downloads.len(), 1);
    }

    #[test]
    fn a_running_download_cannot_be_claimed_twice() {
        let (_d, lib) = lib();
        let dir = Path::new("D:/dl");
        let a = Tracker::begin(&lib, "https://x/f", dir, None, Options::default()).unwrap();
        assert!(lib.is_running(a.id));
        let e = Tracker::begin(&lib, "https://x/f", dir, None, Options::default()).unwrap_err();
        assert!(e.downcast_ref::<Busy>().is_some());
        drop(a);
        assert!(!lib.is_running(1));
    }

    #[test]
    fn interrupted_download_shows_as_paused() {
        let (_d, lib) = lib();
        let t = Tracker::begin(&lib, "https://x/f", Path::new("D:/dl"), None, Options::default()).unwrap();
        let entry = lib.load().unwrap().downloads[0].clone();
        assert_eq!(lib.effective(&entry), Status::Downloading);
        // The process dies without recording anything.
        drop(t);
        assert_eq!(lib.effective(&entry), Status::Paused);
    }

    #[test]
    fn a_new_link_to_the_same_file_merges_the_old_entry() {
        let (_d, lib) = lib();
        let dir = Path::new("D:/dl");
        let old = Tracker::begin(&lib, "https://x/f?t=old", dir, None, Options::default()).unwrap();
        old.started("game.rar", Some(100)).unwrap();
        old.finish(&Err(rdm_core::Error::LinkExpired(403)));
        assert_eq!(lib.load().unwrap().downloads[0].status, Status::LinkExpired);

        let new = Tracker::begin(&lib, "https://x/f?t=new", dir, None, Options::default()).unwrap();
        new.started("game.rar", Some(100)).unwrap();
        let list = lib.load().unwrap();
        assert_eq!(list.downloads.len(), 1);
        assert_eq!(list.downloads[0].url, "https://x/f?t=new");
        assert_eq!(list.downloads[0].id, new.id);
    }

    #[test]
    fn failures_before_the_server_answered_can_be_dropped() {
        let (_d, lib) = lib();
        let dir = Path::new("D:/dl");
        let typo = Tracker::begin(&lib, "https://x/nope", dir, None, Options::default()).unwrap();
        let typo_id = typo.id;
        typo.finish(&Err(rdm_core::Error::NotFound(404)));
        let started = Tracker::begin(&lib, "https://x/big", dir, None, Options::default()).unwrap();
        let started_id = started.id;
        started.started("big.iso", Some(10)).unwrap();
        started.finish(&Err(rdm_core::Error::Stalled(std::time::Duration::from_secs(1))));
        let expired = Tracker::begin(&lib, "https://x/old", dir, None, Options::default()).unwrap();
        let expired_id = expired.id;
        expired.finish(&Err(rdm_core::Error::LinkExpired(403)));
        lib.update(|l| {
            assert!(l.drop_if_never_started(typo_id));
            // Has partial data: kept so it can be resumed.
            assert!(!l.drop_if_never_started(started_id));
            // Needs a new link: kept.
            assert!(!l.drop_if_never_started(expired_id));
        })
        .unwrap();
        assert_eq!(lib.load().unwrap().downloads.len(), 2);
    }

    #[test]
    fn control_requests_reach_only_their_owner_and_expire() {
        let (_d, lib) = lib();
        lib.send_control(&Control::Pause { id: 1 }).unwrap();
        lib.send_control(&Control::SetLimit {
            id: 2,
            limit: Some(1 << 20),
        })
        .unwrap();
        // A process that runs only #2 takes only that request.
        assert_eq!(
            lib.take_controls(|id| id == 2),
            vec![Control::SetLimit {
                id: 2,
                limit: Some(1 << 20)
            }]
        );
        // #1's is still there for its owner, once.
        assert_eq!(lib.take_controls(|id| id == 1), vec![Control::Pause { id: 1 }]);
        assert!(lib.take_controls(|_| true).is_empty());

        // The sender can withdraw a request nobody took.
        let f = lib.send_control(&Control::Resume { id: 3 }).unwrap();
        fs::remove_file(f).unwrap();
        assert!(lib.take_controls(|_| true).is_empty());

        // A request nobody picked up in time is dropped, not run late.
        let f = lib.send_control(&Control::Cancel { id: 4 }).unwrap();
        let old = SystemTime::now() - std::time::Duration::from_secs(60);
        File::options()
            .write(true)
            .open(&f)
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert!(lib.take_controls(|_| true).is_empty());
        assert!(!f.exists());
    }

    /// The list or the settings can't be read, as when another program has
    /// them open. (A folder in their place does the same on every system.)
    #[test]
    fn unreadable_files_are_not_taken_for_empty_ones() {
        let (d, lib) = lib();
        fs::create_dir(lib.file()).unwrap();
        fs::create_dir(d.path().join("prefs.json")).unwrap();
        assert!(lib.load().is_err());
        assert!(lib.update(|l| l.downloads.clear()).is_err());
        assert!(lib.update_prefs(|p| p.notify = Some(false)).is_err());
        assert!(lib.file().is_dir() && d.path().join("prefs.json").is_dir());
    }

    #[test]
    fn damaged_settings_are_kept_aside_and_changes_keep_the_rest() {
        let (d, lib) = lib();
        fs::write(d.path().join("prefs.json"), b"{ nope").unwrap();
        lib.update_prefs(|p| p.max_active = Some(7)).unwrap();
        assert!(d.path().join("prefs.json.bad").exists());
        let p = lib.update_prefs(|p| p.notify = Some(false)).unwrap();
        assert_eq!((p.max_active, p.notify), (Some(7), Some(false)));
        assert_eq!(lib.prefs().max_active, Some(7));
    }

    #[test]
    fn damaged_list_is_kept_aside() {
        let (d, lib) = lib();
        fs::write(lib.file(), b"{ nope").unwrap();
        assert!(lib.load().unwrap().downloads.is_empty());
        assert!(d.path().join("downloads.json.bad").exists());
    }

    #[test]
    fn a_run_keeps_its_place_only_when_stopped_for_now() {
        use std::sync::{Arc, Mutex};
        let d = tempfile::tempdir().unwrap();
        let heard: Arc<Mutex<Vec<String>>> = Arc::default();
        let h = heard.clone();
        let lib = Library::at(d.path().into())
            .unwrap()
            .with_notifier(notify::Notifier(Arc::new(move |n| {
                h.lock().unwrap().push(n.title)
            })));
        let id = lib
            .update(|l| {
                let id = l.add("https://h/a.bin".into(), "d".into(), None, Options::default());
                l.enqueue(id);
                id
            })
            .unwrap();
        let run = |lib: &Library| Tracker::resume(lib, id, None, Options::default()).unwrap();
        let get = || lib.load().unwrap().get(id).unwrap().clone();

        run(&lib.clone().as_service()).finish_for_now(&Err(rdm_core::Error::Paused));
        assert!(get().queue.is_some() && get().service);
        run(&lib).finish(&Err(rdm_core::Error::Paused));
        assert!(get().queue.is_none() && !get().service);
        assert!(heard.lock().unwrap().is_empty());

        // Failing ends its turn, even while closing, and is announced.
        lib.update(|l| l.enqueue(id)).unwrap();
        run(&lib).finish_for_now(&Err(rdm_core::Error::Internal("x".into())));
        assert_eq!(get().queue, None);
        assert_eq!(*heard.lock().unwrap(), ["Download failed"]);

        let prefs = Prefs {
            notify: Some(false),
            ..Prefs::default()
        };
        lib.save_prefs(&prefs).unwrap();
        run(&lib).finish(&Ok("d/a.bin".into()));
        assert_eq!(heard.lock().unwrap().len(), 1, "announced with notifications off");
    }
}
