//! The activity log: what the manager writes above the prompt.

use super::*;

impl App {
    pub(super) fn push(&mut self, lines: Vec<Line<'static>>) {
        self.log.extend(lines);
        self.log.push(Line::default());
        if self.log.len() > LOG_CAP {
            self.log.drain(..self.log.len() - LOG_CAP);
        }
        // New output brings the view back to the bottom.
        self.scroll = 0;
    }

    /// A log entry: a colored marker and text, then dim detail lines.
    pub(super) fn note(&mut self, marker: &str, color: Color, text: impl Into<String>, details: &[String]) {
        let mut lines = vec![Line::from(vec![
            Span::styled(format!("{marker} "), Style::new().fg(color)),
            Span::raw(text.into()),
        ])];
        for (i, d) in details.iter().enumerate() {
            let lead = if i == 0 { "  ⎿  " } else { "     " };
            lines.push(Line::from(vec![
                Span::styled(lead, dim()),
                Span::styled(d.clone(), dim()),
            ]));
        }
        self.push(lines);
    }

    pub(super) fn info(&mut self, text: impl Into<String>, details: &[String]) {
        self.note("●", Color::Cyan, text, details);
    }

    pub(super) fn ok(&mut self, text: impl Into<String>, details: &[String]) {
        self.note("✓", Color::Green, text, details);
    }

    pub(super) fn warn(&mut self, text: impl Into<String>, details: &[String]) {
        self.note("!", Color::Yellow, text, details);
    }

    pub(super) fn error(&mut self, text: impl Into<String>, details: &[String]) {
        self.note("✗", Color::Red, text, details);
    }

    pub(super) fn welcome(&mut self) {
        // Queued ones go on by themselves; the rest wait for the user.
        let unfinished = self
            .items
            .iter()
            .filter(|i| i.status != Status::Done && i.status != Status::Downloading)
            .filter(|i| i.entry.queue.is_none())
            .count();
        let queued = self.waiting().len();
        // The welcome box itself is drawn by the view, sized to the window.
        self.show_welcome = true;
        if queued > 0 {
            self.info(format!("Going on with {queued} download(s) from before"), &[]);
        }
        if unfinished > 0 {
            self.info(
                format!("{unfinished} paused or failed download(s) from before"),
                &["/resume all to continue them, /list to see them".into()],
            );
        }
    }
}
