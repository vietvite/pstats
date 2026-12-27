//! The panel under the menu bar: a row for each stat, the detail view of one, and the processes of one
//! app in it.
use std::cell::Cell;
use std::time::Instant;

use objc2::rc::Retained;
use objc2::{AnyThread, DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;

use super::draw::*;
use super::{App, View, with_app};
use crate::format::{percent, rate};
use crate::history::{History, WINDOW};
use crate::monitor::*;
use crate::processes::{self, ProcessList, TOP, Usage, busiest};

const WIDTH: f64 = 420.0;
const PAD: f64 = 10.0;
const INSET: f64 = 14.0;
const ROW: f64 = 84.0;
const GAP: f64 = 6.0;
const BUTTON: f64 = 30.0;
const FULL: f64 = WIDTH - 2.0 * PAD;
const METER: f64 = 46.0;
const CHART: f64 = 164.0;
const CORES: f64 = 66.0;
const LINE: f64 = 25.0;
/// The top of the first card under the title.
const TOP_CARD: f64 = 2.0 * PAD + BUTTON - 2.0;
/// The card at the top of an app's view.
const HEAD: f64 = 60.0;
/// The most processes shown for one app.
const PROCESSES: usize = 20;
/// The right edge of the numbers in a list whose rows open something.
const ARROW: f64 = 16.0;

pub struct Ivars {
    /// The pointer, while it is over the panel.
    pointer: Cell<Option<NSPoint>>,
    /// The top of the list card, when there is one.
    list: Cell<Option<f64>>,
    /// One see-through button over each row, in the order of `ALL`, for clicks, keys and VoiceOver.
    rows: Vec<Retained<NSButton>>,
    /// The same over each line of the app list.
    apps: Vec<Retained<NSButton>>,
    back: Retained<NSButton>,
    /// Settings and Quit.
    footer: [Retained<NSButton>; 2],
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ivars]
    pub struct PanelView;

    impl PanelView {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, e: &NSEvent) {
            self.point_at(Some(self.convertPoint_fromView(e.locationInWindow(), None)));
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _: &NSEvent) {
            self.point_at(None);
        }

        #[unsafe(method_id(accessibilityLabel))]
        fn accessibility_label(&self) -> Option<Retained<NSString>> {
            let mut label = None;
            with_app(|a| label = Some(NSString::from_str(&spoken(a))));
            label
        }

        #[unsafe(method(drawRect:))]
        fn draw(&self, _: NSRect) {
            with_app(|a| {
                let chart = Charts { history: &a.ivars().history.borrow(), now: Instant::now(), pointer: self.ivars().pointer.get() };
                let apps = a.ivars().apps.borrow();
                match &*a.ivars().view.borrow() {
                    View::Rows => draw_rows(a, &chart),
                    View::Detail(monitor) => draw_detail(&chart, *monitor, apps.as_deref()),
                    View::App(monitor, name) => draw_app(monitor.processes(), name, find(apps.as_deref(), name)),
                }
            });
        }
    }
);

impl PanelView {
    pub fn new(app: &App) -> Retained<Self> {
        let mtm = app.mtm();
        let button = |title: &str, action| unsafe {
            NSButton::buttonWithTitle_target_action(&NSString::from_str(title), Some(app), Some(action), mtm)
        };
        let cover = |action, place: usize| {
            let b = button("", action);
            b.setTransparent(true);
            b.setTag(place as isize);
            b
        };
        let rows = ALL.iter().enumerate().map(|(i, m)| {
            let b = cover(sel!(openDetail:), i);
            b.setAccessibilityLabel(Some(&NSString::from_str(&format!("{} details", m.name()))));
            b
        }).collect();
        let quit = button("Quit", sel!(quit:));
        quit.setKeyEquivalent(ns_string!("q"));
        quit.setKeyEquivalentModifierMask(NSEventModifierFlags::Command);
        let this = Self::alloc(mtm).set_ivars(Ivars {
            pointer: Cell::new(None),
            list: Cell::new(None),
            rows,
            apps: (0..TOP).map(|i| cover(sel!(openApp:), i)).collect(),
            back: button("", sel!(goBack:)),
            footer: [button("Settings", sel!(openSettings:)), quit],
        });
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
        let iv = this.ivars();
        iv.rows.iter().chain(&iv.apps).chain([&iv.back]).chain(&iv.footer).for_each(|b| this.addSubview(b));
        let options = NSTrackingAreaOptions::MouseMoved | NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveAlways | NSTrackingAreaOptions::InVisibleRect;
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(NSTrackingArea::alloc(), NSRect::ZERO, options, Some(&this), None)
        };
        this.addTrackingArea(&area);
        this.setAccessibilityElement(true);
        this
    }

    pub fn is_pointing_at_list(&self) -> bool {
        self.ivars().pointer.get().zip(self.ivars().list.get()).is_some_and(|(p, top)| p.y >= top)
    }

    pub fn point_at(&self, p: Option<NSPoint>) {
        self.ivars().pointer.set(p);
        self.setNeedsDisplay(true);
    }

    /// Puts the buttons in place for the current view and returns the size it needs.
    pub fn arrange(&self, app: &App) -> NSSize {
        let (iv, view, apps) = (self.ivars(), app.ivars().view.borrow(), app.ivars().apps.borrow());
        let (is_rows, rows) = (matches!(*view, View::Rows), rows(app));
        for (b, m) in iv.rows.iter().zip(ALL) {
            place(b, rows.iter().find(|(r, _)| is_rows && r.id() == m.id()).map(|(_, r)| *r));
        }
        iv.footer.iter().for_each(|b| b.setHidden(!is_rows));
        iv.back.setHidden(is_rows);
        let list = match &*view {
            View::Rows => None,
            View::Detail(m) => Some(list_top(&m.detail(app.ivars().history.borrow().latest()))),
            View::App(..) => Some(TOP_CARD + HEAD + 8.0),
        };
        iv.list.set(list);
        let mut shown = busiest(apps.as_deref().unwrap_or_default());
        for (i, b) in iv.apps.iter().enumerate() {
            let line = list.filter(|_| matches!(*view, View::Detail(_))).zip(shown.next());
            place(b, line.map(|(top, _)| rect(PAD, line_top(top, i), FULL, LINE)));
            if let Some((_, a)) = line {
                b.setAccessibilityLabel(Some(&NSString::from_str(&format!("{} processes", a.owner.name))));
            }
        }
        let height = match &*view {
            View::Rows => {
                let y = rows.last().map_or(PAD + 40.0, |(_, r)| r.max().y + GAP);
                iv.footer[0].setFrame(rect(PAD, y, 84.0, BUTTON));
                iv.footer[1].setFrame(rect(WIDTH - PAD - 64.0, y, 64.0, BUTTON));
                y + BUTTON + PAD
            }
            View::Detail(_) => {
                self.show_back("All stats");
                list.unwrap_or(0.0) + list_height(TOP, false) + PAD
            }
            View::App(monitor, name) => {
                self.show_back(monitor.name());
                let n = find(apps.as_deref(), name).map_or(1, |a| a.processes.len());
                list.unwrap_or(0.0) + list_height(n.min(PROCESSES), n > PROCESSES) + PAD
            }
        };
        self.setNeedsDisplay(true);
        NSSize::new(WIDTH, height)
    }

    fn show_back(&self, to: &str) {
        let back = &self.ivars().back;
        back.setTitle(&NSString::from_str(&format!("‹ {to}")));
        back.sizeToFit();
        back.setFrame(rect(PAD, PAD, back.frame().size.width, BUTTON));
    }
}

fn place(b: &NSButton, r: Option<NSRect>) {
    b.setHidden(r.is_none());
    if let Some(r) = r {
        b.setFrame(r);
    }
}

fn find<'a>(apps: Option<&'a [processes::App]>, name: &str) -> Option<&'a processes::App> {
    apps?.iter().find(|a| a.owner.name == name)
}

fn spoken(app: &App) -> String {
    let (history, config) = (app.ivars().history.borrow(), app.ivars().config.borrow());
    let (m, apps) = (history.latest(), app.ivars().apps.borrow());
    let line = |name: &str, u: &Usage| format!("{name} {}", u.spoken());
    let all: Vec<String> = match &*app.ivars().view.borrow() {
        View::Rows => {
            let on = items().filter(|(monitor, _)| config.is_on(*monitor));
            on.map(|(monitor, i)| format!("{} {}: {}", monitor.name(), i.name, monitor.chip(i.id, m).spoken())).collect()
        }
        View::Detail(monitor) => {
            let d = monitor.detail(m);
            let mut all = vec![format!("{} {}", monitor.name(), d.value)];
            all.extend(d.facts.iter().map(|f| format!("{} {}", f.label, f.value)));
            all.push(monitor.processes().title.into());
            all.extend(busiest(apps.as_deref().unwrap_or_default()).map(|a| line(&a.owner.name, &a.usage)));
            all
        }
        View::App(_, name) => match find(apps.as_deref(), name) {
            Some(a) => [line(name, &a.usage), a.count()].into_iter()
                .chain(a.processes.iter().take(PROCESSES).map(|p| line(&p.name, &p.usage))).collect(),
            None => vec![format!("{name} isn't running")],
        },
    };
    all.join(", ")
}

/// The place of each visible row.
fn rows(app: &App) -> Vec<(&'static dyn Monitor, NSRect)> {
    let config = app.ivars().config.borrow();
    let on = ALL.into_iter().filter(|m| config.is_on(*m)).enumerate();
    on.map(|(i, m)| (m, rect(PAD, PAD + (ROW + GAP) * i as f64, FULL, ROW))).collect()
}

fn draw_rows(app: &App, charts: &Charts) {
    let rows = rows(app);
    if rows.is_empty() {
        text("Every stat is off. Choose some in Settings.", PAD + 4.0, PAD + 10.0, 13.0, regular(), &muted());
    }
    let picked = find_item(app.ivars().picked.get()).map(|(m, _)| m.id());
    for (monitor, r) in rows {
        card(r, picked == Some(monitor.id()));
        let (x, y, row) = (r.origin.x + INSET, r.origin.y, monitor.row(charts.history.latest()));
        text(monitor.name(), x, y + 10.0, 13.0, semibold(), &ink());
        match &row.values[..] {
            [one] => { text(one, x, y + 27.0, 24.0, semibold(), &ink()); }
            many => for (i, v) in many.iter().enumerate() {
                text(v, x, y + 29.0 + 22.0 * i as f64, 17.0, semibold(), &ink());
            },
        }
        if let Some(note) = &row.note {
            text(&note.value, x, y + 57.0, 12.0, regular(), &text_color(note.warn, muted()));
        }
        let (left, right) = (x + 162.0, r.max().x - 30.0);
        match &row.visual {
            Visual::Chart(c) => charts.draw(c, rect(left, y + 16.0, right - left, 52.0)),
            Visual::Meter(m) => {
                meter(m, rect(left, y + 27.0, right - left, 10.0));
                text(&m.ends[0], left, y + 43.0, 12.0, regular(), &muted());
                text_right(&m.ends[1], right, y + 43.0, 12.0, regular(), &muted());
            }
        }
        chevron(r.max().x - 12.0, y + ROW / 2.0);
    }
}

/// The top of the app list in a detail view.
fn list_top(d: &Detail) -> f64 {
    let part = |shown, h| if shown { h } else { 0.0 };
    TOP_CARD + 56.0 + part(d.meter.is_some(), METER) + part(d.chart.is_some(), CHART) + part(!d.cores.is_empty(), CORES) + 8.0
}

/// The height of a list card, with or without a last line that says how many more there are.
fn list_height(lines: usize, more: bool) -> f64 {
    40.0 + LINE * (lines + usize::from(more)) as f64
}

/// The top of one line in the list card that starts at `list`.
fn line_top(list: f64, i: usize) -> f64 {
    list + 32.0 + LINE * i as f64
}

/// The title of a view, in the middle unless the back button is in the way.
fn title(s: &str, back: f64) {
    let w = styled(s, 14.0, semibold(), &ink()).size().width;
    let x = ((WIDTH - w) / 2.0).max(back + 10.0);
    text_within(s, x, PAD + 6.0, WIDTH - PAD - x, 14.0, semibold(), &ink());
}

fn draw_detail(charts: &Charts, monitor: &dyn Monitor, apps: Option<&[processes::App]>) {
    let d = monitor.detail(charts.history.latest());
    title(monitor.name(), 110.0);

    let (top, list) = (TOP_CARD, list_top(&d));
    card(rect(PAD, top, FULL, list - 8.0 - top), false);
    let (x, right) = (PAD + INSET, WIDTH - PAD - INSET);
    let mut y = top + 12.0;
    text(&d.value, x, y - 1.0, 28.0, semibold(), &ink());
    let mut end = right;
    for f in d.facts.iter().rev() {
        let value = text_right(&f.value, end, y + 16.0, 13.0, semibold(), &text_color(f.warn, ink()));
        end -= value.max(text_right(f.label, end, y, 12.0, regular(), &muted())) + 18.0;
    }
    y += 32.0;
    if let Some(m) = &d.meter {
        meter(m, rect(x, y + 12.0, right - x, 10.0));
        let mut left = x;
        for part in &m.parts {
            round_fill(rect(left, y + 34.0, 8.0, 8.0), 2.0, &tint(part.tint));
            left = text(&part.name, left + 14.0, y + 30.0, 12.0, regular(), &ink()) + 16.0;
        }
        y += METER;
    }
    if let Some(c) = &d.chart {
        charts.draw_large(c, rect(x, y + 32.0, right - x, 110.0));
        y += CHART;
    }
    let mut left = x;
    for tier in &d.cores {
        for (i, load) in tier.loads.iter().enumerate() {
            let slot = rect(left + 24.0 * i as f64, y + 12.0, 18.0, 34.0);
            round_fill(slot, 3.0, &tint(Tint::Empty));
            let h = load * slot.size.height;
            if h >= 1.0 {
                round_fill(rect(slot.origin.x, slot.max().y - h, slot.size.width, h), h.min(3.0), &tint(Tint::Main));
            }
        }
        let name = text(&tier.name, left, y + 50.0, 12.0, regular(), &muted());
        left = (left + 24.0 * tier.loads.len() as f64).max(name) + 16.0;
    }

    let table = Table::new(monitor.processes(), list, list_height(TOP, false), ARROW, true);
    table.heading(monitor.processes().title);
    match apps {
        None => table.message("Measuring…"),
        Some(all) if busiest(all).next().is_none() => table.message("Nothing is using it right now."),
        Some(all) => for (i, a) in busiest(all).enumerate() {
            let y = table.line(i, &a.usage);
            icon(&a.owner.kind, rect(table.x, y + 3.5, 18.0, 18.0));
            let (left, edge) = (table.x + 26.0, table.names_end());
            let end = text_within(&a.owner.name, left, y + 4.0, edge - left, 13.0, regular(), &ink()) + 7.0;
            // Three columns leave no room for more than the name.
            if table.columns.len() < 3 && edge - end > 24.0 {
                text_within(&a.about(), end, y + 5.0, edge - end, 12.0, regular(), &muted());
            }
            chevron(table.x + FULL - 2.0 * INSET, y + LINE / 2.0);
        },
    }
}

/// The processes of one app.
fn draw_app(list: &ProcessList, name: &str, app: Option<&processes::App>) {
    title(name, 170.0);
    let head = rect(PAD, TOP_CARD, FULL, HEAD);
    card(head, false);
    let (x, y, right) = (head.origin.x + INSET, head.origin.y, head.max().x - INSET);
    let top = y + HEAD + 8.0;
    let Some(app) = app else {
        text(&format!("{name} isn't running."), x, y + 21.0, 13.0, regular(), &muted());
        return;
    };
    icon(&app.owner.kind, rect(x, y + 12.0, 36.0, 36.0));
    let mut end = right;
    let size = if list.columns.len() > 1 || app.usage.minute.is_some() { 16.0 } else { 20.0 };
    let table = Table::new(list, top, list_height(app.processes.len().min(PROCESSES), app.processes.len() > PROCESSES), 0.0, false);
    for ((label, _), (value, _)) in table.columns.iter().zip(table.cells(&app.usage)).rev() {
        let w = text_right(&value, end, y + 28.0, size, semibold(), &ink());
        end -= w.max(text_right(label, end, y + 11.0, 12.0, regular(), &muted())) + 18.0;
    }
    text_within(name, x + 48.0, y + 12.0, end - x - 48.0, 15.0, semibold(), &ink());
    text(&app.count(), x + 48.0, y + 32.0, 12.0, regular(), &muted());

    let n = app.processes.len();
    table.heading("Processes");
    let ids = table.names_end();
    text_right("ID", ids, top + 11.0, 12.0, regular(), &muted());
    for (i, p) in app.processes.iter().take(PROCESSES).enumerate() {
        let y = table.line(i, &p.usage);
        let w = text_right(&p.pid.to_string(), ids, y + 4.0, 13.0, regular(), &muted());
        text_within(&p.name, table.x, y + 4.0, ids - w - 10.0 - table.x, 13.0, regular(), &ink());
    }
    if n > PROCESSES {
        text(&format!("and {} more", n - PROCESSES), table.x, line_top(top, PROCESSES) + 4.0, 13.0, regular(), &muted());
    }
}

/// A card with a heading, and lines with a bar and one or two numbers.
struct Table {
    x: f64,
    top: f64,
    /// The right edge of each column of numbers.
    columns: Vec<(&'static str, f64)>,
    /// The width of each column.
    column: f64,
    /// The last column is the average of the last minute.
    minute: bool,
}

impl Table {
    /// `wide` tables have room for the last minute next to two other numbers.
    fn new(list: &ProcessList, top: f64, height: f64, margin: f64, wide: bool) -> Self {
        card(rect(PAD, top, FULL, height), false);
        let pair = list.columns.len() > 1;
        let (column, minute) = (if list.grows && !pair { 62.0 } else { 78.0 }, list.grows && (wide || !pair));
        let mut names = list.columns.to_vec();
        names.extend(minute.then_some("1 min"));
        let (right, n) = (PAD + FULL - INSET - margin, names.len());
        let columns = names.into_iter().enumerate().map(|(i, c)| (c, right - column * (n - 1 - i) as f64)).collect();
        Self { x: PAD + INSET, top, columns, column, minute }
    }

    /// The text of each column, and whether it is about right now.
    fn cells(&self, usage: &Usage) -> Vec<(String, bool)> {
        let n = self.columns.len() - usize::from(self.minute);
        let mut cells = match &usage.now {
            Some(values) => values.iter().map(|v| (v.clone(), true)).collect(),
            None => (0..n).map(|i| (if i + 1 == n { "Idle".into() } else { String::new() }, false)).collect::<Vec<_>>(),
        };
        cells.extend(usage.minute.iter().filter(|_| self.minute).map(|m| (m.clone(), false)));
        cells
    }

    fn heading(&self, s: &str) {
        text(s, self.x, self.top + 10.0, 13.0, semibold(), &ink());
        for (name, right) in &self.columns {
            text_right(name, *right, self.top + 11.0, 12.0, regular(), &muted());
        }
    }

    fn message(&self, s: &str) {
        text(s, self.x, line_top(self.top, 0) + 4.0, 13.0, regular(), &muted());
    }

    /// Where names have to end.
    fn names_end(&self) -> f64 {
        self.columns[0].1 - self.column + 8.0
    }

    /// Draws the bar and numbers of one line and returns its top.
    fn line(&self, i: usize, usage: &Usage) -> f64 {
        let y = line_top(self.top, i);
        let w = (usage.share * (FULL - 2.0 * INSET + 12.0)).max(4.0);
        round_fill(rect(self.x - 6.0, y + 2.0, w, 21.0), 4.0, &tint(Tint::Main).colorWithAlphaComponent(0.25));
        for ((v, now), (_, right)) in self.cells(usage).iter().zip(&self.columns) {
            let color = if v == "Idle" { muted() } else { ink() };
            text_right(v, *right, y + 4.0, 13.0, if *now { semibold() } else { regular() }, &color);
        }
        y
    }
}

/// Draws line charts and, under the pointer, the value at that moment.
struct Charts<'a> {
    history: &'a History,
    now: Instant,
    pointer: Option<NSPoint>,
}

/// One line of a chart: it starts at `zero` and grows by `height`, which is negative for down.
struct Line {
    read: Read,
    zero: f64,
    height: f64,
    tint: Tint,
}

impl Charts<'_> {
    /// The highest rate of a pair. One scale for both ways, with a floor that keeps idle chatter
    /// looking idle.
    fn peak(&self, a: Read, b: Read) -> f64 {
        self.history.points(self.now).iter().fold(100_000.0, |top, (_, m)| top.max(a(m)).max(b(m)))
    }

    /// The chart with labels at its right and under it.
    fn draw_large(&self, chart: &Chart, r: NSRect) {
        let labels = match chart {
            Chart::Percent(_) => ["100%".into(), "50%".into(), "0%".into()],
            Chart::Pair((_, a), (_, b)) => {
                let top = rate(Some(self.peak(*a, *b) as u64));
                [top.clone(), "0".into(), top]
            }
        };
        let mut widest = 0.0;
        for (i, l) in labels.iter().enumerate() {
            let y = r.origin.y + r.size.height / 2.0 * i as f64 - 7.0;
            widest = text_right(l, r.max().x, y, 11.0, regular(), &muted()).max(widest);
        }
        let plot = rect(r.origin.x, r.origin.y, r.size.width - widest - 8.0, r.size.height);
        text("60 s ago", plot.origin.x, plot.max().y + 5.0, 11.0, regular(), &muted());
        text_right("Now", plot.max().x, plot.max().y + 5.0, 11.0, regular(), &muted());
        self.draw(chart, plot);
    }

    fn draw(&self, chart: &Chart, r: NSRect) {
        let (top, middle, bottom) = (r.origin.y, r.origin.y + r.size.height / 2.0, r.max().y);
        for y in [top, middle, bottom] {
            line(&[NSPoint::new(r.origin.x, y), NSPoint::new(r.max().x, y)], 1.0, &shade(0.12));
        }
        match *chart {
            Chart::Percent(read) => {
                self.plot(r, &[Line { read, zero: bottom, height: r.size.height, tint: Tint::Main }], 1.0, |m| percent(read(m)));
            }
            Chart::Pair((up, a), (down, b)) => {
                let half = r.size.height / 2.0 - 1.0;
                let lines = [
                    Line { read: a, zero: middle - 1.0, height: half, tint: Tint::Second },
                    Line { read: b, zero: middle + 1.0, height: -half, tint: Tint::Main },
                ];
                let say = |m: &_| format!("{up} {}, {down} {}", rate(Some(a(m) as u64)), rate(Some(b(m) as u64)));
                self.plot(r, &lines, self.peak(a, b), say);
            }
        }
    }

    fn plot(&self, r: NSRect, lines: &[Line], top: f64, say: impl Fn(&macmon::Metrics) -> String) {
        let samples = self.history.points(self.now);
        let x = |t: f64| r.origin.x + t * r.size.width;
        let y = |l: &Line, m| l.zero - ((l.read)(m) / top).clamp(0.0, 1.0) * l.height;
        for l in lines {
            let points: Vec<_> = samples.iter().map(|(t, m)| NSPoint::new(x(*t), y(l, m))).collect();
            area(&points, l.zero, &tint(l.tint).colorWithAlphaComponent(0.2));
            line(&points, 1.6, &tint(l.tint));
        }

        let Some(pointer) = self.pointer.filter(|p| contains(r, *p)) else { return };
        let away = |t: f64| (x(t) - pointer.x).abs();
        let Some(&(t, m)) = samples.iter().min_by(|a, b| away(a.0).total_cmp(&away(b.0))) else { return };
        round_fill(rect(x(t) - 0.5, r.origin.y, 1.0, r.size.height), 0.0, &muted());
        for l in lines {
            round_fill(rect(x(t) - 5.0, y(l, m) - 5.0, 10.0, 10.0), 5.0, &NSColor::textBackgroundColor());
            round_fill(rect(x(t) - 4.0, y(l, m) - 4.0, 8.0, 8.0), 4.0, &tint(l.tint));
        }
        let age = ((1.0 - t) * WINDOW.as_secs_f64()).round();
        let when = if age < 1.0 { "now".into() } else { format!("{age:.0} s ago") };
        let tip = styled(&format!("{}, {when}", say(m)), 12.0, semibold(), &NSColor::textBackgroundColor());
        let w = tip.size().width + 16.0;
        let left = (x(t) - w / 2.0).clamp(PAD, WIDTH - PAD - w);
        round_fill(rect(left, r.origin.y - 23.0, w, 21.0), 6.0, &NSColor::textColor());
        tip.drawAtPoint(NSPoint::new(left + 8.0, r.origin.y - 20.0));
    }
}
