//! Several links in one command: `rdm LINK LINK…` and `rdm -i links.txt`.

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use rdm_core::{Downloader, Error, Event, JobControl, Request};
use tokio::sync::mpsc;

use crate::library::{Busy, Library, Options, Tracker};
use crate::{clear_line, eta, fit_line, human, term_width};

/// Reads links from a file, or from stdin for `-`: one a line, with blank
/// lines and `#` comments skipped.
pub(crate) fn read_links(path: &Path) -> Result<Vec<String>> {
    let text = if path == Path::new("-") {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s)?;
        s
    } else {
        // Notepad may save UTF-16; everything else is read as UTF-8.
        let b = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        match b.strip_prefix(&[0xff, 0xfe]) {
            Some(wide) => {
                let units: Vec<u16> = wide
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| u16::from_le_bytes(*c))
                    .collect();
                String::from_utf16_lossy(&units)
            }
            None => String::from_utf8_lossy(&b).into_owned(),
        }
    };
    let mut links = Vec::new();
    for (i, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if !crate::tui::is_web_url(line) {
            bail!("line {} of {} isn't a link: {line}", i + 1, path.display());
        }
        links.push(line.to_owned());
    }
    if links.is_empty() {
        bail!("{} holds no links", path.display());
    }
    Ok(links)
}

/// One link to download.
pub(crate) struct Link {
    pub req: Request,
    pub options: Options,
}

enum Msg {
    Event(usize, Event),
    Done(usize, rdm_core::Result<std::path::PathBuf>),
}

struct Run {
    control: JobControl,
    tracker: Option<Tracker>,
    name: String,
    downloaded: u64,
    speed: f64,
}

/// Downloads all links, `at_once` at a time (0 is all together).
pub(crate) async fn run(
    dl: &Downloader,
    lib: Option<&Library>,
    links: Vec<Link>,
    at_once: usize,
    quiet: bool,
) -> Result<ExitCode> {
    let count = links.len();
    let at_once = if at_once == 0 { count } else { at_once };
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut waiting: VecDeque<(usize, Link)> = links.into_iter().enumerate().collect();
    let mut running: HashMap<usize, Run> = HashMap::new();
    let (mut done, mut failed) = (0usize, 0usize);
    let mut paused = false;
    let mut err = std::io::stderr();
    let mut draw = tokio::time::interval(Duration::from_millis(250));
    let begun = Instant::now();
    let ctrl_c = tokio::signal::ctrl_c();
    tokio::pin!(ctrl_c);
    let fail = |failed: &mut usize, name: &str, why: String| {
        *failed += 1;
        clear_line(&mut std::io::stderr());
        eprintln!("failed: {name}: {why}");
    };
    loop {
        while !paused && running.len() < at_once {
            let Some((i, link)) = waiting.pop_front() else {
                break;
            };
            let name = short_name(&link.req.url);
            let tracker = match lib
                .map(|l| Tracker::begin(l, &link.req.url, &link.req.dest_dir, None, link.options.clone()))
            {
                Some(Ok(t)) => Some(t),
                Some(Err(e)) if e.is::<Busy>() => {
                    fail(&mut failed, &name, e.to_string());
                    continue;
                }
                Some(Err(e)) => {
                    eprintln!("warning: not saved in the download list: {e:#}");
                    None
                }
                None => None,
            };
            let (control, mut events, handle) = dl.start(link.req).into_parts();
            let tx = tx.clone();
            tokio::spawn(async move {
                while let Some(ev) = events.recv().await {
                    let _ = tx.send(Msg::Event(i, ev));
                }
                let result = handle
                    .await
                    .unwrap_or_else(|e| Err(Error::Internal(format!("download task failed: {e}"))));
                let _ = tx.send(Msg::Done(i, result));
            });
            running.insert(
                i,
                Run {
                    control,
                    tracker,
                    name,
                    downloaded: 0,
                    speed: 0.0,
                },
            );
        }
        if running.is_empty() {
            break;
        }
        tokio::select! {
            Some(m) = rx.recv() => match m {
                Msg::Event(i, ev) => {
                    let Some(r) = running.get_mut(&i) else { continue };
                    match ev {
                        Event::Started { file_name, total, resumed_from, .. } => {
                            r.downloaded = resumed_from;
                            if let Some(t) = &r.tracker
                                && t.started(&file_name, total).is_err_and(|e| e.is::<Busy>())
                            {
                                r.control.pause();
                            }
                            r.name = file_name;
                        }
                        Event::Progress(p) => {
                            r.downloaded = p.downloaded;
                            r.speed = p.bytes_per_sec;
                        }
                        _ => {}
                    }
                }
                Msg::Done(i, result) => {
                    let Some(r) = running.remove(&i) else { continue };
                    if let Some(t) = r.tracker {
                        t.finish(&result);
                    }
                    match result {
                        Ok(path) => {
                            done += 1;
                            if !quiet {
                                clear_line(&mut err);
                            }
                            println!("{}", path.display());
                        }
                        Err(Error::Paused) if paused => {}
                        Err(Error::Paused) => fail(&mut failed, &r.name, Busy.to_string()),
                        Err(e) => fail(&mut failed, &r.name, e.to_string()),
                    }
                }
            },
            _ = draw.tick(), if !quiet => {
                let speed: f64 = running.values().map(|r| r.speed).sum();
                let got: u64 = running.values().map(|r| r.downloaded).sum();
                let line = format!(
                    "{done} of {count} done  {} running  {} so far on these  {}/s  {}",
                    running.len(),
                    human(got as f64),
                    human(speed),
                    eta(begun.elapsed().as_secs_f64()),
                );
                let _ = write!(err, "\r{}", fit_line(&line, term_width()));
                let _ = err.flush();
            }
            _ = &mut ctrl_c, if !paused => {
                paused = true;
                for r in running.values() {
                    r.control.pause();
                }
            }
        }
    }
    if !quiet {
        clear_line(&mut err);
    }
    if paused {
        eprintln!("Paused with {done} of {count} done. Run the same command again to go on.");
        return Ok(ExitCode::from(130));
    }
    if !quiet || failed > 0 {
        eprintln!(
            "{done} of {count} downloaded{}",
            if failed > 0 {
                format!(", {failed} failed")
            } else {
                String::new()
            }
        );
    }
    Ok(if failed > 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

/// The last part of a link's path, until the server names the file.
fn short_name(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or_default();
    path.rsplit('/').find(|s| !s.is_empty()).unwrap_or(url).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rdm_library::Status;
    use rdm_testserver::{Behavior, TestServer};

    #[test]
    fn a_links_file_may_have_comments_and_any_windows_encoding() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("links.txt");
        let text = "\u{feff}# games\r\nhttps://h/a\r\n\r\n  https://h/b?x=1#y  \r\n";
        let want = ["https://h/a", "https://h/b?x=1#y"];
        std::fs::write(&f, text).unwrap();
        assert_eq!(read_links(&f).unwrap(), want);
        let wide: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        std::fs::write(&f, wide).unwrap();
        assert_eq!(read_links(&f).unwrap(), want);
        std::fs::write(&f, "https://h/a\nfile:///etc/passwd\n").unwrap();
        assert!(read_links(&f).unwrap_err().to_string().contains("line 2"));
        std::fs::write(&f, "# nothing\n").unwrap();
        assert!(read_links(&f).is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn many_links_download_a_few_at_a_time_and_one_failure_is_reported() {
        let srv = TestServer::start(Behavior::sized(256 << 10)).await;
        let d = tempfile::tempdir().unwrap();
        let lib = Library::at(d.path().join("rdm")).unwrap();
        let dl = Downloader::new(rdm_host::host::engine_config(&rdm_host::HostConfig {
            allow_private: true,
            ..Default::default()
        }))
        .unwrap();
        let mut urls: Vec<String> = (0..20).map(|i| srv.url(&format!("/file/{i}.bin"))).collect();
        urls.push("http://".into());
        let links = urls
            .into_iter()
            .map(|u| Link {
                req: Request::new(u, d.path().join("dl")).connections(1),
                options: Options::default(),
            })
            .collect();
        let code = run(&dl, Some(&lib), links, 3, true).await.unwrap();
        assert_eq!(format!("{code:?}"), format!("{:?}", ExitCode::FAILURE));
        for i in 0..20 {
            assert_eq!(
                std::fs::metadata(d.path().join(format!("dl/{i}.bin")))
                    .unwrap()
                    .len(),
                256 << 10
            );
        }
        let l = lib.load().unwrap();
        assert_eq!(
            l.downloads.iter().filter(|e| e.status == Status::Done).count(),
            20
        );
        assert_eq!(
            l.downloads.iter().filter(|e| e.status == Status::Failed).count(),
            1
        );
        let most = srv.stats().max_active.load(std::sync::atomic::Ordering::Relaxed);
        assert!(most <= 6, "{most} connections at once");
    }
}
