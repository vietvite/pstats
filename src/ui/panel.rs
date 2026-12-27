//! The panel under the menu bar: a row for each stat, and a detail view for the one that is opened.
use std::cell::Cell;
use std::time::Instant;

use objc2::rc::Retained;
use objc2::{AnyThread, DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;

use super::draw::*;
use super::{App, with_app};
use crate::format::{percent, rate};
use crate::history::{History, WINDOW};
use crate::monitor::*;
use crate::processes::{Process, TOP};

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
const PROCESS: f64 = 25.0;
const LIST: f64 = 40.0 + PROCESS * TOP as f64;

pub struct Ivars {
    /// The pointer, while it is over the panel.
    pointer: Cell<Option<NSPoint>>,
    /// One see-through button over each row, in the order of `ALL`, for clicks, keys and VoiceOver.
    rows: Vec<Retained<NSButton>>,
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
                match a.ivars().view.get() {
                    Some(monitor) => draw_detail(&chart, monitor, a.ivars().processes.borrow().as_deref()),
                    None => draw_rows(a, &chart),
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
        let rows = ALL.iter().enumerate().map(|(i, m)| {
            let b = button("", sel!(openDetail:));
            b.setTransparent(true);
            b.setTag(i as isize);
            b.setAccessibilityLabel(Some(&NSString::from_str(&format!("{} details", m.name()))));
            b
        }).collect();
        let quit = button("Quit", sel!(quit:));
        quit.setKeyEquivalent(ns_string!("q"));
        quit.setKeyEquivalentModifierMask(NSEventModifierFlags::Command);
        let this = Self::alloc(mtm).set_ivars(Ivars {
            pointer: Cell::new(None),
            rows,
            back: button("‹ All stats", sel!(closeDetail:)),
            footer: [button("Settings", sel!(openSettings:)), quit],
        });
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
        let iv = this.ivars();
        iv.rows.iter().chain([&iv.back]).chain(&iv.footer).for_each(|b| this.addSubview(b));
        let options = NSTrackingAreaOptions::MouseMoved | NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveAlways | NSTrackingAreaOptions::InVisibleRect;
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(NSTrackingArea::alloc(), NSRect::ZERO, options, Some(&this), None)
        };
        this.addTrackingArea(&area);
        this.setAccessibilityElement(true);
        this
    }

    fn point_at(&self, p: Option<NSPoint>) {
        self.ivars().pointer.set(p);
        self.setNeedsDisplay(true);
    }

    /// Puts the buttons in place for the current view and returns the size it needs.
    pub fn arrange(&self, app: &App) -> NSSize {
        let iv = self.ivars();
        let view = app.ivars().view.get();
        let rows = rows(app);
        for (b, m) in iv.rows.iter().zip(ALL) {
            let place = rows.iter().find(|(r, _)| view.is_none() && r.id() == m.id());
            b.setHidden(place.is_none());
            if let Some((_, r)) = place {
                b.setFrame(*r);
            }
        }
        iv.back.setHidden(view.is_none());
        iv.back.setFrame(rect(PAD, PAD, 92.0, BUTTON));
        iv.footer.iter().for_each(|b| b.setHidden(view.is_some()));
        let height = match view {
            Some(m) => list_top(&m.detail(app.ivars().history.borrow().latest())) + LIST + PAD,
            None => {
                let y = rows.last().map_or(PAD + 40.0, |(_, r)| r.max().y + GAP);
                iv.footer[0].setFrame(rect(PAD, y, 84.0, BUTTON));
                iv.footer[1].setFrame(rect(WIDTH - PAD - 64.0, y, 64.0, BUTTON));
                y + BUTTON + PAD
            }
        };
        self.setNeedsDisplay(true);
        NSSize::new(WIDTH, height)
    }
}

fn spoken(app: &App) -> String {
    let (history, config) = (app.ivars().history.borrow(), app.ivars().config.borrow());
    let m = history.latest();
    match app.ivars().view.get() {
        Some(monitor) => {
            let d = monitor.detail(m);
            let mut all = vec![format!("{} {}", monitor.name(), d.value)];
            all.extend(d.facts.iter().map(|f| format!("{} {}", f.label, f.value)));
            all.push(monitor.processes().title.into());
            all.extend(app.ivars().processes.borrow().iter().flatten().map(|p| format!("{} {}", p.name, p.values.join(" "))));
            all.join(", ")
        }
        None => {
            let on = items().filter(|(monitor, _)| config.is_on(*monitor));
            on.map(|(monitor, i)| format!("{} {}: {}", monitor.name(), i.name, monitor.chip(i.id, m).spoken())).collect::<Vec<_>>().join(", ")
        }
    }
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
        let (tip, middle) = (r.max().x - 12.0, y + ROW / 2.0);
        line(&[NSPoint::new(tip - 4.0, middle - 5.0), NSPoint::new(tip, middle), NSPoint::new(tip - 4.0, middle + 5.0)], 1.6, &muted());
    }
}

/// The top of the process list in a detail view.
fn list_top(d: &Detail) -> f64 {
    let part = |shown, h| if shown { h } else { 0.0 };
    2.0 * PAD + BUTTON - 2.0 + 56.0 + part(d.meter.is_some(), METER) + part(d.chart.is_some(), CHART) + part(!d.cores.is_empty(), CORES) + 8.0
}

fn draw_detail(charts: &Charts, monitor: &dyn Monitor, processes: Option<&[Process]>) {
    let d = monitor.detail(charts.history.latest());
    let name = styled(monitor.name(), 14.0, semibold(), &ink());
    name.drawAtPoint(NSPoint::new((WIDTH - name.size().width) / 2.0, PAD + 6.0));

    let (top, list) = (2.0 * PAD + BUTTON - 2.0, list_top(&d));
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

    draw_processes(monitor.processes(), processes, rect(PAD, list, FULL, LIST));
}

fn draw_processes(list: &crate::processes::ProcessList, processes: Option<&[Process]>, r: NSRect) {
    const COLUMN: f64 = 88.0;
    card(r, false);
    let (x, right, y) = (r.origin.x + INSET, r.max().x - INSET, r.origin.y);
    let column = |i: usize| right - COLUMN * (list.columns.len() - 1 - i) as f64;
    text(list.title, x, y + 10.0, 13.0, semibold(), &ink());
    for (i, c) in list.columns.iter().enumerate() {
        text_right(c, column(i), y + 11.0, 12.0, regular(), &muted());
    }
    let top = y + 32.0;
    match processes {
        None => { text("Measuring…", x, top + 4.0, 13.0, regular(), &muted()); }
        Some([]) => { text("Nothing is using it right now.", x, top + 4.0, 13.0, regular(), &muted()); }
        Some(all) => for (n, p) in all.iter().enumerate() {
            let y = top + PROCESS * n as f64;
            round_fill(rect(x - 6.0, y + 2.0, (p.share * (right - x + 12.0)).max(4.0), 21.0), 4.0, &tint(Tint::Main).colorWithAlphaComponent(0.25));
            text_within(&p.name, x, y + 4.0, column(0) - COLUMN + 12.0 - x, 13.0, &ink());
            for (i, v) in p.values.iter().enumerate() {
                text_right(v, column(i), y + 4.0, 13.0, semibold(), &ink());
            }
        },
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
