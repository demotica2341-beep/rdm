"""Builds the rdm user guide, docs/rdm-user-guide.pdf.

    pip install reportlab
    python docs/tools/make_guide.py [output.pdf]

The text of the guide lives in this file. It uses the Segoe UI and Consolas
fonts that come with Windows, so it has to be run on Windows.
"""
import os
import sys
from reportlab.lib import colors
from reportlab.lib.enums import TA_LEFT
from reportlab.lib.pagesizes import A4
from reportlab.lib.styles import ParagraphStyle
from reportlab.lib.units import mm
from reportlab.pdfbase import pdfmetrics
from reportlab.pdfbase.ttfonts import TTFont
from reportlab.platypus import (
    BaseDocTemplate, Frame, KeepTogether, PageBreak, PageTemplate, Paragraph,
    Preformatted, Spacer, Table, TableStyle,
)
from reportlab.platypus.tableofcontents import TableOfContents

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = sys.argv[1] if len(sys.argv) > 1 else os.path.join(HERE, "..", "rdm-user-guide.pdf")
F = os.path.join(os.environ.get("WINDIR", "C:/Windows"), "Fonts") + "/"
if not os.path.exists(F + "segoeui.ttf"):
    sys.exit("This script needs the Windows fonts Segoe UI and Consolas (run it on Windows).")
pdfmetrics.registerFont(TTFont("UI", F + "segoeui.ttf"))
pdfmetrics.registerFont(TTFont("UI-B", F + "segoeuib.ttf"))
pdfmetrics.registerFont(TTFont("UI-I", F + "segoeuii.ttf"))
pdfmetrics.registerFont(TTFont("UI-BI", F + "segoeuiz.ttf"))
pdfmetrics.registerFont(TTFont("Mono", F + "consola.ttf"))
pdfmetrics.registerFont(TTFont("Mono-B", F + "consolab.ttf"))
from reportlab.pdfbase.pdfmetrics import registerFontFamily
registerFontFamily("UI", normal="UI", bold="UI-B", italic="UI-I", boldItalic="UI-BI")
registerFontFamily("Mono", normal="Mono", bold="Mono-B", italic="Mono", boldItalic="Mono-B")

INK = colors.HexColor("#1f2937")
MUTED = colors.HexColor("#6b7280")
ACCENT = colors.HexColor("#2563eb")
LINE = colors.HexColor("#d1d5db")
CODE_BG = colors.HexColor("#f3f4f6")
HEAD_BG = colors.HexColor("#e8eefc")
NOTE_BG = colors.HexColor("#fff7e6")
NOTE_LINE = colors.HexColor("#f59e0b")

body = ParagraphStyle("body", fontName="UI", fontSize=10, leading=14.5, textColor=INK, spaceAfter=6)
small = ParagraphStyle("small", parent=body, fontSize=9, leading=12.5, spaceAfter=0)
cell = ParagraphStyle("cell", parent=small)
cell_head = ParagraphStyle("cellh", parent=small, fontName="UI-B")
h1 = ParagraphStyle("h1", fontName="UI-B", fontSize=18, leading=23, textColor=INK, spaceBefore=4, spaceAfter=10)
h2 = ParagraphStyle("h2", fontName="UI-B", fontSize=12.5, leading=17, textColor=ACCENT, spaceBefore=12, spaceAfter=5)
bullet = ParagraphStyle("bullet", parent=body, leftIndent=14, bulletIndent=3, spaceAfter=3)
code_style = ParagraphStyle("code", fontName="Mono", fontSize=8.6, leading=11.6, textColor=INK)
toc1 = ParagraphStyle("toc1", fontName="UI", fontSize=11, leading=20, textColor=INK)

story = []


class Doc(BaseDocTemplate):
    def __init__(self, path):
        super().__init__(path, pagesize=A4, leftMargin=20 * mm, rightMargin=20 * mm,
                         topMargin=20 * mm, bottomMargin=18 * mm,
                         title="rdm User Guide", author="rdm project",
                         subject="How to install and use rdm")
        frame = Frame(self.leftMargin, self.bottomMargin, self.width, self.height, id="f")
        self.addPageTemplates([
            PageTemplate("cover", [frame], onPage=lambda c, d: None),
            PageTemplate("body", [frame], onPage=self.decorate),
        ])

    def decorate(self, c, d):
        c.saveState()
        c.setFont("UI", 8.5)
        c.setFillColor(MUTED)
        c.drawString(self.leftMargin, 10 * mm, "rdm User Guide")
        c.drawRightString(A4[0] - self.rightMargin, 10 * mm, f"Page {d.page}")
        c.setStrokeColor(LINE)
        c.setLineWidth(0.5)
        c.line(self.leftMargin, 13.5 * mm, A4[0] - self.rightMargin, 13.5 * mm)
        c.restoreState()

    def afterFlowable(self, f):
        if isinstance(f, Paragraph) and f.style.name == "h1":
            text = f.getPlainText()
            self._n = getattr(self, "_n", 0) + 1
            key = "s%d" % self._n
            self.canv.bookmarkPage(key)
            self.canv.addOutlineEntry(text, key, level=0)
            self.notify("TOCEntry", (0, text, self.page, key))


def p(text, style=body):
    story.append(Paragraph(text, style))


def H1(text):
    story.append(PageBreak())
    p(text, h1)


def H2(text):
    p(text, h2)


def bullets(items):
    for it in items:
        story.append(Paragraph(it, bullet, bulletText="\u2022"))
    story.append(Spacer(1, 3))


def code(text):
    pre = Preformatted(text.strip("\n"), code_style)
    t = Table([[pre]], colWidths=[170 * mm])
    t.setStyle(TableStyle([
        ("BACKGROUND", (0, 0), (-1, -1), CODE_BG),
        ("BOX", (0, 0), (-1, -1), 0.5, LINE),
        ("LEFTPADDING", (0, 0), (-1, -1), 8), ("RIGHTPADDING", (0, 0), (-1, -1), 8),
        ("TOPPADDING", (0, 0), (-1, -1), 6), ("BOTTOMPADDING", (0, 0), (-1, -1), 6),
    ]))
    story.append(t)
    story.append(Spacer(1, 7))


def note(text, label="Note"):
    t = Table([[Paragraph(f"<b>{label}:</b> {text}", small)]], colWidths=[170 * mm])
    t.setStyle(TableStyle([
        ("BACKGROUND", (0, 0), (-1, -1), NOTE_BG),
        ("LINEBEFORE", (0, 0), (0, -1), 2.5, NOTE_LINE),
        ("LEFTPADDING", (0, 0), (-1, -1), 9), ("RIGHTPADDING", (0, 0), (-1, -1), 8),
        ("TOPPADDING", (0, 0), (-1, -1), 6), ("BOTTOMPADDING", (0, 0), (-1, -1), 6),
    ]))
    story.append(t)
    story.append(Spacer(1, 8))


def table(head, rows, widths):
    data = [[Paragraph(h, cell_head) for h in head]]
    data += [[Paragraph(c, cell) for c in r] for r in rows]
    t = Table(data, colWidths=[w * mm for w in widths], repeatRows=1)
    t.setStyle(TableStyle([
        ("BACKGROUND", (0, 0), (-1, 0), HEAD_BG),
        ("LINEBELOW", (0, 0), (-1, 0), 0.8, ACCENT),
        ("LINEBELOW", (0, 1), (-1, -1), 0.4, LINE),
        ("VALIGN", (0, 0), (-1, -1), "TOP"),
        ("LEFTPADDING", (0, 0), (-1, -1), 5), ("RIGHTPADDING", (0, 0), (-1, -1), 5),
        ("TOPPADDING", (0, 0), (-1, -1), 4), ("BOTTOMPADDING", (0, 0), (-1, -1), 4),
    ]))
    story.append(t)
    story.append(Spacer(1, 9))


def c(s):
    """Inline code."""
    s = s.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")
    return f'<font name="Mono" size="9">{s}</font>'


# ---------------------------------------------------------------- cover
story.append(Spacer(1, 55 * mm))
p("rdm", ParagraphStyle("t", fontName="UI-B", fontSize=44, leading=50, textColor=ACCENT))
p("User Guide", ParagraphStyle("t2", fontName="UI-B", fontSize=24, leading=30, textColor=INK, spaceAfter=10))
p("Fast, resumable, segmented downloads from the command line and the browser",
  ParagraphStyle("t3", fontName="UI", fontSize=13, leading=18, textColor=MUTED, spaceAfter=30))
cover_rows = [
    ["Version", "0.3.0"],
    ["Platform", "Windows 10/11 (Linux also supported)"],
    ["Programs", f"{c('rdm.exe')}, {c('rdm-host.exe')}, {c('rdm-testserver.exe')}, browser extension"],
    ["Browsers", "Chrome, Edge, Brave, Chromium, Firefox"],
    ["Date", "November 2026"],
]
t = Table([[Paragraph(f"<b>{a}</b>", small), Paragraph(b, small)] for a, b in cover_rows],
          colWidths=[32 * mm, 120 * mm])
t.setStyle(TableStyle([("LINEBELOW", (0, 0), (-1, -1), 0.4, LINE),
                       ("TOPPADDING", (0, 0), (-1, -1), 5), ("BOTTOMPADDING", (0, 0), (-1, -1), 5)]))
story.append(t)

# ---------------------------------------------------------------- contents
from reportlab.platypus.doctemplate import NextPageTemplate
story.append(NextPageTemplate("body"))
story.append(PageBreak())
p("Contents", ParagraphStyle("h1toc", parent=h1))
toc = TableOfContents()
toc.levelStyles = [toc1]
toc.dotsMinLevel = 0
story.append(toc)

# ---------------------------------------------------------------- 1
H1("1. What rdm is")
p("rdm downloads files over HTTP and HTTPS. It splits a file into pieces and fetches them over several "
  "connections at once, which is usually much faster than a browser. If a download is interrupted (you "
  "pause it, the network drops, the PC crashes), rdm continues where it stopped instead of starting over.")
H2("The parts")
table(["Part", "What it is for"], [
    [c("rdm.exe"), "The command-line downloader. You give it a URL; it downloads the file."],
    [c("rdm-host.exe"), "The connector between your browser and the download engine. The browser starts it; you only run it once to install."],
    ["Browser extension", "Catches downloads in Chrome/Edge/Brave and sends them to rdm, with your login cookies, so files behind a login work too."],
    [c("rdm-testserver.exe"), "A local test server for trying out speed and resume without the internet."],
], [42, 128])
H2("What it does for you")
bullets([
    "<b>Several connections per file</b>, and the number adapts to what the server and your line can handle.",
    "<b>Pause and resume</b>, even after a crash or a reboot.",
    "<b>Automatic retries</b> when a connection drops or stalls. Only the broken piece is fetched again. "
    "If the network goes down altogether (a router restart, a Wi-Fi drop), rdm keeps trying for 30 minutes "
    "and carries on when it comes back.",
    "<b>Checks</b>: the file size always, and the SHA-256 hash if you give it one.",
    "<b>Safety</b>: file names from servers are cleaned, files never land outside the chosen folder, and "
    "local-network addresses are blocked unless you allow them.",
])

# ---------------------------------------------------------------- 2
H1("2. Install")
H2("What you need")
bullets([
    "Windows 10 or 11.",
    f"The Rust toolchain (from {c('https://rustup.rs')}). Check with {c('cargo --version')}.",
    "For browser use: Chrome, Edge, Brave or Chromium.",
])
note(f"<b>Easiest:</b> double-click {c('install.cmd')} in the project folder. It builds rdm, installs it and "
     "connects the browser (section 7). The steps below are the manual way.", label="Tip")
H2("Build")
p("Open PowerShell and run:")
code(r"""
cd D:\rdm
cargo build --release
""")
p(f"The programs are now in {c(r'D:\rdm\target\release')}. Run the build again after "
  "every code update.")
H2("Optional: a short name")
p(f"So you can type {c('rdm')} instead of the full path, add a shortcut for the current window:")
code(r"""
Set-Alias rdm "D:\rdm\target\release\rdm.exe"
""")
p(f"Or, to make it permanent, add {c(r'D:\rdm\target\release')} to your PATH "
  "(Start menu: <i>Edit environment variables for your account</i>, then <i>Path</i>, then <i>New</i>). "
  "The rest of this guide writes just " + c("rdm") + ".")

# ---------------------------------------------------------------- 3
H1("3. Command line: first download")
code(r"""
rdm https://proof.ovh.net/files/10Mb.dat -o D:\Downloads
""")
p("While it runs, one line shows the progress:")
code("""
 40.1%  4.0 MiB / 10.0 MiB  3.4 MiB/s  7 conn  ETA 1s
""")
table(["Field", "Meaning"], [
    ["40.1%", "How much is done"],
    ["4.0 MiB / 10.0 MiB", "Downloaded so far / total size"],
    ["3.4 MiB/s", "Current speed"],
    ["7 conn", "Connections currently transferring"],
    ["ETA 1s", "Estimated time left"],
], [45, 125])
p("When it finishes, it prints the full path of the saved file.")
H2("Pause and resume")
bullets([
    f"Press <b>Ctrl-C</b> to pause. Two files stay in the folder: {c('name.part')} (the data so far) and "
    f"{c('name.part.rdm')} (which pieces are done).",
    "Run <b>exactly the same command</b> again to resume. Keep the same URL, folder and " + c("-n") +
    " name; the connection count may change.",
    f"When the download completes, {c('.part')} is renamed to the real name and the {c('.part.rdm')} file is removed.",
    "<b>If the link has expired</b> by the time you resume (many sites issue links that stop working after "
    "a few hours), get a new link from the website and run the command with the <b>new link</b>. When it "
    "serves the same file, rdm continues where it stopped. You can also do this in the download manager "
    "(section 6) with the <b>/link</b> command.",
])
note("Resume across runs needs the server to identify the file version (an ETag or Last-Modified header). "
     "Almost all file servers do. If one does not, rdm starts that file over rather than risk mixing two versions.")

# ---------------------------------------------------------------- 4
H1("4. Command line: all options")
p(f"Form: {c('rdm [OPTIONS] <URL>')}")
table(["Option", "What it does", "Default"], [
    [c("<URL>"), "The file to download (http or https only). Leave it out to open the download manager (section 6)", "none"],
    [c("-o, --output-dir <PATH>"),
     f"Folder to save into, or a full file path ({c(r'D:\Games\setup.rar')}). Also accepted: "
     f"{c('--output')}, {c('--dir')}, {c('--path')}, {c('-d')}. Missing folders are created.",
     "current folder"],
    [c("-n, --name <NAME>"), "Save under this name instead of the server's (still cleaned)", "server's name"],
    [c("-c, --connections <N>"), "Connections to start with", "4"],
    [c("--max-connections <N>"), "Most connections it may grow to", "16"],
    [c("--sha256 <HEX>"), "Expected SHA-256 hash; the file is kept only if it matches", "off"],
    [c("--limit <RATE>"), f"Speed limit in bytes per second: {c('500K')}, {c('2M')}, {c('1G')}", "none"],
    [c("--sequential"), "Download front to back so a video can play while downloading", "off"],
    [c("--no-adaptive"), "Keep the connection count fixed", "adaptive on"],
    [c("--no-steal"), "Don't let idle connections take over work from slow ones", "stealing on"],
    [c("--allow-private"), f"Allow {c('localhost')} and LAN addresses (192.168.x.x, 10.x.x.x, ...)", "blocked"],
    [c("--stall-timeout <SECS>"), "Seconds without data before a connection is dropped and retried", "30"],
    [c("--retry-for <MINUTES>"), "How long to keep retrying while the network is down before giving up. "
                                  "Progress is kept either way", "30"],
    [c("--max-size <BYTES>"), "Refuse files larger than this", "no limit"],
    [c("-q, --quiet"), "No progress output", "off"],
    [c("-v, --verbose"), f"Log engine activity to the screen; {c('-vv')} for more", "off"],
    [c("-h, --help"), "Show help", ""],
    [c("-V, --version"), "Show version", ""],
], [50, 92, 28])

# ---------------------------------------------------------------- 5
H1("5. Command line: examples")
H2("Basic")
code(r"""
# Into the current folder
rdm https://proof.ovh.net/files/10Mb.dat

# Into a chosen folder
rdm https://proof.ovh.net/files/100Mb.dat -o D:\Downloads

# Under your own file name
rdm https://proof.ovh.net/files/100Mb.dat -o D:\Downloads -n test.bin

# Or give the full file path in one go (quotes needed when there are spaces)
rdm https://proof.ovh.net/files/100Mb.dat -o "D:\My Games\test.bin"
""")
note("A path counts as a file when it already exists as a file, or doesn't exist yet and ends in an "
     f"extension like {c('.rar')} or {c('.iso')}. An existing file is never overwritten: rdm saves "
     f"{c('name (1).ext')} next to it. To force a folder whose name contains a dot, end it with {c(chr(92))}.")
H2("Faster")
code(r"""
# Start with 8 connections
rdm https://proof.ovh.net/files/1Gb.dat -o D:\Downloads -c 8

# Start with 16, allow up to 32
rdm https://proof.ovh.net/files/1Gb.dat -c 16 --max-connections 32

# Fixed 8 connections, no automatic tuning (for speed comparisons)
rdm https://proof.ovh.net/files/1Gb.dat -c 8 --no-adaptive --no-steal
""")
H2("Speed limit")
code(r"""
rdm https://proof.ovh.net/files/100Mb.dat --limit 2M          # at most 2 MB/s
rdm https://proof.ovh.net/files/100Mb.dat --limit 500K -q     # 500 KB/s, silent
""")
H2("Verify a checksum")
p(f"Linux images and many installers publish SHA-256 hashes (often in a file called {c('SHA256SUMS')}). "
  "Copy the hash and pass it in. If it doesn't match, the file is not kept.")
code(r"""
rdm <ISO link> -o D:\Downloads -c 8 --sha256 <hash from the website>
""")
H2("Watch a video while it downloads")
code(r"""
rdm https://example.com/video.mp4 -o D:\Videos --sequential
""")
H2("From your own PC or network")
code(r"""
rdm http://192.168.1.10/backup.zip -o D:\Backups --allow-private
""")
H2("Large or slow servers")
code(r"""
rdm https://example.com/file.zip --max-size 2147483648     # refuse files over 2 GB
rdm https://example.com/file.zip --stall-timeout 120       # be patient with slow servers
""")
H2("Several files")
code(r"""
# A list in the command
$urls = @(
  "https://proof.ovh.net/files/10Mb.dat",
  "https://proof.ovh.net/files/100Mb.dat"
)
foreach ($u in $urls) { rdm $u -o D:\Downloads -c 8 }

# One URL per line in a text file
Get-Content D:\urls.txt | ForEach-Object { rdm $_ -o D:\Downloads -c 8 }
""")
H2("When something goes wrong")
code(r"""
rdm https://proof.ovh.net/files/100Mb.dat -v      # shows retries, redirects, connection changes
rdm https://proof.ovh.net/files/100Mb.dat -vv     # even more detail
""")
note("Links that need you to be logged in to a site won't work from the command line, because rdm doesn't "
     "have your browser's cookies there. Use the browser extension for those (next section).", "Tip")


# ---------------------------------------------------------------- 6
H1("6. Download manager")
p(f"Run {c('rdm')} on its own, without a link, to open the download manager. It works like a chat: you "
  "type at the prompt at the bottom, and what happens scrolls by above it. The downloads in progress sit in "
  "a live panel just above the prompt.")
code(r"""
+------------------------------------------------+
| * Welcome to rdm  v0.3.0                       |
|                                                |
| Paste a link and press Enter to download it.   |
| Type / for commands, /help for keys.           |
|                                                |
| saving to E:\New folder                        |
+------------------------------------------------+

> https://site.example/d/big.iso?token=...
* #2 Connecting to site.example

* #2 Downloading big.iso (4.0 GiB)
  `- into E:\New folder

> /resume 1
x #1 debian-13-dvd-1.iso: the link has expired or access was denied (HTTP 403)
  `- The link has probably expired. Your progress is kept.
     Get a new link from the website, then: /link 1 <new link>

 Downloads | 1 active | 6.1 MiB/s ------------------------------------------------------
= #1   debian-13-dvd-1.iso  #########...  78.4%  19.9 / 23.6 GiB              link expired
* #2   big.iso              ###.........  21.0%  860 MiB / 4.0 GiB  6.1 MiB/s  downloading
+--------------------------------------------------------------------------------------+
|> Paste a link to download, or type / for commands                                    |
+--------------------------------------------------------------------------------------+
 ? for shortcuts | / for commands                     E:\New folder | 8 conn | no limit
""")
p("<b>To download something, paste its link and press Enter.</b> It goes into the folder shown at the bottom "
  f"right. To use another folder for one download, put it after the link: {c(r'https://site.example/f.zip D:\Games')}.")
p(f"Everything else is a command that starts with {c('/')}. Type {c('/')} and a menu of commands appears; keep "
  "typing to narrow it down, use Up and Down to choose, and Tab to fill it in.")
p(f"Every download has a number ({c('#1')}, {c('#2')}, ...). Commands take that number, or act on the obvious "
  f"download when you leave it out: {c('/pause')} with one download running pauses that one.")
H2("Commands")
table(["Command", "What it does"], [
    [f"<i>a link</i> {c('[folder]')}", f"Download it ({c('/get')} does the same)"],
    [c("/list"), "List all downloads, finished ones included"],
    [c("/pause [#|all]"), "Pause a download"],
    [c("/resume [#|all]"), "Resume a paused or failed download"],
    [c("/link [#] <new link>"), "Give a download a fresh link and continue it. For expired links"],
    [c("/delete <#>"), "Delete a download and its partial file. Asks first. A finished file is kept"],
    [c("/forget <#>"), "Remove a download from the list, keeping its files"],
    [c("/prune"), "Remove finished downloads from the list"],
    [c("/open [#]"), "Open the download's folder in Explorer"],
    [c("/dir [folder]"), "Show or set the folder for new downloads"],
    [c("/limit [rate|off]"), f"Show or set the speed limit for new downloads, e.g. {c('2M')}"],
    [c("/limit <#> <rate|off>"), f"Change the speed of one download right now, e.g. {c('/limit 3 2M')}"],
    [c("/max [n|off]"), "How many downloads run at once (3 unless you change it). The rest wait their turn"],
    [c("/move <#> <place>"), "Reorder the queue: top, bottom, up, down or a number"],
    [c("/service [on|off]"), "Go on downloading with rdm and the browser closed"],
    [c("/schedule [rule|off]"), f"When downloads run, e.g. {c('/schedule run 23:00-07:00')}"],
    [c("/site [site] [setting]"), f"Settings for one site, e.g. {c('/site example.com connections 2')}"],
    [c("/notify [on|off]"), "Desktop notifications when a download ends"],
    [c("/clipboard [on|off]"), f"Offer links you copy. {c('off')} stops rdm looking at the clipboard"],
    [c("/update"), "Install a newer rdm now"],
    [c("/update auto on"), "Install updates by themselves (off unless you turn it on)"],
    [c("/connections [n]"), "Show or set connections for new downloads"],
    [c("/clear"), "Clear the log (the rdm header stays)"],
    [c("/help"), "Show the commands and keys"],
    [c("/quit"), "Pause running downloads and exit. They go on the next time"],
], [52, 118])
p(f"Short forms work too: {c('/pa 1')} is {c('/pause 1')}, and {c('/rm')}, {c('/ls')}, {c('/retry')} and "
  f"{c('/exit')} are aliases.")
H2("Keys")
table(["Key", "What it does"], [
    ["Enter", "Run the line"],
    ["Tab", "Complete a command from the menu, or take the copied link offered in the prompt"],
    ["Up / Down", "Choose from the menu, or go back through earlier lines"],
    ["PgUp / PgDn", "Scroll the log. Ctrl-End jumps back to the bottom"],
    ["Ctrl-Up / Ctrl-Down", "Scroll the downloads panel when it lists more than six"],
    ["Mouse wheel", "Scroll the log, downloads or command menu under the pointer"],
    ["Shift-drag", "Select text to copy (the mouse is used for scrolling)"],
    ["Esc", "Close the menu, or clear the line"],
    ["Ctrl-U / Ctrl-W", "Clear the line / delete the last word"],
    ["Ctrl-L", "Clear the log (the rdm header stays)"],
    ["Ctrl-C", "Clear the line. Press it twice on an empty line to quit; running downloads are paused first"],
    ["?", "Show help (on an empty line)"],
], [36, 134])
H2("When a link expires")
bullets([
    "The log says so and shows the command to use, for example "
    f"{c('/link 1 <new link>')}.",
    "Open the page you downloaded from again and copy the new download link.",
    f"Type {c('/link 1')} followed by the new link, or just {c('/link')} and the link if only one download needs it.",
    "rdm checks that the new link serves the same file (same name and size, and the same version reported by "
    "the server) and continues from where it stopped. If it's a different file, rdm starts it fresh and "
    "leaves the old partial file alone.",
])
H2("Working unattended")
bullets([
    f"<b>Background service.</b> {c('/service on')} moves the downloading to a small background program, for the "
    f"manager and the browser. Closing them changes nothing. {c('/service login on')} also starts it when you log "
    f"in; {c('/service off')} ends it. In a terminal: {c('rdm daemon start')}, {c('stop')} and {c('status')}.",
    f"<b>Schedule.</b> {c('/schedule run 23:00-07:00')} downloads only at night, "
    f"{c('/schedule pause 09:00-17:00 weekdays')} not during work, and {c('/schedule limit 1M 18:00-22:00')} "
    f"slower in the evening. {c('/schedule')} lists the rules, {c('/schedule off')} removes them.",
    f"<b>One site.</b> {c('/site example.com connections 2')} keeps rdm to two connections for a site that blocks "
    f"more. {c('limit 2M')} and {c('dir D:/Folder')} set its speed and folder.",
])
H2("Good to know")
bullets([
    "Downloads that were running or waiting when you closed rdm or shut down the PC go on when you open it "
    "again. Ones you paused stay paused.",
    "Paste several links on lines of their own and rdm offers to download them all. In a terminal, "
    f"{c('rdm -i links.txt')} downloads every link in a file.",
    "The panel's markers: a spinner means downloading here, two bars paused, an exclamation mark link "
    "expired, a cross failed, and a diamond running somewhere else. The status word at the end of each row "
    "says the same in words.",
    "Downloads from the browser extension show here too, marked <b>in browser</b>, and each new one is "
    f"announced in the log (<i>From the browser: …</i>). Pause them from the browser popup; once paused, "
    f"{c('/resume')} can continue them here.",
    "To paste, right-click or press Ctrl-V (Ctrl-Shift-V in some terminals).",
    "When you copy a download link, the prompt offers it: press Tab to put it on the line, then Enter. If "
    "one download is waiting for a new link, Tab fills in the command to continue it.",
    "Downloads from the browser can be paused, resumed, slowed and deleted here too. Resuming goes to the "
    "browser first when it is open, because only the browser has your login for the site.",
    f"The folder, speed limit and connection count you set are remembered. Command-line options win for that "
    f"session: {c(r'rdm -o D:\Games --limit 2M')}.",
])
note(f"The download list is saved in {c(r'%APPDATA%\rdm\downloads.json')}. It holds the full links, which can "
     "include access tokens, so it is kept in your private settings folder. On screen, links are shown without "
     "their tokens. A download can run in only one rdm window at a time.")

# ---------------------------------------------------------------- 7
H1("7. Browser: set up")
p("Two steps, each done once.")
H2("Step 1: Install the engine")
p(f"In the project folder, double-click {c('install.cmd')}. Or, in PowerShell:")
code(r"""
cd D:\rdm
powershell -ExecutionPolicy Bypass -File .\install.ps1
""")
p("It does everything that used to be manual:")
bullets([
    "builds rdm (the first build takes a few minutes; it says where to get Rust if it's missing),",
    f"copies {c('rdm.exe')} and {c('rdm-host.exe')} to {c(r'%LOCALAPPDATA%\rdm\bin')},",
    "<b>adds</b> that folder to your PATH. It never replaces the existing PATH,",
    "registers the connector for Chrome/Brave, Edge and Chromium in your user registry (no admin rights needed),",
    f"creates the settings file {c(r'%APPDATA%\rdm\host.json')} if it doesn't exist, and opens the "
    f"{c('extension')} folder for the next step.",
])
note(f"The browser runs the installed copy, so rebuilding or moving the project folder no longer breaks it. "
     f"After updating rdm, run the installer again. {c('install.cmd -Uninstall')} removes it all again; "
     "downloads and settings are kept.")
H2("Step 2: Load the extension")
bullets([
    f"Open {c('chrome://extensions')} (Edge: {c('edge://extensions')}, Brave: {c('brave://extensions')}).",
    "Turn on <b>Developer mode</b> (top-right; in Edge, in the left sidebar).",
    f"Click <b>Load unpacked</b> and choose the folder {c(r'D:\rdm\extension')}.",
    "A <b>Set up rdm</b> page opens. It checks every few seconds and turns green when the engine answers.",
    "Optional: click the puzzle-piece icon in the toolbar and pin <b>rdm</b>.",
    f"<b>Firefox:</b> open {c('about:debugging')}, click <b>This Firefox</b>, then <b>Load Temporary "
    f"Add-on</b>, and choose {c('manifest.json')} in the {c('extension-firefox')} folder the installer names. "
    "Firefox keeps an unsigned add-on only until it closes, so load it again next time.",
])
p(f"The toolbar popup then shows something like {c(r'engine 0.3.0 · saving to C:\Users\you\Downloads')}. "
  "If it says <b>engine not connected</b>, click <b>Open setup</b> in the popup, or see section 10.")

# ---------------------------------------------------------------- 7
H1("8. Browser: everyday use")
table(["To do this", "Do this"], [
    ["Download normally", "Click any download link. The browser's own download is cancelled and rdm takes over."],
    ["Send a link with a speed", "Click the rdm icon, paste the link, pick a speed (full speed, 10 MiB/s down to "
                                 "100 KiB/s, or <b>Custom…</b> such as 750K or 3M) and press <b>Download</b>."],
    ["Right-click a link", "Choose <b>Download with rdm</b>, then <b>Download (default speed)</b>, "
                           "<b>At full speed</b>, or a <b>Limit to …</b> speed."],
    ["Change the speed of a download", "Use the speed list on its entry in the popup: before it starts, while "
                                       "it runs, or while it's paused. It takes effect at once, without dropping "
                                       "any connection."],
    ["Choose the download folder", "<b>Settings &gt; Download folder &gt; Change…</b> opens a Windows folder window. The "
                                   "folder you pick becomes the default. The setup page has the same button."],
    ["Save one download elsewhere", "Under <b>Save to</b> in the popup, pick a folder, or <b>Choose another "
                                    "folder…</b> to add one. Picked folders are remembered."],
    ["See it in the rdm window", "Click <b>Open rdm</b> in the popup. Browser downloads show there as "
                                 "<b>in browser</b>. Tick <b>Open the rdm window when a download starts</b> "
                                 "under Settings to open it each time."],
    ["Set a default speed", "<b>Default speed</b> in the popup. It applies to downloads taken over from the "
                            "browser and to <b>Download (default speed)</b>."],
    ["See progress", "Click the rdm icon. Each download shows a bar, size, speed and connections. "
                     "The icon's badge counts active downloads."],
    ["Pause / resume / cancel", "Use the <b>Pause</b>, <b>Resume</b> and <b>Cancel</b> buttons in the popup. "
                                "Cancel deletes the partial file."],
    ["Remove finished entries", "Click <b>Clear finished</b>, or <b>Remove</b> on one entry. The file itself stays."],
    ["Let the browser download instead", "Untick <b>Take over browser downloads</b>. The right-click menu still works."],
], [52, 118])
H2("Good to know")
bullets([
    "Files go to your rdm download folder (by default your Windows Downloads folder), not the browser's own "
    "download folder. Change it in the popup or in the settings file (section 9).",
    "The popup closes when the folder window opens; that's normal. Open it again and your choice is there.",
    "If rdm isn't running or installed, downloads simply stay in the browser.",
    "When you close the browser, running downloads pause and save their progress. Click <b>Resume</b> later.",
    "At most 3 downloads run at once by default; the others show <b>Queued</b> and start when a slot frees.",
    "Incognito/private-window downloads are left to the browser.",
    f"{c('blob:')} and {c('data:')} downloads (files a page generates itself) are left to the browser.",
])
H2("Privacy and safety")
bullets([
    "Only this extension can start the connector; the browser enforces it.",
    "Your cookies are sent only to the site they belong to. They are never sent to another site a link redirects to, "
    "and never written to disk.",
    "Web pages can trigger downloads, so addresses on your own network stay blocked unless you allow them.",
    "Files are saved only to the download folder or to folders you picked in the Windows folder window. "
    "A web page can't choose where a file lands.",
    "Server-suggested file names are cleaned and can never point outside the chosen folder.",
    "The same file can't be downloaded twice at once into the same folder; the second request is refused "
    "so the two can't corrupt each other.",
])

# ---------------------------------------------------------------- 8
H1("9. Browser: settings")
p(f"The settings live in {c(r'%APPDATA%\rdm\host.json')}. Open it with:")
code(r"""
notepad $env:APPDATA\rdm\host.json
""")
code(r"""
{
  "downloadDir": "C:\\Users\\you\\Downloads",
  "connections": 8,
  "maxConnections": 16,
  "maxJobs": 3,
  "rateLimit": null,
  "allowPrivate": false,
  "folders": ["D:\\Games"]
}
""")
table(["Setting", "Meaning", "Default"], [
    [c("downloadDir"), "Where downloaded files go. Write each backslash twice.", "your Downloads"],
    [c("connections"), "Connections each download starts with", "8"],
    [c("maxConnections"), "Most connections a download may grow to", "16"],
    [c("maxJobs"), "Downloads that run at the same time; the rest wait", "3"],
    [c("rateLimit"), f"Total speed limit in bytes per second, e.g. {c('2000000')}; {c('null')} for none", "null"],
    [c("allowPrivate"), f"{c('true')} allows localhost and LAN addresses", "false"],
    [c("folders"), "Other folders you picked in the folder window, newest first (up to 8). Downloads may go only "
                   f"to {c('downloadDir')} or one of these.", "[]"],
], [36, 104, 30])
p("The popup's <b>Change…</b> and <b>Choose another folder…</b> edit <b>downloadDir</b> and <b>folders</b> for you. "
  "You may leave out any setting to use its default. A misspelled setting name is treated as an error, "
  "so typos don't go unnoticed.")
p("Changes apply the next time the browser starts the connector. To apply them right away, turn the extension "
  f"off and on again in {c('chrome://extensions')}.")

# ---------------------------------------------------------------- 9
H1("10. Troubleshooting")
table(["Problem", "Fix"], [
    ["Popup says <b>engine not connected</b> or <i>Specified native messaging host not found</i>",
     f"Run {c('install.cmd')} again, then click <b>retry</b> in the popup (or wait for the setup page to turn green)."],
    ["<i>Access to the specified native messaging host is forbidden</i>",
     f"The extension ID differs from the allowed one. Run {c('rdm-host.exe install --extension-id <ID>')} "
     "with the ID shown on the extension's card."],
    ["<i>Native host has exited</i>",
     f"Usually a mistake in {c('host.json')}. Fix it, or delete the file to go back to defaults."],
    ["Download fails with <i>blocked by network policy</i>",
     f"The address is on your own network. Use {c('--allow-private')} (command line) or "
     f"{c('\"allowPrivate\": true')} (browser) if you trust it."],
    ["A download stays in the browser although rdm is connected",
     "It answers a form you submitted. rdm can't repeat the form's data, so the browser keeps it. "
     "Private-window downloads and files a page generates itself stay in the browser too."],
    ["The saved file is a web page instead of the real file",
     "The site needs something rdm didn't send (usually a login). In Firefox, allow the add-on access to "
     "all websites so it can pass your login on; otherwise untick <b>Take over browser downloads</b>."],
    ["<i>the link has expired or access was denied</i>",
     "The link expired. Your progress is kept: get a new link from the website and run the same command "
     "with it, or type <b>/link &lt;#&gt; &lt;new link&gt;</b> in the download manager."],
    ["<i>already running in another rdm window</i> or <i>this file is already downloading</i>",
     "That download is running elsewhere (another rdm window, or the browser). Pause it there, or use that window."],
    ["<i>that folder isn't allowed</i>",
     "Pick the folder with <b>Choose another folder…</b> in the popup first."],
    ["Popup says <i>the rdm engine is outdated</i>",
     f"Speed changes and folders need the new engine. Run {c('install.cmd')} again, then reload the extension."],
    ["A speed change seems to do nothing",
     f"Usually an outdated engine: see the row above. A browser still running an old {c('rdm-host.exe')} uses it "
     "until the extension is reloaded."],
    ["<b>cargo build</b> fails with <i>Access is denied</i> on rdm-host.exe",
     f"The browser is running {c('rdm-host.exe')} from the build folder. Run {c('install.cmd')} once: the browser "
     "then uses its own installed copy and builds are never blocked again."],
    ["<i>checksum mismatch</i>", "The file differs from the published hash. Check that you copied the right hash, then download again."],
    ["<i>not enough disk space</i>", "Free up space on the target drive, or choose another folder."],
    ["<i>waiting to retry (try 12, next in 45s)</i>",
     "The network is down or the server stopped answering. rdm keeps trying for 30 minutes "
     f"({c('--retry-for')} changes that) and continues by itself. Nothing is lost."],
    ["Download restarts from 0% after resuming",
     "The file changed on the server, or the server doesn't identify file versions. rdm restarts to avoid a corrupted file."],
    ["You want to see what the extension is doing",
     f"In {c('chrome://extensions')}, click <b>service worker</b> on the rdm card to open its console."],
], [62, 108])

# ---------------------------------------------------------------- 10
H1("11. Other commands")
H2("rdm update")
table(["Command", "What it does"], [
    [c("rdm update"), "Downloads the latest release, checks it against the release's SHA-256 sums, and replaces "
                      "rdm, rdm-host and the installed extension folders"],
    [c("rdm update --check"), "Only says whether a newer version exists"],
], [75, 95])
p("Once a day the download manager, or the browser connector when the browser starts it, looks for a newer "
  "version. By default the manager and the browser popup say so, and /update or the popup's Install button installs it. With /update auto on, the newer version "
  "installs by itself; running programs carry on with the old version until they next start, and downloads are "
  "not interrupted. The extension folder is updated too, and an extension loaded with Load unpacked reloads "
  "itself with the new files once no download is running. An rdm built from source is not replaced; update the "
  "source and run install.cmd.")
H2("rdm-host.exe")
table(["Command", "What it does"], [
    [c("rdm-host.exe install"), "Registers the connector for Chrome, Edge, Brave and Chromium"],
    [c("rdm-host.exe install --extension-id <ID>"), "Same, but allows another extension ID (repeat to allow several)"],
    [c("rdm-host.exe uninstall"), "Removes the registration; keeps the settings file"],
    [c("rdm-host.exe --help"), "Shows usage and the settings file location"],
    [c("rdm-host.exe --version"), "Shows the version"],
], [75, 95])
table(["Environment variable", "What it does"], [
    [c("RDM_HOST_CONFIG=<path>"), "Use a different settings file"],
    [c("RDM_LOG=info"), f"More logging ({c('debug')} for even more). Chrome shows it when started with {c('--enable-logging')}."],
], [55, 115])
H2("rdm-testserver.exe (local test server)")
p(f"Serves a generated test file at {c('http://127.0.0.1:<port>/file')} and prints its SHA-256 hash.")
table(["Option", "What it does", "Default"], [
    [c("--port <N>"), "Port to listen on", "8080"],
    [c("--size <SIZE>"), f"File size: {c('500M')}, {c('1G')}", "100M"],
    [c("--throttle <RATE>"), "Speed limit for each connection", "none"],
    [c("--uneven <RATES>"), f"A different speed per connection, e.g. {c('8M,8M,512K')}", "off"],
    [c("--no-ranges"), "Act like a server that can't send parts of a file (forces one connection)", "off"],
], [42, 100, 28])
code(r"""
# Window 1
rdm-testserver.exe --size 1G --throttle 5M
# Window 2: 8 connections should be about 8 times faster than 1
rdm http://127.0.0.1:8080/file --allow-private -c 8 --sha256 <hash printed in window 1>
""")
H1("12. For developers")
p("Run these in the project folder, " + c(r"D:\rdm") + ".")
table(["Command", "What it does"], [
    [c("cargo build --release"), "Builds all programs"],
    [c("cargo test --workspace"), "Runs all the tests (about a minute)"],
    [c("cargo test -p rdm-host"), f"Tests one part ({c('rdm-core')}, {c('rdm-cli')}, {c('rdm-host')})"],
    [c("$env:RDM_CRASH_ITERS=100; cargo test -p rdm-cli --test crash -- --nocapture"),
     "Crash test: kills rdm at random moments and checks every resume ends with a correct file"],
    [c("cargo test --release -p rdm-core --test perf -- --ignored --nocapture --test-threads=1"),
     "Speed benchmarks"],
    [c("cargo fmt --all"), "Formats the code"],
    [c("cargo clippy --workspace --all-targets -- -D warnings"), "Lint check, as run by CI"],
], [92, 78])

# ---------------------------------------------------------------- 11
H1("13. Uninstall and limitations")
H2("Uninstall")
code(r"""
.\target\release\rdm-host.exe uninstall
""")
p(f"Then click <b>Remove</b> on the rdm card in {c('chrome://extensions')}. The settings file "
  f"{c(r'%APPDATA%\rdm\host.json')} is kept; delete it if you want. To remove everything, delete the project folder.")
H2("Known limitations")
bullets([
    "Downloads that answer a submitted form (POST) stay with the browser.",
    "In Firefox the extension is a temporary add-on until it is published on addons.mozilla.org.",
    "macOS is not tested.",
    "A server that can't send parts of a file gets one connection, and that download restarts from zero if interrupted.",
    "A server that doesn't report the file size can't be resumed after rdm exits.",
    "Links that need a login work only through the browser extension.",
])

class Doc2(Doc):
    def beforeDocument(self):
        # multiBuild lays the document out more than once; restart the
        # bookmark counter each time so keys match between passes.
        self._n = 0


doc = Doc2(OUT)
doc.multiBuild(story)
print("wrote", OUT)
