//! Drawing: the activity log, the downloads panel, the command menu, the
//! prompt and the status line.

use std::time::Duration;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState, Wrap,
};

use super::{ACCENT, App, Areas, Item, Pending, Run, dim, short_path};
use crate::library::{Source, Status};
use crate::{eta, human};

const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
/// Rows of downloads the panel shows at once; more scroll.
pub(super) const PANEL_ROWS: usize = 6;
const MENU_ROWS: usize = 8;

/// A vertical scrollbar in the right-hand column of `area`, for `total`
/// rows of which `shown` are visible from `top`. Draws nothing when
/// everything fits.
fn scrollbar(f: &mut Frame, area: Rect, total: usize, shown: usize, top: usize) {
    if total <= shown || area.height == 0 {
        return;
    }
    let mut state = ScrollbarState::new(total.saturating_sub(shown))
        .viewport_content_length(shown)
        .position(top);
    let bar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
        .begin_symbol(None)
        .end_symbol(None)
        .track_symbol(Some("│"))
        .track_style(dim())
        .thumb_symbol("█")
        .thumb_style(Style::new().fg(Color::Gray));
    f.render_stateful_widget(bar, area, &mut state);
}

pub(super) fn render(app: &mut App, f: &mut Frame) {
    let count = app.unfinished().count();
    let shown = count.min(PANEL_ROWS);
    // Keep the panel's scroll position inside the list.
    app.panel_scroll = app.panel_scroll.min(count - shown);
    let panel_h = if shown == 0 { 0 } else { shown + 1 } as u16;

    let [log_area, panel_area, input_area, status_area] = Layout::vertical([
        Constraint::Min(3),
        Constraint::Length(panel_h),
        Constraint::Length(3),
        Constraint::Length(1),
    ])
    .areas(f.area());

    render_log(app, f, log_area);
    let menu = {
        let app = &*app;
        let mut panel: Vec<&Item> = app.unfinished().collect();
        // Running ones first, then the queue in its order, then by number.
        panel.sort_by_key(|i| {
            let running = app.running.contains_key(&i.entry.id) || app.in_service(i.entry.id);
            let place = i.entry.queue.filter(|_| !running).unwrap_or(i64::MAX);
            (!running, place, i.entry.id)
        });
        if shown > 0 {
            render_panel(app, f, panel_area, &panel, app.panel_scroll, shown);
        }
        render_input(app, f, input_area);
        render_status(app, f, status_area);
        render_menu(app, f, input_area)
    };
    // Where things are, for the mouse wheel.
    app.areas = Areas {
        log: log_area,
        panel: panel_area,
        menu,
    };
}

/// The welcome box, sized to the window. Below 48 columns the box would
/// have to wrap, which breaks its border, so narrow windows get plain lines.
fn welcome_lines(app: &App, width: u16) -> Vec<Line<'static>> {
    let title = vec![
        Span::styled("✻ ", Style::new().fg(ACCENT)),
        Span::styled("Welcome to rdm", Style::new().add_modifier(Modifier::BOLD)),
        Span::styled(format!("  v{}", env!("CARGO_PKG_VERSION")), dim()),
    ];
    let tips = [
        "Paste a link and press Enter to download it.",
        "Type / for commands, /help for keys.",
    ];
    let width = width as usize;
    if width < 48 {
        let mut lines = vec![Line::from(title)];
        lines.extend(tips.iter().map(|t| Line::styled(*t, dim())));
        lines.push(Line::styled(
            format!(
                "saving to {}",
                short_path(&app.dir, width.saturating_sub(11).max(8))
            ),
            dim(),
        ));
        lines.push(Line::default());
        return lines;
    }
    let w = (width - 2).min(58);
    let edge = |l: &str, r: &str| Line::styled(format!("{l}{}{r}", "─".repeat(w)), Style::new().fg(ACCENT));
    let row = |spans: Vec<Span<'static>>| {
        let used: usize = spans.iter().map(|s| s.content.chars().count()).sum();
        let mut v = vec![Span::styled("│ ", Style::new().fg(ACCENT))];
        v.extend(spans);
        v.push(Span::raw(" ".repeat(w.saturating_sub(used + 1))));
        v.push(Span::styled("│", Style::new().fg(ACCENT)));
        Line::from(v)
    };
    vec![
        edge("╭", "╮"),
        row(title),
        row(vec![]),
        row(vec![Span::styled(tips[0], dim())]),
        row(vec![Span::styled(tips[1], dim())]),
        row(vec![]),
        row(vec![Span::styled(
            format!("saving to {}", short_path(&app.dir, w - 13)),
            dim(),
        )]),
        edge("╰", "╯"),
        Line::default(),
    ]
}

fn render_log(app: &mut App, f: &mut Frame, area: Rect) {
    let mut lines = if app.show_welcome {
        welcome_lines(app, area.width)
    } else {
        Vec::new()
    };
    lines.extend(app.log.iter().cloned());
    let para = Paragraph::new(lines).wrap(Wrap { trim: false });
    let height = area.height as usize;
    // When the log is taller than the window, its last column holds a
    // scrollbar, so the text wraps one column earlier.
    let mut text_area = area;
    let mut total = para.line_count(area.width);
    if total > height && area.width > 1 {
        text_area.width -= 1;
        total = para.line_count(text_area.width);
    }
    let room = total.saturating_sub(height);
    // Keep the scroll position inside what exists, so PgDn works at once
    // after jumping to the top.
    app.scroll = app.scroll.min(room);
    let top = room - app.scroll;
    f.render_widget(para.scroll((top.min(u16::MAX as usize) as u16, 0)), text_area);
    scrollbar(f, area, total, height, top);
}

/// The downloads panel: `shown` rows of `items` from `first`, with a
/// scrollbar when there are more.
fn render_panel(app: &App, f: &mut Frame, area: Rect, items: &[&Item], first: usize, shown: usize) {
    let active = items.iter().filter(|i| i.status == Status::Downloading).count();
    let speed: f64 = app
        .items
        .iter()
        .filter(|i| i.status == Status::Downloading)
        .map(|i| i.speed)
        .sum();
    let mut title = vec![Span::styled(
        " Downloads ",
        Style::new().add_modifier(Modifier::BOLD),
    )];
    if active > 0 {
        title.push(Span::styled(
            format!("· {active} active · ↓ {}/s ", human(speed)),
            dim(),
        ));
    }
    let more = items.len() > shown;
    if more {
        title.push(Span::styled(
            format!(
                "· {}–{} of {} · Ctrl-↑↓ or wheel to scroll ",
                first + 1,
                first + shown,
                items.len()
            ),
            dim(),
        ));
    }
    let block = Block::new()
        .borders(Borders::TOP)
        .border_style(dim())
        .title(Line::from(title));
    let inner = block.inner(area);
    f.render_widget(block, area);

    let mut rows = inner;
    if more {
        rows.width = rows.width.saturating_sub(1); // the scrollbar's column
    }
    let lines: Vec<Line> = items
        .iter()
        .skip(first)
        .take(shown)
        .map(|it| {
            panel_row(
                it,
                app.running.get(&it.entry.id),
                app.is_queued(it.entry.id),
                rows.width as usize,
                app.tick,
            )
        })
        .collect();
    f.render_widget(Paragraph::new(lines), rows);
    scrollbar(f, inner, items.len(), shown, first);
}

/// One download in the panel:
/// `⠹ #3  name.rar   ███████░░░  78.4%  19.9 / 23.6 GiB   2.0 MiB/s  31m  downloading`
fn panel_row(it: &Item, run: Option<&Run>, queued: bool, width: usize, tick: u64) -> Line<'static> {
    let (label, color) = if queued {
        ("queued".to_owned(), Color::Gray)
    } else {
        status_label(it, run)
    };
    let total = run.and_then(|r| r.total).or(it.entry.total);
    let bytes = it.bytes.unwrap_or(0);
    let downloading = it.status == Status::Downloading;
    let marker = match run {
        Some(r) if !r.pausing => SPINNER[(tick % SPINNER.len() as u64) as usize],
        _ => match it.status {
            Status::Downloading => "◆",
            Status::Paused => "‖",
            Status::LinkExpired => "!",
            Status::Failed => "✗",
            Status::Done => "✓",
        },
    };

    let pct = total
        .filter(|&t| t > 0)
        .map(|t| (bytes as f64 / t as f64).clamp(0.0, 1.0));
    let bar_w = 12;
    let full = pct.map(|p| (p * bar_w as f64).round() as usize).unwrap_or(0);
    let sizes = match total {
        Some(t) => format!("{} / {}", human(bytes as f64), human(t as f64)),
        None => human(bytes as f64),
    };
    let speed = if downloading && it.speed > 0.0 {
        format!("{}/s", human(it.speed))
    } else {
        String::new()
    };
    let left = match total {
        Some(t) if downloading && it.speed > 0.0 => eta(t.saturating_sub(bytes) as f64 / it.speed),
        _ => String::new(),
    };
    // A retry message replaces the status word while it is fresh.
    let tail = run
        .and_then(|r| r.note.clone())
        .or_else(|| it.note.clone())
        .unwrap_or(label);

    // Columns after the name, narrowest screens first.
    let wide = width >= 100;
    let fixed = 2 + 6 + 2 + bar_w + 7 + 2 + if wide { 21 + 12 + 6 } else { 0 } + 14;
    let name_w = width.saturating_sub(fixed).max(8);
    let name = fit(&it.entry.display_name(), name_w);

    let mut spans = vec![
        Span::styled(format!("{marker} "), Style::new().fg(color)),
        Span::styled(format!("#{:<4} ", it.entry.id), Style::new().fg(ACCENT)),
        Span::raw(format!("{name:<name_w$}  ")),
        Span::styled("█".repeat(full), Style::new().fg(color)),
        Span::styled("░".repeat(bar_w - full), dim()),
        Span::raw(match pct {
            Some(p) => format!(" {:5.1}%  ", p * 100.0),
            None => "         ".into(),
        }),
    ];
    if wide {
        spans.push(Span::styled(format!("{sizes:<21}"), dim()));
        spans.push(Span::raw(format!("{speed:>10}  ")));
        spans.push(Span::styled(format!("{left:<6}"), dim()));
    }
    spans.push(Span::styled(tail, Style::new().fg(color)));
    Line::from(spans)
}

/// Cuts `s` to `max` characters with an ellipsis in the middle, so both the
/// start and the extension stay visible.
fn fit(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max || max < 5 {
        return s.chars().take(max).collect();
    }
    let tail = (max - 1) / 3;
    let head = max - 1 - tail;
    let start: String = s.chars().take(head).collect();
    let end: String = s.chars().skip(n - tail).collect();
    format!("{start}…{end}")
}

pub(super) fn status_label(it: &Item, run: Option<&Run>) -> (String, Color) {
    if let Some(r) = run {
        if r.pausing {
            return ("pausing…".into(), Color::Yellow);
        }
        return ("downloading".into(), Color::Green);
    }
    match it.status {
        Status::Downloading if it.entry.service && it.entry.queue.is_some() => {
            ("downloading".into(), Color::Green)
        }
        Status::Downloading if it.entry.source == Source::Browser => ("in browser".into(), Color::Cyan),
        Status::Downloading => ("other window".into(), Color::Cyan),
        Status::Paused => ("paused".into(), Color::Yellow),
        Status::Done => ("done".into(), Color::Blue),
        Status::Failed => ("failed".into(), Color::Red),
        Status::LinkExpired => ("link expired".into(), Color::Magenta),
    }
}

fn render_input(app: &App, f: &mut Frame, area: Rect) {
    let asking = app.pending.is_some();
    let border = if asking {
        Color::Yellow
    } else if app.quitting.is_some() {
        DIM_BORDER
    } else {
        Color::Gray
    };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(border));
    let inner = block.inner(area);
    f.render_widget(block, area);

    if let Some(Pending::Links(links)) = &app.pending {
        let line = Line::from(vec![
            Span::styled(
                format!(" Download these {} links? ", links.len()),
                Style::new().fg(Color::Yellow),
            ),
            Span::styled("y", Style::new().add_modifier(Modifier::BOLD)),
            Span::styled(" yes / any key no", dim()),
        ]);
        return f.render_widget(Paragraph::new(line), inner);
    }
    if let Some(Pending::Delete(id)) = &app.pending {
        let it = app.item(*id);
        let name = it.map(|i| i.entry.display_name()).unwrap_or_default();
        let what = if it.is_some_and(|i| i.status == Status::Done) {
            "from the list? The finished file is kept."
        } else {
            "and its partial file?"
        };
        let line = Line::from(vec![
            Span::styled(
                format!(" Delete #{id} {name} {what} "),
                Style::new().fg(Color::Yellow),
            ),
            Span::styled("y", Style::new().add_modifier(Modifier::BOLD)),
            Span::styled(" yes / any key no", dim()),
        ]);
        return f.render_widget(Paragraph::new(line), inner);
    }

    let prompt = Span::styled("> ", Style::new().fg(ACCENT).add_modifier(Modifier::BOLD));
    if app.composer.is_empty() {
        let offered = app.offer.as_ref().filter(|_| app.quitting.is_none()).map(|url| {
            let short = fit(
                &super::redact(url),
                (inner.width as usize).saturating_sub(48).max(16),
            );
            match app.offer_target() {
                Some(id) => format!("Tab to continue #{id} with the link you copied: {short}"),
                None => format!("Tab to download the link you copied: {short}"),
            }
        });
        let (placeholder, style) = match &offered {
            Some(text) => (text.as_str(), Style::new().fg(Color::Cyan)),
            None if app.quitting.is_some() => ("Pausing downloads…", dim()),
            None => ("Paste a link to download, or type / for commands", dim()),
        };
        f.render_widget(
            Line::from(vec![prompt, Span::styled(placeholder.to_owned(), style)]),
            inner,
        );
        f.set_cursor_position((inner.x + 2, inner.y));
        return;
    }
    let (visible, cursor) = app.composer.input.view(inner.width.saturating_sub(3) as usize);
    f.render_widget(Line::from(vec![prompt, Span::raw(visible)]), inner);
    f.set_cursor_position((inner.x + 2 + cursor as u16, inner.y));
}

const DIM_BORDER: Color = Color::DarkGray;

/// The command menu above the prompt. Returns where it was drawn.
fn render_menu(app: &App, f: &mut Frame, input: Rect) -> Option<Rect> {
    let items = app.composer.menu_items();
    if items.is_empty() || app.pending.is_some() {
        return None;
    }
    let sel = app.composer.menu.min(items.len() - 1);
    let rows = items.len().min(MENU_ROWS);
    // Scroll the menu so the highlighted row stays visible.
    let first = sel.saturating_sub(rows - 1);
    let h = rows as u16 + 2;
    let area = Rect {
        x: input.x,
        y: input.y.saturating_sub(h),
        width: input.width,
        height: h.min(input.y),
    };
    f.render_widget(Clear, area);
    let lines: Vec<Line> = items
        .iter()
        .enumerate()
        .skip(first)
        .take(rows)
        .map(|(i, s)| {
            let on = i == sel;
            let name = if on {
                Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)
            } else {
                Style::new().fg(Color::Gray)
            };
            Line::from(vec![
                Span::styled(if on { " › " } else { "   " }, Style::new().fg(ACCENT)),
                Span::styled(format!("{:<14}", s.name), name),
                Span::styled(format!("{:<18}", s.args), dim()),
                Span::styled(s.about, if on { Style::new() } else { dim() }),
            ])
        })
        .collect();
    let more = items.len() > rows;
    let title = if more {
        format!(
            " {}/{} · ↑↓ or wheel to choose · Tab complete · Enter run ",
            sel + 1,
            items.len()
        )
    } else {
        " ↑↓ choose · Tab complete · Enter run ".to_owned()
    };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(dim())
        .title_bottom(Line::styled(title, dim()));
    let inner = block.inner(area);
    let mut text = inner;
    if more {
        text.width = text.width.saturating_sub(1);
    }
    f.render_widget(block, area);
    f.render_widget(Paragraph::new(lines), text);
    scrollbar(f, inner, items.len(), rows, first);
    Some(area)
}

fn render_status(app: &App, f: &mut Frame, area: Rect) {
    let left = match &app.hint {
        Some((h, at)) if at.elapsed() < Duration::from_secs(4) => {
            Span::styled(format!(" {h}"), Style::new().fg(Color::Yellow))
        }
        _ if app.quitting.is_some() => Span::styled(
            " Saving progress before quitting…",
            Style::new().fg(Color::Yellow),
        ),
        _ if app.scroll > 0 => Span::styled(" ↑ scrolled up · PgDn or Ctrl-End to return", dim()),
        _ => Span::styled(" ? for shortcuts · / for commands", dim()),
    };
    let limit = app
        .limit
        .map(|b| format!("limit {}/s", human(b as f64)))
        .unwrap_or_else(|| "no limit".into());
    let right_text = format!(
        "{}{} · {} conn · {limit} ",
        match (app.held, app.uses_service()) {
            (true, _) => "waiting for the schedule · ",
            (_, true) => "service on · ",
            _ => "",
        },
        short_path(&app.dir, (area.width as usize / 2).max(12)),
        app.connections
    );
    let w = right_text.chars().count() as u16;
    let [l, r] = Layout::horizontal([Constraint::Fill(1), Constraint::Length(w)]).areas(area);
    f.render_widget(Line::from(left), l);
    f.render_widget(Line::styled(right_text, dim()), r);
}

#[cfg(test)]
mod tests {
    use super::fit;

    #[test]
    fn long_names_keep_start_and_extension() {
        assert_eq!(fit("short.rar", 20), "short.rar");
        let f = fit("debian-13.1.0-amd64-DVD-1.iso", 16);
        assert_eq!(f.chars().count(), 16);
        assert!(f.starts_with("debian-13") && f.ends_with(".iso"), "{f}");
    }
}
