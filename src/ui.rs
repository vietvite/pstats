//! AppKit: the menu bar item, the panel and the settings window.
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use block2::RcBlock;
use dispatch2::DispatchQueue;
use macmon::Metrics;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::stats::*;

const WINDOW: Duration = Duration::from_secs(60);
const PANEL_W: f64 = 400.0;
const PAD: f64 = 12.0;
const GAP: f64 = 8.0;
const HEADER: f64 = 48.0;
const SETTINGS: NSSize = NSSize::new(560.0, 540.0);
const STRIP_H: f64 = 22.0;
/// Space on each side of a stat in the menu bar.
const CHIP_PAD: f64 = 4.5;

thread_local!(static APP: OnceCell<Retained<App>> = const { OnceCell::new() });

pub fn on_main(f: impl FnOnce(&App) + Send + 'static) {
    DispatchQueue::main().exec_async(move || with_app(f));
}

fn with_app(f: impl FnOnce(&App)) {
    APP.with(|a| if let Some(a) = a.get() { f(a) });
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

struct Settings {
    window: Retained<NSWindow>,
    groups: Vec<Retained<NSButton>>,
    stats: Vec<Retained<NSButton>>,
    strip: Retained<StripView>,
    count: Retained<NSTextField>,
    hint: Retained<NSTextField>,
}

/// CPU, GPU, down and up.
type Levels = [f64; 4];

pub struct Ivars {
    sampler: fn(Arc<AtomicU64>),
    interval: Arc<AtomicU64>,
    config: RefCell<Config>,
    metrics: RefCell<Metrics>,
    history: RefCell<VecDeque<(Instant, Levels)>>,
    item: OnceCell<Retained<NSStatusItem>>,
    /// What the menu bar item shows now, to skip needless redraws.
    drawn: RefCell<Option<(Vec<(usize, Chip)>, Option<usize>)>>,
    /// The stat that was clicked.
    picked: Cell<usize>,
    popover: OnceCell<Retained<NSPopover>>,
    closed_at: Cell<Option<Instant>>,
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
            self.draw_item();
            let (run, interval) = (self.ivars().sampler, self.ivars().interval.clone());
            std::thread::spawn(move || run(interval));
        }
    }

    unsafe impl NSPopoverDelegate for App {
        #[unsafe(method(popoverDidClose:))]
        fn popover_closed(&self, _: &NSNotification) {
            // A click on another stat may have reopened the panel already.
            if !self.popover().isShown() {
                self.ivars().closed_at.set(Some(Instant::now()));
                self.end_session();
                self.draw_item();
            }
        }
    }

    impl App {
        // macOS 26 and earlier: a click in the menu bar.
        #[unsafe(method(itemClicked:))]
        fn item_clicked(&self, _: &AnyObject) {
            let iv = self.ivars();
            let same = self.pick_clicked_stat();
            // The click itself may have closed the panel just before this runs.
            let just_closed = iv.closed_at.get().is_some_and(|t| t.elapsed() < Duration::from_millis(250));
            if same && self.popover().isShown() {
                self.popover().close();
            } else if !(same && just_closed) {
                self.show_panel();
            }
        }

        // macOS 27: the system opens and closes the panel through these two.
        #[unsafe(method(statusItem:didBeginExpandedInterfaceSession:))]
        fn session_began(&self, _: &NSStatusItem, _: &AnyObject) {
            self.pick_clicked_stat();
            self.show_panel();
        }

        #[unsafe(method(statusItemDidEndExpandedInterfaceSession:animated:))]
        fn session_ended(&self, _: &NSStatusItem, _: Bool) {
            self.popover().close();
        }

        #[unsafe(method(openMenu:))]
        fn open_menu(&self, sender: &NSButton) {
            let menu = NSMenu::new(self.mtm());
            for (title, action, key) in [("Settings…", sel!(openSettings:), ","), ("Quit Pstats", sel!(terminate:), "q")] {
                let item = unsafe {
                    menu.addItemWithTitle_action_keyEquivalent(&NSString::from_str(title), Some(action), &NSString::from_str(key))
                };
                if key == "," {
                    unsafe { item.setTarget(Some(self)) };
                }
            }
            menu.popUpMenuPositioningItem_atLocation_inView(None, NSPoint::new(0.0, sender.bounds().size.height + 4.0), Some(sender));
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
            self.change(|c| c.toggle(sender.tag() as usize));
        }

        #[unsafe(method(toggleGroup:))]
        fn toggle_group(&self, sender: &NSButton) {
            self.change(|c| c.toggle_group(sender.tag() as usize));
        }

        #[unsafe(method(pickInterval:))]
        fn pick_interval(&self, sender: &NSSegmentedControl) {
            let secs = INTERVALS[sender.selectedSegment().clamp(0, 2) as usize];
            self.ivars().interval.store(secs, Ordering::Relaxed);
            self.change(|c| c.interval = secs);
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
            metrics: Default::default(),
            history: Default::default(),
            item: OnceCell::new(),
            drawn: Default::default(),
            picked: Cell::new(0),
            popover: OnceCell::new(),
            closed_at: Cell::new(None),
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

    pub fn update(&self, m: Metrics) {
        let iv = self.ivars();
        let now = Instant::now();
        {
            let mut h = iv.history.borrow_mut();
            let bytes = |b: Option<u64>| b.unwrap_or(0) as f64;
            h.push_back((now, [m.cpu_active_ratio.into(), m.gpu_active_ratio.into(), bytes(m.net_in), bytes(m.net_out)]));
            // Keep one older point so the line reaches the left edge.
            while h.get(1).is_some_and(|(t, _)| now - *t > WINDOW) {
                h.pop_front();
            }
        }
        *iv.metrics.borrow_mut() = m;
        self.draw_item();
        if let Some(p) = iv.popover.get().filter(|p| p.isShown()) {
            redraw(p);
        }
        if let Some(s) = iv.settings.get().filter(|s| s.window.isVisible()) {
            s.strip.setNeedsDisplay(true);
        }
    }

    /// Applies, shows and saves a change to the settings.
    fn change(&self, f: impl FnOnce(&mut Config)) {
        f(&mut self.ivars().config.borrow_mut());
        self.draw_item();
        self.refresh_settings();
        let json = serde_json::to_string_pretty(&*self.ivars().config.borrow()).expect("plain data");
        let path = config_path();
        let folder = path.parent().expect("the path has a folder");
        if let Err(e) = std::fs::create_dir_all(folder).and_then(|()| std::fs::write(&path, json)) {
            eprintln!("pstats: settings not saved: {e}");
        }
    }

    /// The stats in the menu bar, left to right.
    fn chips(&self) -> Vec<(usize, Chip)> {
        let m = self.ivars().metrics.borrow();
        self.ivars().config.borrow().shown().into_iter().map(|i| (i, chip(STATS[i].id, &m))).collect()
    }

    // ---- menu bar ----

    fn item(&self) -> &NSStatusItem {
        self.ivars().item.get_or_init(|| {
            let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
            item.setAutosaveName(Some(ns_string!("pstats")));
            if item.respondsToSelector(sel!(setExpandedInterfaceDelegate:)) {
                let _: () = unsafe { msg_send![&*item, setExpandedInterfaceDelegate: self] };
            } else if let Some(button) = item.button(self.mtm()) {
                unsafe {
                    button.setTarget(Some(self));
                    button.setAction(Some(sel!(itemClicked:)));
                }
                button.sendActionOn(NSEventMask::LeftMouseDown);
            }
            item
        })
    }

    fn draw_item(&self) {
        let iv = self.ivars();
        let open = iv.popover.get().is_some_and(|p| p.isShown());
        let new = (self.chips(), open.then(|| iv.picked.get()));
        if iv.drawn.borrow().as_ref() == Some(&new) {
            return;
        }
        if let Some(button) = self.item().button(self.mtm()) {
            button.setImage(Some(&strip_image(new.0.clone(), new.1)));
        }
        *iv.drawn.borrow_mut() = Some(new);
    }

    /// Where each stat sits inside the menu bar button.
    fn button_spans(&self, button: &NSView) -> Vec<(usize, f64, f64)> {
        let chips = self.chips();
        let left = (button.bounds().size.width - strip_width(&chips)) / 2.0;
        spans(&chips, left)
    }

    /// Works out which stat is under the pointer. Returns whether it was already the picked one.
    fn pick_clicked_stat(&self) -> bool {
        let Some(button) = self.item().button(self.mtm()) else { return true };
        let Some(window) = button.window() else { return true };
        let x = button.convertPoint_fromView(window.convertPointFromScreen(NSEvent::mouseLocation()), None).x;
        // Opened from the keyboard, the pointer is elsewhere and the last stat stays picked.
        let hit = self.button_spans(&button).into_iter().find(|&(_, l, w)| (l..l + w).contains(&x));
        let picked = hit.map_or(self.ivars().picked.get(), |h| h.0);
        self.ivars().picked.replace(picked) == picked
    }

    fn end_session(&self) {
        if self.item().respondsToSelector(sel!(expandedInterfaceSession)) {
            let session: Option<Retained<AnyObject>> = unsafe { msg_send![self.item(), expandedInterfaceSession] };
            if let Some(s) = session {
                let _: () = unsafe { msg_send![&*s, cancel] };
            }
        }
    }

    // ---- panel ----

    fn popover(&self) -> &NSPopover {
        self.ivars().popover.get_or_init(|| {
            let mtm = self.mtm();
            let view: Retained<PanelView> = unsafe { msg_send![PanelView::alloc(mtm), initWithFrame: NSRect::ZERO] };
            view.setAccessibilityElement(true);
            let icon = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                ns_string!("slider.horizontal.3"), Some(ns_string!("Settings and quit")));
            let button = unsafe {
                NSButton::buttonWithImage_target_action(&icon.unwrap_or_default(), Some(self), Some(sel!(openMenu:)), mtm)
            };
            button.setBordered(false);
            button.setFrame(rect(PANEL_W - PAD - 30.0, 9.0, 30.0, 30.0));
            view.addSubview(&button);
            let controller = NSViewController::new(mtm);
            controller.setView(&view);
            let p = NSPopover::new(mtm);
            p.setContentViewController(Some(&controller));
            p.setBehavior(NSPopoverBehavior::Transient);
            p.setAnimates(false);
            p.setDelegate(Some(ProtocolObject::from_ref(self)));
            p
        })
    }

    fn show_panel(&self) {
        let Some(button) = self.item().button(self.mtm()) else { return };
        let picked = self.ivars().picked.get();
        let mut anchor = button.bounds();
        if let Some(&(_, x, w)) = self.button_spans(&button).iter().find(|s| s.0 == picked) {
            anchor.origin.x = x;
            anchor.size.width = w;
        }
        let p = self.popover();
        p.setContentSize(NSSize::new(PANEL_W, cards(&self.ivars().config.borrow()).1));
        p.showRelativeToRect_ofView_preferredEdge(anchor, &button, NSRectEdge::MinY);
        redraw(p);
        if let Some(w) = p.contentViewController().and_then(|c| c.view().window()) {
            w.makeKeyWindow();
        }
        self.draw_item();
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
        let check = |title: &str, action, tag: usize| {
            let b = unsafe { NSButton::checkboxWithTitle_target_action(&NSString::from_str(title), Some(self), Some(action), mtm) };
            b.setTag(tag as isize);
            b
        };
        let line = |y: f64| {
            let b = NSBox::new(mtm);
            b.setBoxType(NSBoxType::Separator);
            put(&b, 24.0, y, 512.0, 1.0);
        };

        put(&label("Your menu bar", true), 24.0, 20.0, 200.0, 18.0);
        let count = label("", false);
        count.setAlignment(NSTextAlignment::Right);
        put(&count, 336.0, 20.0, 200.0, 18.0);
        let strip = StripView::new(mtm);
        put(&strip, 24.0, 44.0, 512.0, 44.0);
        let hint = label("", false);
        put(&hint, 24.0, 94.0, 512.0, 18.0);

        put(&label("Show in Pstats", true), 24.0, 132.0, 180.0, 18.0);
        put(&label("Also in the menu bar", true), 224.0, 132.0, 300.0, 18.0);
        let mut stats = vec![];
        let groups = GROUPS.iter().enumerate().map(|(g, (_, name))| {
            let y = 156.0 + 38.0 * g as f64;
            line(y);
            for (n, (i, stat)) in STATS.iter().enumerate().filter(|(_, s)| s.group == g).enumerate() {
                let b = check(stat.name, sel!(toggleStat:), i);
                put(&b, 224.0 + 160.0 * n as f64, y + 9.0, 150.0, 20.0);
                stats.push(b);
            }
            let b = check(name, sel!(toggleGroup:), g);
            b.setFont(Some(&NSFont::boldSystemFontOfSize(13.0)));
            put(&b, 24.0, y + 9.0, 190.0, 20.0);
            b
        }).collect();
        line(422.0);
        put(&label("Turning off a row on the left removes it everywhere.", false), 24.0, 430.0, 512.0, 18.0);

        put(&label("Update every", true), 24.0, 490.0, 100.0, 18.0);
        let titles = INTERVALS.map(|n| NSString::from_str(&format!("{n} second{}", if n == 1 { "" } else { "s" })));
        let speed = unsafe {
            NSSegmentedControl::segmentedControlWithLabels_trackingMode_target_action(
                &NSArray::from_retained_slice(&titles), NSSegmentSwitchTracking::SelectOne, Some(self), Some(sel!(pickInterval:)), mtm)
        };
        let current = self.ivars().config.borrow().interval;
        speed.setSelectedSegment(INTERVALS.iter().position(|&n| n == current).unwrap_or(1) as isize);
        put(&speed, 126.0, 486.0, 260.0, 26.0);
        let done = unsafe {
            NSButton::buttonWithTitle_target_action(ns_string!("Done"), Some(self), Some(sel!(closeSettings:)), mtm)
        };
        done.setKeyEquivalent(ns_string!("\r"));
        put(&done, 456.0, 484.0, 80.0, 30.0);
        Settings { window, groups, stats, strip, count, hint }
    }

    fn refresh_settings(&self) {
        let Some(s) = self.ivars().settings.get() else { return };
        let config = self.ivars().config.borrow();
        let state = |on| if on { NSControlStateValueOn } else { NSControlStateValueOff };
        for (g, b) in s.groups.iter().enumerate() {
            b.setState(state(config.group_on(g)));
        }
        // STATS is ordered by group, so the checkboxes line up with it.
        for (i, b) in s.stats.iter().enumerate() {
            b.setState(state(config.picked(i)));
            b.setEnabled(config.can_toggle(i));
        }
        let n = config.shown().len();
        s.count.setStringValue(&NSString::from_str(&format!("{n} of {MAX_ITEMS}")));
        s.hint.setStringValue(match n {
            0 => ns_string!("With nothing chosen, a small Pstats icon stays in the menu bar."),
            MAX_ITEMS => ns_string!("Drag a stat to move it. All 10 places are used, so turn one off to add another."),
            _ => ns_string!("Drag a stat left or right to change the order."),
        });
        s.strip.setNeedsDisplay(true);
    }
}

fn redraw(p: &NSPopover) {
    if let Some(c) = p.contentViewController() {
        c.view().setNeedsDisplay(true);
    }
}

// ---- drawing helpers ----

fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

fn is_dark() -> bool {
    NSAppearance::currentDrawingAppearance().name().to_string().contains("Dark")
}

/// The system orange is too pale to read on white, so light mode gets a darker one.
fn text_color(warn: bool) -> Retained<NSColor> {
    match (warn, is_dark()) {
        (false, _) => NSColor::labelColor(),
        (true, true) => NSColor::systemOrangeColor(),
        (true, false) => NSColor::colorWithSRGBRed_green_blue_alpha(0.65, 0.31, 0.0, 1.0),
    }
}

fn styled(s: &str, size: f64, weight: NSFontWeight, color: &NSColor) -> Retained<NSAttributedString> {
    let font = NSFont::monospacedDigitSystemFontOfSize_weight(size, weight);
    unsafe {
        let attrs = NSDictionary::from_slices(
            &[NSFontAttributeName, NSForegroundColorAttributeName], &[&font as &AnyObject, color]);
        NSAttributedString::initWithString_attributes(NSAttributedString::alloc(), &NSString::from_str(s), Some(&attrs))
    }
}

fn regular() -> NSFontWeight {
    unsafe { NSFontWeightRegular }
}

fn semibold() -> NSFontWeight {
    unsafe { NSFontWeightSemibold }
}

/// Draws one line with its top left at (x, y) and returns where it ends.
fn text(s: &str, x: f64, y: f64, size: f64, weight: NSFontWeight, color: &NSColor) -> f64 {
    let s = styled(s, size, weight, color);
    s.drawAtPoint(NSPoint::new(x, y));
    x + s.size().width
}

fn text_right(s: &str, right: f64, y: f64, size: f64, weight: NSFontWeight, color: &NSColor) {
    let s = styled(s, size, weight, color);
    s.drawAtPoint(NSPoint::new(right - s.size().width, y));
}

fn round_fill(r: NSRect, radius: f64, color: &NSColor) {
    color.setFill();
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(r, radius, radius).fill();
}

// ---- the row of stats, in the menu bar and in Settings ----

/// Font sizes of the two lines.
fn sizes(pair: bool) -> (f64, f64) {
    if pair { (10.0, 10.0) } else { (8.0, 11.5) }
}

fn chip_width(stat: usize, c: &Chip) -> f64 {
    let (top, low) = sizes(c.pair);
    let color = NSColor::labelColor();
    let width = |s: &str, size| styled(s, size, semibold(), &color).size().width;
    // Two-line values are as wide as their widest text on either line.
    width(&c.top, top).max(width(STATS[stat].widest, low)).max(width(&c.low, low)).ceil() + 2.0 * CHIP_PAD
}

/// The stat, left edge and width of each chip.
fn spans(chips: &[(usize, Chip)], left: f64) -> Vec<(usize, f64, f64)> {
    let mut x = left;
    chips.iter().map(|(i, c)| {
        let w = chip_width(*i, c);
        x += w;
        (*i, x - w, w)
    }).collect()
}

fn strip_width(chips: &[(usize, Chip)]) -> f64 {
    chips.iter().map(|(i, c)| chip_width(*i, c)).sum()
}

fn draw_strip(chips: &[(usize, Chip)], picked: Option<usize>, left: f64, y: f64) {
    for ((i, c), (_, x, w)) in chips.iter().zip(spans(chips, left)) {
        if picked == Some(*i) {
            round_fill(rect(x, y, w, STRIP_H), 5.0, &NSColor::labelColor().colorWithAlphaComponent(0.18));
        }
        let ink = text_color(c.warn);
        let (top, low) = sizes(c.pair);
        let faded = if c.pair { ink.clone() } else { ink.colorWithAlphaComponent(0.75) };
        for (s, size, color, dy) in [(&c.top, top, &faded, 0.0), (&c.low, low, &ink, if c.pair { 10.0 } else { 8.0 })] {
            let s = styled(s, size, semibold(), color);
            // Pairs line up on the left so their arrows or letters stay put.
            let dx = if c.pair { CHIP_PAD } else { (w - s.size().width) / 2.0 };
            s.drawAtPoint(NSPoint::new(x + dx, y + dy - 0.5));
        }
    }
}

fn strip_image(chips: Vec<(usize, Chip)>, picked: Option<usize>) -> Retained<NSImage> {
    if chips.is_empty() {
        let icon = NSImage::imageWithSystemSymbolName_accessibilityDescription(ns_string!("chart.bar.fill"), Some(ns_string!("Pstats")));
        return icon.unwrap_or_default();
    }
    let warn = chips.iter().any(|(_, c)| c.warn);
    let words: Vec<_> = chips.iter()
        .map(|(i, c)| format!("{} {}: {}", GROUPS[STATS[*i].group].1, STATS[*i].name, if c.pair { format!("{} {}", c.top, c.low) } else { c.low.clone() }))
        .collect();
    let size = NSSize::new(strip_width(&chips), STRIP_H);
    let draw = RcBlock::new(move |_: NSRect| -> Bool {
        draw_strip(&chips, picked, 0.0, 0.0);
        Bool::YES
    });
    let image = NSImage::imageWithSize_flipped_drawingHandler(size, true, &draw);
    // A template follows the menu bar's own text color; one with orange must keep its colors.
    image.setTemplate(!warn);
    image.setAccessibilityDescription(Some(&NSString::from_str(&words.join(", "))));
    image
}

define_class!(
    /// The menu bar preview in Settings. Dragging a stat reorders it.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Cell<Option<usize>>]
    struct StripView;

    impl StripView {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw(&self, _: NSRect) {
            round_fill(self.bounds(), 9.0, &NSColor::labelColor().colorWithAlphaComponent(0.08));
            with_app(|a| draw_strip(&a.chips(), self.ivars().get(), self.left(a), 11.0));
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, e: &NSEvent) {
            let x = self.convertPoint_fromView(e.locationInWindow(), None).x;
            with_app(|a| {
                let hit = spans(&a.chips(), self.left(a)).into_iter().find(|&(_, l, w)| (l..l + w).contains(&x));
                self.ivars().set(hit.map(|h| h.0));
            });
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, e: &NSEvent) {
            let Some(stat) = self.ivars().get() else { return };
            let x = self.convertPoint_fromView(e.locationInWindow(), None).x;
            with_app(|a| {
                let spans = spans(&a.chips(), self.left(a));
                let Some(from) = spans.iter().position(|s| s.0 == stat) else { return };
                // Swap only past a neighbour's middle, so stats of different widths don't flicker.
                let target = spans.iter().enumerate().find(|&(i, &(_, l, w))| {
                    if i < from { x < l + w / 2.0 } else { i > from && x > l + w / 2.0 && x < l + w }
                });
                if let Some((_, &(other, ..))) = target {
                    a.change(|c| c.move_to(stat, other));
                }
            });
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _: &NSEvent) {
            self.ivars().set(None);
            self.setNeedsDisplay(true);
        }
    }
);

impl StripView {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Cell::new(None));
        unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] }
    }

    fn left(&self, app: &App) -> f64 {
        (self.bounds().size.width - strip_width(&app.chips())) / 2.0
    }
}

// ---- the panel ----

/// The card of each visible group, and the height of the whole panel.
fn cards(config: &Config) -> (Vec<(usize, NSRect)>, f64) {
    let on: Vec<usize> = (0..GROUPS.len()).filter(|&g| config.group_on(g)).collect();
    if on.is_empty() {
        return (vec![], HEADER + 40.0);
    }
    let full = PANEL_W - 2.0 * PAD;
    let half = (full - GAP) / 2.0;
    let (mut out, mut y) = (vec![], HEADER);
    let mut rest = &on[..];
    if rest[0] == 0 {
        out.push((0, rect(PAD, y, full, 140.0)));
        y += 140.0 + GAP;
        rest = &rest[1..];
    }
    for pair in rest.chunks(2) {
        out.push((pair[0], rect(PAD, y, if pair.len() == 2 { half } else { full }, 120.0)));
        if let Some(&g) = pair.get(1) {
            out.push((g, rect(PAD + half + GAP, y, half, 120.0)));
        }
        y += 120.0 + GAP;
    }
    (out, y - GAP + PAD)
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
                let (m, config) = (a.ivars().metrics.borrow(), a.ivars().config.borrow());
                let mut all = vec![verdict(&m, &config).0];
                for s in STATS.iter().filter(|s| config.group_on(s.group)) {
                    let c = chip(s.id, &m);
                    let value = if c.pair { format!("{} {}", c.top, c.low) } else { c.low };
                    all.push(format!("{} {}: {value}", GROUPS[s.group].1, s.name));
                }
                NSString::from_str(&all.join(", "))
            }))
        }

        #[unsafe(method(drawRect:))]
        fn draw(&self, _: NSRect) {
            with_app(draw_panel);
        }
    }
);

/// A line of 0 to 1 values over the last minute, growing from `zero` by `height` (negative is down).
fn graph(points: &[(f64, f64)], x: f64, w: f64, zero: f64, height: f64, color: &NSColor) {
    let at = |&(t, v): &(f64, f64)| NSPoint::new(x + t.max(0.0) * w, zero - v.clamp(0.0, 1.0) * height);
    let (Some(first), Some(last)) = (points.first(), points.last()) else { return };
    let line = NSBezierPath::bezierPath();
    line.moveToPoint(at(first));
    points[1..].iter().for_each(|p| line.lineToPoint(at(p)));
    let area = line.copy();
    area.lineToPoint(NSPoint::new(at(last).x, zero));
    area.lineToPoint(NSPoint::new(at(first).x, zero));
    area.closePath();
    color.colorWithAlphaComponent(0.2).setFill();
    area.fill();
    line.setLineWidth(1.5);
    color.setStroke();
    line.stroke();
}

/// How full something is, from 0 to 1.
fn bar(x: f64, y: f64, w: f64, full: f64, color: &NSColor) {
    round_fill(rect(x, y, w, 8.0), 4.0, &NSColor::labelColor().colorWithAlphaComponent(0.14));
    if full > 0.0 {
        round_fill(rect(x, y, (w * full.min(1.0)).max(8.0), 8.0), 4.0, color);
    }
}

fn thousands(n: u32) -> String {
    if n < 1000 { n.to_string() } else { format!("{},{:03}", n / 1000, n % 1000) }
}

fn draw_panel(app: &App) {
    let iv = app.ivars();
    let (m, config, history) = (iv.metrics.borrow(), iv.config.borrow(), iv.history.borrow());
    let (ink, muted, accent) = (NSColor::labelColor(), NSColor::secondaryLabelColor(), NSColor::controlAccentColor());
    let dark = is_dark();
    let (message, problem) = verdict(&m, &config);
    text(&message, PAD + 4.0, 15.0, 14.0, semibold(), &text_color(problem));

    let now = Instant::now();
    let series = |i: usize, top: f64| -> Vec<(f64, f64)> {
        history.iter().map(|(t, v)| (1.0 - (now - *t).as_secs_f64() / WINDOW.as_secs_f64(), v[i] / top)).collect()
    };
    let (cards, _) = cards(&config);
    if cards.is_empty() {
        text("Every stat is off. Choose some in Settings.", PAD + 4.0, HEADER, 13.0, regular(), &muted);
    }
    for (g, r) in cards {
        let picked = STATS[iv.picked.get()].group == g;
        let fill = match (picked, dark) {
            (true, _) => accent.colorWithAlphaComponent(0.16),
            (false, true) => NSColor::whiteColor().colorWithAlphaComponent(0.07),
            (false, false) => NSColor::whiteColor().colorWithAlphaComponent(0.7),
        };
        round_fill(r, 10.0, &fill);
        let (x, y, w) = (r.origin.x + 12.0, r.origin.y + 10.0, r.size.width - 24.0);
        let (right, bottom) = (x + w, r.max().y - 10.0);
        let quiet = |warn: bool| if warn { text_color(true) } else { muted.clone() };
        let title = |s: &str| { text(s, x, y, 13.0, semibold(), &ink); };
        let big = |s: &str| text(s, x, y + 18.0, 24.0, semibold(), &ink);
        let corner = |s: &str, warn: bool| text_right(s, right, y, 13.0, regular(), &quiet(warn));
        let note = |line: f64, s: &str, warn: bool| {
            text(s, x, y + 71.0 + 14.0 * line, 11.0, regular(), &quiet(warn));
        };
        let meter = |full: f64, warn: bool| {
            let orange = NSColor::systemOrangeColor();
            bar(x, y + 56.0, w, full, if warn { &orange } else { &accent });
        };
        let degrees = |t: Option<f32>, id: &str| if let Some(t) = t { corner(&format!("{t:.0} °C"), warn(id, &m)) };
        match GROUPS[g].0 {
            "cpu" => {
                title("CPU");
                big(&format!("{:.0}%", m.cpu_active_ratio * 100.0));
                degrees(m.temp.cpu_temp_avg, "cpu_temp");
                draw_cores(&m, right - 56.0, y, &muted, &accent);
                graph(&series(0, 1.0), x, w, bottom, 54.0, &accent);
            }
            "gpu" => {
                title("GPU");
                big(&format!("{:.0}%", m.gpu_active_ratio * 100.0));
                degrees(m.temp.gpu_temp_avg, "gpu_temp");
                graph(&series(1, 1.0), x, w, bottom, 44.0, &accent);
            }
            "mem" => {
                title("Memory");
                let (p, short) = (memory_percent(&m), warn("mem", &m));
                big(&format!("{p:.0}%"));
                meter(p / 100.0, short);
                note(0.0, &format!("{:.1} of {:.0} GB used", gib(m.memory.ram_usage), gib(m.memory.ram_total)), false);
                let level = match m.memory.pressure_level { Some(0) => "Pressure normal, ", Some(_) => "Pressure high, ", None => "" };
                let swap = gib(m.memory.swap_usage);
                let swap = if swap < 0.05 { "no swap".into() } else { format!("swap {swap:.1} GB") };
                note(1.0, &format!("{level}{swap}"), short);
            }
            "net" => {
                title("Network");
                text(&format!("↓ {}", rate(m.net_in)), x, y + 21.0, 13.0, semibold(), &ink);
                text(&format!("↑ {}", rate(m.net_out)), x + w / 2.0, y + 21.0, 13.0, semibold(), &ink);
                // One scale for both ways. The floor keeps idle chatter looking idle.
                let peak = |i: usize| history.iter().fold(0.0, |p: f64, (_, v)| p.max(v[i]));
                let top = peak(2).max(peak(3) * 28.0 / 17.0).max(100_000.0);
                graph(&series(2, top), x, w, bottom - 18.5, 28.0, &accent);
                graph(&series(3, top), x, w, bottom - 17.0, -28.0, &NSColor::systemPinkColor());
            }
            "disk" => {
                title("Disk");
                match (m.disk_free, m.disk_total) {
                    (Some(free), Some(total)) if total > 0 => {
                        let used = total.saturating_sub(free);
                        let end = big(&size(free));
                        text("free", end + 6.0, y + 28.0, 13.0, regular(), &muted);
                        meter(used as f64 / total as f64, warn("disk", &m));
                        note(0.0, &format!("{} of {} used", size(used), size(total)), false);
                    }
                    _ => { big("–"); }
                }
                note(1.0, &format!("R {}, W {}", rate(m.disk_read), rate(m.disk_write)), false);
            }
            "fan" => {
                title("Fans");
                let (speed, share, about) = match fan(&m) {
                    None => ("–".into(), None, "Not available".into()),
                    Some((0, _)) => ("Off".into(), Some(0.0), "The fans are stopped".into()),
                    Some((rpm, share)) => (format!("{} rpm", thousands(rpm)), share,
                        share.map_or(String::new(), |s| format!("{:.0}% of full speed", s * 100.0))),
                };
                big(&speed);
                meter(share.unwrap_or(0.0), false);
                note(0.0, &about, false);
            }
            _ => {
                title("Battery");
                if let Some(w) = watts(&m) {
                    corner(&format!("{w:.0} W"), false);
                }
                let low = warn("battery", &m);
                match m.battery_percent {
                    Some(p) => { big(&format!("{p}%")); meter(p as f64 / 100.0, low); }
                    None => { big("–"); }
                }
                note(0.0, match (m.battery_charging, m.battery_plugged) {
                    (Some(true), _) => "Charging",
                    (_, Some(true)) => "Plugged in",
                    (_, Some(false)) => "On battery",
                    _ => "No battery",
                }, low);
            }
        }
    }
}

/// One small bar for each core, grouped by core type and ending at `right`.
fn draw_cores(m: &Metrics, right: f64, y: f64, muted: &NSColor, accent: &NSColor) {
    let mut x = right;
    for tier in m.cpu_tiers.iter().rev() {
        let label = format!("{} cores", tier.label);
        let name = styled(&label, 11.0, regular(), muted);
        x -= (tier.cores.len() as f64 * 9.0 - 3.0).max(name.size().width);
        name.drawAtPoint(NSPoint::new(x, y + 36.0));
        for (i, core) in tier.cores.iter().enumerate() {
            let (left, h) = (x + 9.0 * i as f64, 32.0 * f64::from(core.active_ratio.clamp(0.0, 1.0)));
            round_fill(rect(left, y, 6.0, 32.0), 2.0, &NSColor::labelColor().colorWithAlphaComponent(0.14));
            if h >= 1.0 {
                round_fill(rect(left, y + 32.0 - h, 6.0, h), h.min(2.0), accent);
            }
        }
        x -= 16.0;
    }
}
