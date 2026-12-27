//! AppKit: the menu bar items, the panel and the settings window.
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::stats::{COUNT, Config, INTERVALS, MAX_ITEMS, Reading, STATS};

const WINDOW: Duration = Duration::from_secs(60);
const PANEL: NSSize = NSSize::new(440.0, 648.0);
const SETTINGS: NSSize = NSSize::new(600.0, 430.0);
const ITEM: NSSize = NSSize::new(36.0, 22.0);

thread_local!(static APP: OnceCell<Retained<App>> = const { OnceCell::new() });

pub fn on_main(f: impl FnOnce(&App) + Send + 'static) {
    DispatchQueue::main().exec_async(move || APP.with(|a| if let Some(a) = a.get() { f(a) }));
}

pub fn run(sampler: fn(Arc<AtomicU64>)) {
    let mtm = MainThreadMarker::new().expect("main thread");
    let ns_app = NSApplication::sharedApplication(mtm);
    ns_app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let app = App::new(mtm, sampler);
    ns_app.setDelegate(Some(ProtocolObject::from_ref(&*app)));
    APP.with(|a| a.set(app).ok());
    ns_app.run();
}

/// Everything Pstats saves is this one file.
fn config_path() -> PathBuf {
    std::env::home_dir().unwrap_or_default().join("claude-ws/pstats/settings.json")
}

struct Slot {
    stat: usize,
    item: Retained<NSStatusItem>,
    shown: RefCell<(String, bool)>,
}

struct Settings {
    window: Retained<NSWindow>,
    checks: Vec<Retained<NSButton>>,
    values: Vec<Retained<NSTextField>>,
    count: Retained<NSTextField>,
    hint: Retained<NSTextField>,
}

pub struct Ivars {
    sampler: fn(Arc<AtomicU64>),
    interval: Arc<AtomicU64>,
    config: RefCell<Config>,
    readings: RefCell<[Reading; COUNT]>,
    history: RefCell<VecDeque<(Instant, [Option<f64>; COUNT])>>,
    slots: RefCell<Vec<Slot>>,
    picked: Cell<usize>,
    popover: OnceCell<Retained<NSPopover>>,
    settings: OnceCell<Settings>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ivars]
    pub struct App;

    unsafe impl NSObjectProtocol for App {}

    unsafe impl NSApplicationDelegate for App {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn launched(&self, _: &NSNotification) {
            self.sync_items();
            let (run, interval) = (self.ivars().sampler, self.ivars().interval.clone());
            std::thread::spawn(move || run(interval));
        }
    }

    unsafe impl NSPopoverDelegate for App {
        #[unsafe(method(popoverDidClose:))]
        fn popover_closed(&self, _: &NSNotification) {
            // A click on another stat may have reopened the panel already.
            if !self.popover().isShown() {
                self.end_sessions();
            }
        }
    }

    impl App {
        // macOS 26 and earlier: a click on a stat.
        #[unsafe(method(itemClicked:))]
        fn item_clicked(&self, button: &NSStatusBarButton) {
            let Some(stat) = self.stat_where(|s| {
                s.item.button(self.mtm()).is_some_and(|b| std::ptr::eq(&*b, button))
            }) else { return };
            if self.popover().isShown() && self.ivars().picked.get() == stat {
                self.popover().close();
            } else {
                self.show_panel(stat);
            }
        }

        // macOS 27: the system opens and closes the panel through these two.
        #[unsafe(method(statusItem:didBeginExpandedInterfaceSession:))]
        fn session_began(&self, item: &NSStatusItem, _: &AnyObject) {
            if let Some(stat) = self.stat_where(|s| std::ptr::eq(&*s.item, item)) {
                self.show_panel(stat);
            }
        }

        #[unsafe(method(statusItemDidEndExpandedInterfaceSession:animated:))]
        fn session_ended(&self, item: &NSStatusItem, _: Bool) {
            // Another stat may already have taken the panel over.
            if self.stat_where(|s| std::ptr::eq(&*s.item, item)) == Some(self.ivars().picked.get()) {
                self.popover().close();
            }
        }

        #[unsafe(method(openSettings:))]
        fn open_settings(&self, _: Option<&AnyObject>) {
            self.popover().close();
            let s = self.ivars().settings.get_or_init(|| self.build_settings());
            self.refresh_settings();
            #[allow(deprecated)]
            NSApplication::sharedApplication(self.mtm()).activateIgnoringOtherApps(true);
            s.window.makeKeyAndOrderFront(None);
        }

        #[unsafe(method(closeSettings:))]
        fn close_settings(&self, _: Option<&AnyObject>) {
            if let Some(s) = self.ivars().settings.get() {
                s.window.close();
            }
        }

        #[unsafe(method(toggleStat:))]
        fn toggle_stat(&self, sender: &NSButton) {
            self.ivars().config.borrow_mut().toggle(STATS[sender.tag() as usize].id);
            self.save();
            self.sync_items();
            self.refresh_settings();
        }

        #[unsafe(method(pickInterval:))]
        fn pick_interval(&self, sender: &NSSegmentedControl) {
            let secs = INTERVALS[sender.selectedSegment().clamp(0, 2) as usize];
            self.ivars().config.borrow_mut().interval = secs;
            self.ivars().interval.store(secs, Ordering::Relaxed);
            self.save();
        }
    }
);

impl App {
    fn new(mtm: MainThreadMarker, sampler: fn(Arc<AtomicU64>)) -> Retained<Self> {
        let config = Config::parse(&std::fs::read_to_string(config_path()).unwrap_or_default());
        let this = Self::alloc(mtm).set_ivars(Ivars {
            sampler,
            interval: Arc::new(AtomicU64::new(config.interval)),
            config: RefCell::new(config),
            readings: Default::default(),
            history: Default::default(),
            slots: Default::default(),
            picked: Cell::new(0),
            popover: OnceCell::new(),
            settings: OnceCell::new(),
        });
        unsafe { msg_send![super(this), init] }
    }

    pub fn fail(&self, error: &str) {
        let alert = NSAlert::new(self.mtm());
        alert.setMessageText(ns_string!("Pstats can't read this Mac's sensors"));
        alert.setInformativeText(&NSString::from_str(error));
        alert.runModal();
        NSApplication::sharedApplication(self.mtm()).terminate(None);
    }

    pub fn update(&self, readings: [Reading; COUNT]) {
        let iv = self.ivars();
        let now = Instant::now();
        {
            let mut h = iv.history.borrow_mut();
            h.push_back((now, readings.each_ref().map(|r| r.level)));
            // Keep one older point so the line reaches the left edge.
            while h.get(1).is_some_and(|(t, _)| now - *t > WINDOW) {
                h.pop_front();
            }
        }
        *iv.readings.borrow_mut() = readings;
        self.draw_items();
        if let Some(p) = iv.popover.get().filter(|p| p.isShown()) {
            if let Some(view) = p.contentViewController().map(|c| c.view()) {
                view.setNeedsDisplay(true);
            }
        }
        if iv.settings.get().is_some_and(|s| s.window.isVisible()) {
            self.refresh_settings();
        }
    }

    fn save(&self) {
        let json = serde_json::to_string_pretty(&*self.ivars().config.borrow()).expect("plain data");
        let path = config_path();
        let folder = path.parent().expect("the path has a folder");
        if let Err(e) = std::fs::create_dir_all(folder).and_then(|()| std::fs::write(&path, json)) {
            eprintln!("pstats: settings not saved: {e}");
        }
    }

    fn stat_where(&self, f: impl Fn(&Slot) -> bool) -> Option<usize> {
        self.ivars().slots.borrow().iter().find(|s| f(s)).map(|s| s.stat)
    }

    // ---- menu bar ----

    /// Adds and removes menu bar items to match the settings.
    fn sync_items(&self) {
        let (iv, bar) = (self.ivars(), NSStatusBar::systemStatusBar());
        let config = iv.config.borrow();
        let removed: Vec<Slot> =
            iv.slots.borrow_mut().extract_if(.., |s| !config.has(STATS[s.stat].id)).collect();
        // Removing an item can call back into this object, so the list is not borrowed here.
        removed.iter().for_each(|s| bar.removeStatusItem(&s.item));
        // macOS puts each new item to the left of the last, so add them right to left.
        for stat in (0..COUNT).rev().filter(|&i| config.has(STATS[i].id)) {
            if self.stat_where(|s| s.stat == stat).is_none() {
                let item = bar.statusItemWithLength(ITEM.width + 4.0);
                item.setAutosaveName(Some(&NSString::from_str(&format!("pstats.{}", STATS[stat].id))));
                self.connect(&item);
                iv.slots.borrow_mut().push(Slot { stat, item, shown: Default::default() });
            }
        }
        self.draw_items();
    }

    fn connect(&self, item: &NSStatusItem) {
        if item.respondsToSelector(sel!(setExpandedInterfaceDelegate:)) {
            let _: () = unsafe { msg_send![item, setExpandedInterfaceDelegate: self] };
        } else if let Some(button) = item.button(self.mtm()) {
            unsafe {
                button.setTarget(Some(self));
                button.setAction(Some(sel!(itemClicked:)));
            }
        }
    }

    /// Redraws only the items whose text changed.
    fn draw_items(&self) {
        let readings = self.ivars().readings.borrow();
        for slot in self.ivars().slots.borrow().iter() {
            let r = &readings[slot.stat];
            let new = (r.mini.clone(), r.high);
            if *slot.shown.borrow() == new {
                continue;
            }
            if let Some(button) = slot.item.button(self.mtm()) {
                button.setImage(Some(&item_image(slot.stat, r)));
            }
            *slot.shown.borrow_mut() = new;
        }
    }

    fn end_sessions(&self) {
        for slot in self.ivars().slots.borrow().iter() {
            if slot.item.respondsToSelector(sel!(expandedInterfaceSession)) {
                let session: Option<Retained<AnyObject>> =
                    unsafe { msg_send![&*slot.item, expandedInterfaceSession] };
                if let Some(s) = session {
                    let _: () = unsafe { msg_send![&*s, cancel] };
                }
            }
        }
    }

    // ---- panel ----

    fn popover(&self) -> &NSPopover {
        self.ivars().popover.get_or_init(|| {
            let mtm = self.mtm();
            let view: Retained<PanelView> =
                unsafe { msg_send![PanelView::alloc(mtm), initWithFrame: NSRect::new(NSPoint::ZERO, PANEL)] };
            view.setAccessibilityElement(true);
            for (title, action, target, x, w) in [
                ("Settings", sel!(openSettings:), Some(self as &AnyObject), 264.0, 84.0),
                ("Quit", sel!(terminate:), None, 356.0, 64.0),
            ] {
                let b = unsafe {
                    NSButton::buttonWithTitle_target_action(&NSString::from_str(title), target, Some(action), mtm)
                };
                b.setFrame(rect(x, PANEL.height - 42.0, w, 30.0));
                view.addSubview(&b);
            }
            let controller = NSViewController::new(mtm);
            controller.setView(&view);
            let p = NSPopover::new(mtm);
            p.setContentSize(PANEL);
            p.setContentViewController(Some(&controller));
            p.setBehavior(NSPopoverBehavior::Transient);
            p.setAnimates(false);
            p.setDelegate(Some(ProtocolObject::from_ref(self)));
            p
        })
    }

    fn show_panel(&self, stat: usize) {
        self.ivars().picked.set(stat);
        let button = self.ivars().slots.borrow().iter().find(|s| s.stat == stat).and_then(|s| s.item.button(self.mtm()));
        let Some(button) = button else { return };
        let p = self.popover();
        p.showRelativeToRect_ofView_preferredEdge(button.bounds(), &button, NSRectEdge::MinY);
        if let Some(view) = p.contentViewController().map(|c| c.view()) {
            view.setNeedsDisplay(true);
            if let Some(w) = view.window() {
                w.makeKeyWindow();
            }
        }
    }

    // ---- settings ----

    fn build_settings(&self) -> Settings {
        let mtm = self.mtm();
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::ZERO, SETTINGS),
                NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(ns_string!("Pstats settings"));
        window.center();
        let root = window.contentView().expect("new windows have a content view");
        // Window coordinates start at the bottom; the numbers below read top to bottom.
        let put = |v: &NSView, x: f64, y: f64, w: f64, h: f64| {
            v.setFrame(rect(x, SETTINGS.height - y - h, w, h));
            root.addSubview(v);
        };
        let label = |text: &str, bold: bool| {
            let l = NSTextField::labelWithString(&NSString::from_str(text), mtm);
            if bold {
                l.setFont(Some(&NSFont::boldSystemFontOfSize(13.0)));
            } else {
                l.setTextColor(Some(&NSColor::secondaryLabelColor()));
            }
            l
        };

        put(&label("Show in the menu bar", true), 24.0, 20.0, 300.0, 18.0);
        let count = label("", false);
        count.setAlignment(NSTextAlignment::Right);
        put(&count, 376.0, 20.0, 200.0, 18.0);

        let (mut checks, mut values) = (vec![], vec![]);
        for (i, stat) in STATS.iter().enumerate() {
            let (x, y) = (24.0 + 288.0 * (i % 2) as f64, 48.0 + 38.0 * (i / 2) as f64);
            let check = unsafe {
                NSButton::checkboxWithTitle_target_action(
                    &NSString::from_str(stat.name), Some(self), Some(sel!(toggleStat:)), mtm)
            };
            check.setTag(i as isize);
            put(&check, x, y + 9.0, 140.0, 20.0);
            let value = label("", false);
            value.setAlignment(NSTextAlignment::Right);
            put(&value, x + 124.0, y + 10.0, 140.0, 18.0);
            checks.push(check);
            values.push(value);
        }
        let hint = label("", false);
        put(&hint, 24.0, 324.0, 552.0, 18.0);

        put(&label("Update every", true), 24.0, 366.0, 120.0, 18.0);
        let titles = INTERVALS.map(|n| NSString::from_str(&format!("{n} second{}", if n == 1 { "" } else { "s" })));
        let speed = unsafe {
            NSSegmentedControl::segmentedControlWithLabels_trackingMode_target_action(
                &NSArray::from_retained_slice(&titles),
                NSSegmentSwitchTracking::SelectOne,
                Some(self),
                Some(sel!(pickInterval:)),
                mtm,
            )
        };
        let current = self.ivars().config.borrow().interval;
        speed.setSelectedSegment(INTERVALS.iter().position(|&n| n == current).unwrap_or(1) as isize);
        put(&speed, 130.0, 362.0, 260.0, 26.0);

        let done = unsafe {
            NSButton::buttonWithTitle_target_action(ns_string!("Done"), Some(self), Some(sel!(closeSettings:)), mtm)
        };
        done.setKeyEquivalent(ns_string!("\r"));
        put(&done, 496.0, 360.0, 80.0, 30.0);
        Settings { window, checks, values, count, hint }
    }

    fn refresh_settings(&self) {
        let Some(s) = self.ivars().settings.get() else { return };
        let (config, readings) = (self.ivars().config.borrow(), self.ivars().readings.borrow());
        for (i, stat) in STATS.iter().enumerate() {
            s.checks[i].setState(if config.has(stat.id) { NSControlStateValueOn } else { NSControlStateValueOff });
            s.checks[i].setEnabled(config.can_toggle(stat.id));
            s.values[i].setStringValue(&NSString::from_str(&readings[i].value));
        }
        let n = config.menu_bar.len();
        s.count.setStringValue(&NSString::from_str(&format!("{n} of {MAX_ITEMS} used")));
        s.hint.setStringValue(match n {
            MAX_ITEMS => ns_string!("All 10 places are used. Turn one off to add another. The panel always shows every stat."),
            1 => ns_string!("One stat always stays on, so you can open the panel. The panel always shows every stat."),
            _ => ns_string!("The panel always shows every stat. Hold ⌘ and drag a stat in the menu bar to move it."),
        });
    }
}

// ---- drawing ----

fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

#[derive(Clone, Copy)]
enum Align {
    Left,
    Center,
    Right,
}

/// Draws one line of text with its top at `y`, aligned on `x`.
fn text(s: &str, x: f64, y: f64, align: Align, size: f64, weight: NSFontWeight, color: &NSColor) {
    let font = NSFont::monospacedDigitSystemFontOfSize_weight(size, weight);
    let attrs: Retained<NSDictionary<NSAttributedStringKey, AnyObject>> = unsafe {
        NSDictionary::from_slices(&[NSFontAttributeName, NSForegroundColorAttributeName], &[&font as &AnyObject, color])
    };
    let s = unsafe { NSAttributedString::initWithString_attributes(NSAttributedString::alloc(), &NSString::from_str(s), Some(&attrs)) };
    let w = s.size().width;
    let x = match align {
        Align::Left => x,
        Align::Center => x - w / 2.0,
        Align::Right => x - w,
    };
    s.drawAtPoint(NSPoint::new(x, y));
}

fn value_color(high: bool) -> Retained<NSColor> {
    if high { NSColor::systemOrangeColor() } else { NSColor::labelColor() }
}

/// The two-line label and value shown in the menu bar.
fn item_image(stat: usize, r: &Reading) -> Retained<NSImage> {
    let (mini, high) = (r.mini.clone(), r.high);
    let draw = RcBlock::new(move |_: NSRect| -> Bool {
        let mid = ITEM.width / 2.0;
        text(STATS[stat].short, mid, 0.0, Align::Center, 8.0, unsafe { NSFontWeightSemibold }, &NSColor::labelColor());
        text(&mini, mid, 8.5, Align::Center, 11.0, unsafe { NSFontWeightSemibold }, &value_color(high));
        Bool::YES
    });
    let image = NSImage::imageWithSize_flipped_drawingHandler(ITEM, true, &draw);
    // A template follows the menu bar's own text color; the orange one must keep its color.
    image.setTemplate(!high);
    image.setAccessibilityDescription(Some(&NSString::from_str(&format!("{} {}", STATS[stat].name, r.value))));
    image
}

fn graph(history: &VecDeque<(Instant, [Option<f64>; COUNT])>, stat: usize, area: NSRect, fill: bool) {
    let points: Vec<(f64, f64)> = history
        .iter()
        .filter_map(|(t, v)| Some((1.0 - t.elapsed().as_secs_f64() / WINDOW.as_secs_f64(), v[stat]?)))
        .collect();
    let (Some(first), Some(last)) = (points.first(), points.last()) else { return };
    let top = STATS[stat].max.unwrap_or_else(|| points.iter().fold(0.0, |m, p| p.1.max(m)) * 1.15);
    let at = |(x, v): (f64, f64)| {
        let y = if top > 0.0 { (v / top).clamp(0.0, 1.0) } else { 0.0 };
        NSPoint::new(area.origin.x + x.max(0.0) * area.size.width, area.max().y - 1.0 - y * (area.size.height - 2.0))
    };
    let line = NSBezierPath::bezierPath();
    line.moveToPoint(at(*first));
    points[1..].iter().for_each(|&p| line.lineToPoint(at(p)));
    let accent = NSColor::controlAccentColor();
    if fill {
        let shape = line.copy();
        shape.lineToPoint(NSPoint::new(at(*last).x, area.max().y));
        shape.lineToPoint(NSPoint::new(at(*first).x, area.max().y));
        shape.closePath();
        accent.colorWithAlphaComponent(0.2).setFill();
        shape.fill();
    }
    line.setLineWidth(1.5);
    accent.setStroke();
    line.stroke();
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    struct PanelView;

    impl PanelView {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }

        #[unsafe(method_id(accessibilityLabel))]
        fn accessibility_label(&self) -> Option<Retained<NSString>> {
            APP.with(|a| a.get().map(|a| {
                let r = a.ivars().readings.borrow();
                let all: Vec<_> = STATS.iter().zip(r.iter()).map(|(s, r)| format!("{} {}", s.name, r.value)).collect();
                NSString::from_str(&all.join(", "))
            }))
        }

        #[unsafe(method(drawRect:))]
        fn draw(&self, _: NSRect) {
            APP.with(|a| if let Some(a) = a.get() { draw_panel(a) });
        }
    }
);

fn draw_panel(app: &App) {
    let iv = app.ivars();
    let (readings, history, picked) = (iv.readings.borrow(), iv.history.borrow(), iv.picked.get());
    let (label, muted) = (NSColor::labelColor(), NSColor::secondaryLabelColor());
    let (regular, semibold) = unsafe { (NSFontWeightRegular, NSFontWeightSemibold) };
    let card = |r: NSRect, on: bool| {
        if on { NSColor::tertiaryLabelColor().colorWithAlphaComponent(0.2) } else { NSColor::quaternaryLabelColor().colorWithAlphaComponent(0.08) }.setFill();
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(r, 9.0, 9.0).fill();
    };
    for (i, r) in readings.iter().enumerate() {
        let name = STATS[i].name;
        if i < 3 {
            let x = 12.0 + 141.0 * i as f64;
            card(rect(x, 12.0, 134.0, 144.0), i == picked);
            text(name, x + 12.0, 20.0, Align::Left, 13.0, semibold, &label);
            text(&r.mini, x + 12.0, 37.0, Align::Left, 28.0, semibold, &value_color(r.high));
            text(&r.note, x + 12.0, 73.0, Align::Left, 12.0, regular, &muted);
            graph(&history, i, rect(x + 12.0, 98.0, 110.0, 46.0), true);
        } else {
            let y = 166.0 + 42.0 * (i - 3) as f64;
            if i == picked {
                card(rect(12.0, y, 416.0, 42.0), true);
            }
            text(name, 24.0, y + 13.0, Align::Left, 13.0, regular, &label);
            graph(&history, i, rect(148.0, y + 10.0, 110.0, 22.0), false);
            text(&r.value, 416.0, y + 13.0, Align::Right, 13.0, semibold, &value_color(r.high));
        }
    }
    NSColor::separatorColor().setFill();
    NSBezierPath::fillRect(rect(12.0, 595.0, 416.0, 1.0));
    text("Graphs show the last 60 seconds", 24.0, 613.0, Align::Left, 12.0, regular, &muted);
}
