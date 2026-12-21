//! The manager as a client of the background service, desktop
//! notifications, and settings for one site.
//!
//! When the service runs, this window only puts downloads in the queue and
//! leaves requests; the service does the rest and this window follows it.

use std::path::PathBuf;

use super::{App, Msg};
use crate::human;
use crate::library::Status;
use crate::library::service::autostart;
use crate::library::sites::{self, Site};

/// A download the service had when last looked.
pub(super) struct Followed {
    name: String,
    running: bool,
}

impl App {
    /// Whether new downloads go to the background service. A window opened
    /// with `--allow-private` keeps its own: that permission was given to
    /// it alone.
    pub(super) fn uses_service(&self) -> bool {
        (self.service || self.service_starting) && !self.allow_private
    }

    /// Opening the manager starts the service if the user has it on.
    pub(super) fn wake_service(&mut self) {
        if self.lib.prefs().service == Some(true) && !self.service {
            self.start_service();
        }
    }

    fn start_service(&mut self) {
        self.service_starting = true;
        let (lib, tx) = (self.lib.clone(), self.tx.clone());
        std::thread::spawn(move || {
            let r = std::env::current_exe()
                .map_err(Into::into)
                .and_then(|exe| crate::daemon::turn_on(&lib, &exe));
            let _ = tx.send(Msg::Service(r.map_err(|e| format!("{e:#}"))));
        });
    }

    pub(super) fn on_service(&mut self, r: Result<(), String>) {
        self.service_starting = false;
        self.reload();
        match r {
            Ok(()) => self.ok(
                "The background service is running",
                &["Downloads go on when you close rdm and the browser. /service off ends it.".into()],
            ),
            Err(e) => {
                self.error(format!("Couldn't start the background service: {e}"), &[]);
                self.start_queued();
            }
        }
    }

    /// `/service [on|off|login on|login off]`.
    pub(super) fn set_service(&mut self, change: ServiceChange) -> Result<(), String> {
        match change {
            ServiceChange::Show => {
                let login = if autostart::is_on() {
                    "It starts when you log in. /service login off changes that."
                } else {
                    "It doesn't start when you log in. /service login on changes that."
                };
                if self.service {
                    self.info(
                        "The background service is running",
                        &[login.into(), "/service off ends it.".into()],
                    );
                } else {
                    self.info(
                        "The background service is off: downloads stop when rdm closes",
                        &["/service on starts it.".into(), login.into()],
                    );
                }
            }
            ServiceChange::On if self.service => self.info("The background service is already running", &[]),
            ServiceChange::On => {
                self.info("Starting the background service…", &[]);
                self.start_service();
            }
            ServiceChange::Off => {
                crate::daemon::turn_off(&self.lib).map_err(|e| format!("{e:#}"))?;
                self.info(
                    "Ending the background service",
                    &["Its downloads go on in this window.".into()],
                );
            }
            ServiceChange::Login(on) => {
                let exe = std::env::current_exe().map_err(|e| format!("finding this program: {e}"))?;
                autostart::set(on.then_some(exe.as_path())).map_err(|e| format!("{e:#}"))?;
                self.ok(
                    if on {
                        "The background service starts when you log in"
                    } else {
                        "The background service doesn't start when you log in"
                    },
                    &[],
                );
            }
        }
        Ok(())
    }

    /// Says what became of the service's downloads since the last look,
    /// like this window does for its own.
    pub(super) fn follow_service(&mut self) {
        let mut now = std::collections::HashMap::new();
        for i in &self.items {
            let id = i.entry.id;
            let running = self.in_service(id);
            if running || (self.service && self.is_queued(id)) {
                let name = i.entry.display_name();
                now.insert(id, Followed { name, running });
            }
        }
        let before = std::mem::replace(&mut self.followed, now);
        if self.quitting.is_some() {
            return;
        }
        let mut begun: Vec<u64> = self
            .followed
            .iter()
            .filter(|(id, f)| f.running && before.get(id).is_some_and(|b| !b.running))
            .map(|(id, _)| *id)
            .collect();
        begun.sort_unstable();
        for id in begun {
            if let Some(i) = self.item(id) {
                let (name, dir) = (i.entry.display_name(), i.entry.dir.clone());
                self.info(
                    format!("#{id} Downloading {name}"),
                    &[format!("into {}", dir.display())],
                );
            }
        }
        let mut ended: Vec<(u64, Followed)> = before
            .into_iter()
            .filter(|(id, _)| !self.followed.contains_key(id) && !self.running.contains_key(id))
            .collect();
        ended.sort_unstable_by_key(|(id, _)| *id);
        for (id, was) in ended {
            let Some(i) = self.item(id) else {
                if was.running {
                    self.ok(format!("Deleted #{id} {} and its partial file", was.name), &[]);
                }
                continue;
            };
            let name = i.entry.display_name();
            let error = i.entry.error.clone().unwrap_or_default();
            match i.status {
                Status::Done => {
                    let size = i.entry.total.map(|t| human(t as f64)).unwrap_or_default();
                    let path = i
                        .entry
                        .path()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default();
                    self.ok(format!("#{id} Finished {name} ({size})"), &[path]);
                }
                Status::Failed => self.error(
                    format!("#{id} {name}: {error}"),
                    &[format!("/resume {id} to try again")],
                ),
                Status::LinkExpired => self.error(
                    format!("#{id} {name}: {error}"),
                    &[
                        "The link has probably expired. Your progress is kept.".into(),
                        format!("Get a new link from the website, then: /link {id} <new link>"),
                    ],
                ),
                Status::Paused if was.running => self.info(
                    format!("#{id} Paused {name}"),
                    &[format!("/resume {id} to continue")],
                ),
                _ => {}
            }
        }
    }

    pub(super) fn set_notify(&mut self, on: Option<bool>) {
        if let Some(on) = on {
            self.change_prefs(|p| p.notify = Some(on));
        }
        if self.lib.prefs().notify != Some(false) {
            self.info(
                "A desktop notification tells you when a download ends",
                &["/notify off turns them off.".into()],
            );
        } else {
            self.info("No desktop notifications", &["/notify on turns them on.".into()]);
        }
    }

    /// `/site`, `/site example.com`, `/site example.com limit 2M`.
    pub(super) fn set_site(&mut self, change: SiteChange) -> Result<(), String> {
        let mut all = self
            .lib
            .load_sites()
            .map_err(|e| format!("Can't read the site settings: {e:#}"))?;
        let Some((domain, set)) = change else {
            if all.0.is_empty() {
                self.info(
                    "No settings for single sites",
                    &["/site example.com connections 2, or limit 2M, or dir D:\\Folder".into()],
                );
            } else {
                let lines: Vec<String> = all
                    .0
                    .iter()
                    .map(|(d, s)| format!("{d}: {}", describe(s)))
                    .collect();
                self.info("Settings for single sites", &lines);
            }
            return Ok(());
        };
        if let Some(set) = set {
            let site = all.0.entry(domain.clone()).or_default();
            match set {
                SiteSet::Connections(n) => site.connections = n,
                SiteSet::Limit(l) => site.limit = l,
                SiteSet::Dir(d) => {
                    site.dir = d
                        .map(|d| {
                            std::fs::create_dir_all(&d)
                                .map_err(|e| format!("Can't use folder {}: {e}", d.display()))?;
                            Ok::<_, String>(std::path::absolute(&d).unwrap_or(d))
                        })
                        .transpose()?;
                }
                SiteSet::Off => *site = Site::default(),
            }
            all.0.retain(|_, s| !s.is_empty());
            self.lib
                .save_sites(&all)
                .map_err(|e| format!("Can't save the site settings: {e:#}"))?;
        }
        let site = all.for_url(&domain);
        self.ok(
            format!("{domain}: {}", describe(&site)),
            &["For downloads from there started from now on.".into()],
        );
        Ok(())
    }
}

fn describe(s: &Site) -> String {
    let mut parts = Vec::new();
    if let Some(n) = s.connections {
        parts.push(format!("at most {n} connections"));
    }
    if let Some(l) = s.limit {
        parts.push(format!("{}/s each", human(l as f64)));
    }
    if let Some(d) = &s.dir {
        parts.push(format!("into {}", d.display()));
    }
    if parts.is_empty() {
        return "no settings of its own".into();
    }
    parts.join(", ")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceChange {
    Show,
    On,
    Off,
    Login(bool),
}

impl ServiceChange {
    pub fn parse(s: &str) -> Option<Self> {
        let words: Vec<String> = s.split_whitespace().map(str::to_ascii_lowercase).collect();
        Some(
            match words.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
                [] => Self::Show,
                ["on" | "start"] => Self::On,
                ["off" | "stop"] => Self::Off,
                ["login", "on"] => Self::Login(true),
                ["login", "off"] => Self::Login(false),
                _ => return None,
            },
        )
    }
}

/// The domain, and what to set for it; `None` lists all.
pub type SiteChange = Option<(String, Option<SiteSet>)>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SiteSet {
    Connections(Option<usize>),
    Limit(Option<u32>),
    Dir(Option<PathBuf>),
    Off,
}

pub fn parse_site(s: &str) -> Result<SiteChange, String> {
    let word = |s: &str| -> (String, String) {
        let (a, b) = s.split_once(char::is_whitespace).unwrap_or((s, ""));
        (a.to_owned(), b.trim().to_owned())
    };
    let (site, rest) = word(s);
    if site.is_empty() {
        return Ok(None);
    }
    let domain = sites::domain(&site).ok_or_else(|| format!("`{site}` isn't a site, like example.com"))?;
    let (what, value) = word(&rest);
    let off = matches!(value.to_ascii_lowercase().as_str(), "off" | "none");
    let set = match what.to_ascii_lowercase().as_str() {
        "" => None,
        "off" | "remove" => Some(SiteSet::Off),
        _ if value.is_empty() => {
            return Err("Usage: /site example.com connections|limit|dir <value|off>".into());
        }
        "connections" | "conn" => Some(SiteSet::Connections(if off {
            None
        } else {
            let n = value.parse().ok().filter(|n| (1..=64).contains(n));
            Some(n.ok_or("Connections must be a number from 1 to 64")?)
        })),
        "limit" | "speed" => Some(SiteSet::Limit(if off {
            None
        } else {
            Some(crate::parse_rate(&value)?.get())
        })),
        "dir" | "folder" => Some(SiteSet::Dir((!off).then(|| value.trim_matches('"').into()))),
        w => {
            return Err(format!(
                "`{w}` isn't a site setting. Use connections, limit, dir or off"
            ));
        }
    };
    Ok(Some((domain, set)))
}
