//! Settings for one site, by domain, in `sites.json`:
//!
//! ```json
//! { "example.com": { "connections": 2, "limit": "2M", "dir": "D:\\Example" } }
//! ```
//!
//! They cover the domain and everything under it (`files.example.com`); the
//! most specific one wins. The command line, the manager and the browser host
//! all go through [`Sites::for_url`] and [`Site::cap`].

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::{Library, rate};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct Site {
    /// Most connections to the site, shared by all its downloads.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connections: Option<usize>,
    /// Speed limit new downloads start with, bytes per second each.
    #[serde(skip_serializing_if = "Option::is_none", with = "rate::text")]
    pub limit: Option<u32>,
    /// Folder new downloads are saved into, unless one is chosen for them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dir: Option<PathBuf>,
}

impl Site {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Applies the connection cap to a request.
    pub fn cap(&self, req: &mut rdm_core::Request) {
        if let Some(n) = self.connections {
            req.max_connections = Some(n.max(1));
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Sites(pub BTreeMap<String, Site>);

/// `example.com` from a domain or a link as the user may type it.
pub fn domain(s: &str) -> Option<String> {
    let s = s.trim().to_ascii_lowercase();
    let with_scheme = if s.contains("://") {
        s
    } else {
        format!("https://{s}")
    };
    let url = url::Url::parse(&with_scheme).ok()?;
    let host = url.host_str()?.trim_end_matches('.');
    let host = host.strip_prefix("www.").unwrap_or(host);
    (!host.is_empty()).then(|| host.to_owned())
}

impl Sites {
    /// The settings for a link: those of its host, or of the nearest
    /// domain above it.
    pub fn for_url(&self, url: &str) -> Site {
        let Some(host) = domain(url) else {
            return Site::default();
        };
        let mut rest = host.as_str();
        loop {
            if let Some(s) = self.0.get(rest) {
                return s.clone();
            }
            // "co.uk" for "example.co.uk" is only matched if the user
            // wrote it, so walking all the way up is fine.
            match rest.split_once('.') {
                Some((_, up)) => rest = up,
                None => return Site::default(),
            }
        }
    }
}

impl Library {
    /// The site settings. A file that can't be read counts as empty; use
    /// [`Library::load_sites`] to hear why.
    pub fn sites(&self) -> Sites {
        self.load_sites().unwrap_or_default()
    }

    pub fn load_sites(&self) -> Result<Sites> {
        let path = self.dir().join("sites.json");
        match fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b).with_context(|| format!("reading {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Sites::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    pub fn save_sites(&self, sites: &Sites) -> Result<()> {
        self.write_json("sites.json", sites)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_nearest_domain_wins() {
        let s: Sites = serde_json::from_str(
            r#"{"example.com": {"connections": 2, "limit": "2M"}, "cdn.example.com": {"limit": 1000}}"#,
        )
        .unwrap();
        assert_eq!(s.for_url("https://www.EXAMPLE.com/a").connections, Some(2));
        assert_eq!(s.for_url("https://files.example.com:8443/a").limit, Some(2 << 20));
        let cdn = s.for_url("https://a.cdn.example.com/x");
        assert_eq!((cdn.connections, cdn.limit), (None, Some(1000)));
        assert!(s.for_url("https://notexample.com/").is_empty());
        assert!(s.for_url("https://com/").is_empty());
        assert!(s.for_url("nonsense").is_empty());
    }

    #[test]
    fn domains_as_typed() {
        for t in [
            "example.com",
            " WWW.Example.com ",
            "https://www.example.com/a?b",
            "example.com.",
        ] {
            assert_eq!(domain(t).as_deref(), Some("example.com"), "{t}");
        }
        assert_eq!(domain("not a site"), None);
    }

    #[test]
    fn saving_round_trips_and_typos_are_errors() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::at(d.path().into()).unwrap();
        assert_eq!(lib.load_sites().unwrap(), Sites::default());
        let mut s = Sites::default();
        s.0.insert(
            "example.com".into(),
            Site {
                limit: Some(2 << 20),
                ..Site::default()
            },
        );
        lib.save_sites(&s).unwrap();
        let text = fs::read_to_string(d.path().join("sites.json")).unwrap();
        assert!(text.contains(r#""limit": "2M""#), "{text}");
        assert_eq!(lib.load_sites().unwrap(), s);
        fs::write(d.path().join("sites.json"), r#"{"a.com": {"conections": 2}}"#).unwrap();
        assert!(lib.load_sites().is_err());
        assert_eq!(lib.sites(), Sites::default());
    }
}
