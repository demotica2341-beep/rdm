//! What the user types into the prompt: a link, or a slash command.

use std::path::PathBuf;

/// One slash command, as listed in the menu and in `/help`.
pub struct Spec {
    pub name: &'static str,
    pub args: &'static str,
    pub about: &'static str,
    /// Other names that also work.
    pub aliases: &'static [&'static str],
}

pub const COMMANDS: &[Spec] = &[
    Spec {
        name: "/get",
        args: "<link> [folder]",
        about: "Download a link (same as pasting it)",
        aliases: &["/add", "/download"],
    },
    Spec {
        name: "/list",
        args: "",
        about: "List all downloads",
        aliases: &["/ls"],
    },
    Spec {
        name: "/pause",
        args: "[#|all]",
        about: "Pause a download",
        aliases: &["/stop"],
    },
    Spec {
        name: "/resume",
        args: "[#|all]",
        about: "Resume a paused or failed download",
        aliases: &["/continue", "/retry"],
    },
    Spec {
        name: "/link",
        args: "[#] <new link>",
        about: "Give a download a fresh link and continue it",
        aliases: &["/relink"],
    },
    Spec {
        name: "/delete",
        args: "<#>",
        about: "Delete a download and its partial file",
        aliases: &["/rm", "/cancel"],
    },
    Spec {
        name: "/forget",
        args: "<#>",
        about: "Remove a download from the list, keep its files",
        aliases: &[],
    },
    Spec {
        name: "/prune",
        args: "",
        about: "Remove finished downloads from the list",
        aliases: &[],
    },
    Spec {
        name: "/open",
        args: "[#]",
        about: "Open the folder of a download",
        aliases: &[],
    },
    Spec {
        name: "/dir",
        args: "[folder]",
        about: "Show or set the folder for new downloads",
        aliases: &["/cd", "/folder"],
    },
    Spec {
        name: "/limit",
        args: "[#] [rate|off]",
        about: "Speed limit for new downloads, or for download # right now",
        aliases: &["/speed"],
    },
    Spec {
        name: "/max",
        args: "[n|off]",
        about: "Show or set how many downloads run at once",
        aliases: &[],
    },
    Spec {
        name: "/connections",
        args: "[n]",
        about: "Show or set connections per new download",
        aliases: &["/conn"],
    },
    Spec {
        name: "/clipboard",
        args: "[on|off]",
        about: "Offer download links you copy (Tab accepts)",
        aliases: &[],
    },
    Spec {
        name: "/update",
        args: "[auto on|off]",
        about: "Install a newer rdm now, or turn automatic updates on or off",
        aliases: &[],
    },
    Spec {
        name: "/clear",
        args: "",
        about: "Clear the log (the rdm header stays)",
        aliases: &["/cls"],
    },
    Spec {
        name: "/help",
        args: "",
        about: "Show commands and keys",
        aliases: &["/h", "/?"],
    },
    Spec {
        name: "/quit",
        args: "",
        about: "Pause running downloads and exit",
        aliases: &["/exit", "/q"],
    },
];

/// Which download a command is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// None given: the app picks the obvious one, or asks.
    Default,
    All,
    One(u64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Download {
        url: String,
        dir: Option<PathBuf>,
    },
    List,
    Pause(Target),
    Resume(Target),
    Link {
        id: Option<u64>,
        url: String,
    },
    Delete(u64),
    Forget(u64),
    Prune,
    Open(Option<u64>),
    Dir(Option<String>),
    Limit(Option<String>),
    /// Change the speed of one download, even while it runs.
    LimitOne {
        id: u64,
        rate: String,
    },
    Max(Option<String>),
    Clipboard(Option<bool>),
    /// `/update`: install a newer version now.
    Update,
    /// `/update auto [on|off]`.
    AutoUpdate(Option<bool>),
    Connections(Option<String>),
    Clear,
    Help,
    Quit,
}

pub fn is_web_url(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    (l.starts_with("http://") || l.starts_with("https://")) && l.len() > 8 && !s.contains(char::is_whitespace)
}

/// Splits off the first word.
fn first_word(s: &str) -> (&str, &str) {
    let s = s.trim_start();
    match s.find(char::is_whitespace) {
        Some(i) => (&s[..i], s[i..].trim()),
        None => (s, ""),
    }
}

fn unquote(s: &str) -> &str {
    s.trim().trim_matches('"').trim()
}

/// The command `word` names: exact name, alias, or a prefix of exactly one.
pub fn resolve(word: &str) -> Option<&'static Spec> {
    let word = word.to_ascii_lowercase();
    if let Some(s) = COMMANDS
        .iter()
        .find(|s| s.name == word || s.aliases.contains(&word.as_str()))
    {
        return Some(s);
    }
    let mut it = COMMANDS.iter().filter(|s| s.name.starts_with(&word));
    match (it.next(), it.next()) {
        (Some(s), None) if word.len() > 1 => Some(s),
        _ => None,
    }
}

fn number(s: &str) -> Result<u64, String> {
    s.trim_start_matches('#')
        .parse()
        .map_err(|_| format!("`{s}` isn't a download number. Use the # shown in the list, e.g. 3 or #3"))
}

fn target(s: &str) -> Result<Target, String> {
    match s {
        "" => Ok(Target::Default),
        "all" | "*" => Ok(Target::All),
        n => number(n).map(Target::One),
    }
}

fn link(url: &str) -> Result<String, String> {
    let url = unquote(url);
    if is_web_url(url) {
        Ok(url.to_owned())
    } else {
        Err(format!(
            "`{url}` isn't a link. It must start with http:// or https://"
        ))
    }
}

fn download(rest: &str) -> Result<Command, String> {
    let (url, dir) = first_word(rest);
    let url = link(url)?;
    let dir = unquote(dir);
    Ok(Command::Download {
        url,
        dir: (!dir.is_empty()).then(|| PathBuf::from(dir)),
    })
}

/// Parses one submitted line.
pub fn parse(line: &str) -> Result<Command, String> {
    let line = line.trim();
    if !line.starts_with('/') {
        if is_web_url(unquote(first_word(line).0)) {
            return download(line);
        }
        return Err(
            "Paste a link that starts with http:// or https://, or type / to see the commands".into(),
        );
    }
    let (word, rest) = first_word(line);
    let Some(spec) = resolve(word) else {
        return Err(format!("Unknown command {word}. Type /help to see them all"));
    };
    let usage = || format!("Usage: {} {}", spec.name, spec.args);
    let no_args = |c: Command| {
        if rest.is_empty() {
            Ok(c)
        } else {
            Err(format!("{} takes no arguments", spec.name))
        }
    };
    let opt = || (!rest.is_empty()).then(|| unquote(rest).to_owned());
    match spec.name {
        "/get" if rest.is_empty() => Err(usage()),
        "/get" => download(rest),
        "/list" => no_args(Command::List),
        "/pause" => target(rest).map(Command::Pause),
        "/resume" => target(rest).map(Command::Resume),
        "/link" => {
            let (a, b) = first_word(rest);
            match (a, b) {
                ("", _) => Err(usage()),
                (url, "") => link(url).map(|url| Command::Link { id: None, url }),
                (n, url) => Ok(Command::Link {
                    id: Some(number(n)?),
                    url: link(url)?,
                }),
            }
        }
        "/delete" if rest.is_empty() => Err(usage()),
        "/delete" => number(rest).map(Command::Delete),
        "/forget" if rest.is_empty() => Err(usage()),
        "/forget" => number(rest).map(Command::Forget),
        "/prune" => no_args(Command::Prune),
        "/open" if rest.is_empty() => Ok(Command::Open(None)),
        "/open" => number(rest).map(|n| Command::Open(Some(n))),
        "/dir" => Ok(Command::Dir(opt())),
        "/limit" => {
            // `/limit 2M` is the default for new downloads; `/limit 3 2M`
            // (or `#3 2M`) changes download 3 now.
            let (a, b) = first_word(rest);
            if b.is_empty() {
                Ok(Command::Limit(opt()))
            } else {
                Ok(Command::LimitOne {
                    id: number(a)?,
                    rate: unquote(b).to_owned(),
                })
            }
        }
        "/max" => Ok(Command::Max(opt())),
        "/clipboard" => match rest.to_ascii_lowercase().as_str() {
            "" => Ok(Command::Clipboard(None)),
            "on" | "yes" => Ok(Command::Clipboard(Some(true))),
            "off" | "no" => Ok(Command::Clipboard(Some(false))),
            _ => Err(usage()),
        },
        "/update" => {
            let words: Vec<String> = rest.split_whitespace().map(str::to_ascii_lowercase).collect();
            match words.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
                [] => Ok(Command::Update),
                ["auto"] => Ok(Command::AutoUpdate(None)),
                ["auto", "on" | "yes"] => Ok(Command::AutoUpdate(Some(true))),
                ["auto", "off" | "no"] => Ok(Command::AutoUpdate(Some(false))),
                _ => Err(usage()),
            }
        }
        "/connections" => Ok(Command::Connections(opt())),
        "/clear" => no_args(Command::Clear),
        "/help" => Ok(Command::Help),
        "/quit" => Ok(Command::Quit),
        _ => Err(usage()),
    }
}

/// Commands to suggest while the user types `/...`.
pub fn suggestions(text: &str) -> Vec<&'static Spec> {
    if !text.starts_with('/') || text.contains(char::is_whitespace) {
        return Vec::new();
    }
    let t = text.to_ascii_lowercase();
    COMMANDS
        .iter()
        .filter(|s| s.name.starts_with(&t) || s.aliases.iter().any(|a| a.starts_with(&t) && t.len() > 1))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_download_with_an_optional_folder() {
        assert_eq!(
            parse("https://x/f.zip"),
            Ok(Command::Download {
                url: "https://x/f.zip".into(),
                dir: None
            })
        );
        assert_eq!(
            parse(r#""https://x/f.zip" E:\New folder"#),
            Ok(Command::Download {
                url: "https://x/f.zip".into(),
                dir: Some(PathBuf::from(r"E:\New folder"))
            })
        );
        assert_eq!(
            parse("/get https://x/f D:\\dl"),
            Ok(Command::Download {
                url: "https://x/f".into(),
                dir: Some(PathBuf::from("D:\\dl"))
            })
        );
        assert!(parse("hello").is_err());
        assert!(parse("ftp://x/f").is_err());
    }

    #[test]
    fn commands_and_targets() {
        assert_eq!(parse("/pause"), Ok(Command::Pause(Target::Default)));
        assert_eq!(parse("/pause #3"), Ok(Command::Pause(Target::One(3))));
        assert_eq!(parse("/resume all"), Ok(Command::Resume(Target::All)));
        assert_eq!(parse("/retry 2"), Ok(Command::Resume(Target::One(2))));
        assert_eq!(
            parse("/link https://x/new"),
            Ok(Command::Link {
                id: None,
                url: "https://x/new".into()
            })
        );
        assert_eq!(
            parse("/link 4 https://x/new"),
            Ok(Command::Link {
                id: Some(4),
                url: "https://x/new".into()
            })
        );
        assert!(parse("/link 4 nope").is_err());
        assert_eq!(parse("/rm 7"), Ok(Command::Delete(7)));
        assert!(parse("/delete").is_err());
        assert_eq!(parse("/limit 2M"), Ok(Command::Limit(Some("2M".into()))));
        assert_eq!(
            parse("/limit #3 2M"),
            Ok(Command::LimitOne {
                id: 3,
                rate: "2M".into()
            })
        );
        assert_eq!(
            parse("/speed 3 off"),
            Ok(Command::LimitOne {
                id: 3,
                rate: "off".into()
            })
        );
        assert!(parse("/limit x 2M").is_err());
        assert_eq!(parse("/max 2"), Ok(Command::Max(Some("2".into()))));
        assert_eq!(parse("/clipboard off"), Ok(Command::Clipboard(Some(false))));
        assert!(parse("/clipboard maybe").is_err());
        assert_eq!(parse("/update"), Ok(Command::Update));
        assert_eq!(parse("/update auto"), Ok(Command::AutoUpdate(None)));
        assert_eq!(parse("/update auto on"), Ok(Command::AutoUpdate(Some(true))));
        assert_eq!(parse("/update AUTO off"), Ok(Command::AutoUpdate(Some(false))));
        assert!(parse("/update auto maybe").is_err());
        assert!(parse("/update now").is_err());
        assert_eq!(parse("/dir"), Ok(Command::Dir(None)));
        assert_eq!(parse("/exit"), Ok(Command::Quit));
        assert!(parse("/nope").is_err());
        assert!(parse("/list extra").is_err());
    }

    #[test]
    fn unique_prefixes_work() {
        assert_eq!(parse("/pa 1"), Ok(Command::Pause(Target::One(1))));
        // `/p` could be /pause or /prune.
        assert!(parse("/p").is_err());
    }

    #[test]
    fn menu_matches_names_and_aliases() {
        let names = |t| suggestions(t).iter().map(|s| s.name).collect::<Vec<_>>();
        assert_eq!(names("/p"), vec!["/pause", "/prune"]);
        assert_eq!(names("/ex"), vec!["/quit"]);
        assert_eq!(names("/").len(), COMMANDS.len());
        assert!(names("/pause 1").is_empty());
        assert!(names("https://x").is_empty());
    }
}
