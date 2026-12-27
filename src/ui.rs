//! AppKit: the menu bar item, and the app that ties the panel and Settings to the samples.
mod draw;
mod panel;
mod settings;
mod strip;

use std::cell::{Cell, OnceCell, RefCell};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use dispatch2::DispatchQueue;
use macmon::Metrics;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::config::{Config, INTERVALS};
use crate::history::History;
use crate::monitor::{ALL, Monitor, items};
use crate::processes;
use panel::PanelView;
use settings::Settings;
use strip::{Slot, Span};

/// What the panel shows.
#[derive(Clone)]
enum View {
    Rows,
    Detail(&'static dyn Monitor),
    /// The processes of the app with this name, opened from a detail view.
    App(&'static dyn Monitor, String),
}

impl View {
    /// The stat whose apps it needs.
    fn monitor(&self) -> Option<&'static dyn Monitor> {
        match self { Self::Rows => None, Self::Detail(m) | Self::App(m, _) => Some(*m) }
    }
}

/// The background jobs, started once the app is ready. Both get the seconds between updates.
#[derive(Clone, Copy)]
pub struct Jobs {
    pub sample: fn(Arc<AtomicU64>),
    /// Also told whose apps are on screen.
    pub watch_apps: fn(Receiver<Option<&'static dyn Monitor>>, Arc<AtomicU64>),
}

thread_local!(static APP: OnceCell<Retained<App>> = const { OnceCell::new() });

pub fn on_main(f: impl FnOnce(&App) + Send + 'static) {
    DispatchQueue::main().exec_async(move || with_app(f));
}

fn with_app(f: impl FnOnce(&App)) {
    APP.with(|a| if let Some(a) = a.get() { f(a) });
}

pub fn run(jobs: Jobs) {
    let mtm = MainThreadMarker::new().expect("main thread");
    let ns_app = NSApplication::sharedApplication(mtm);
    ns_app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let app = App::new(mtm, jobs);
    ns_app.setDelegate(Some(ProtocolObject::from_ref(&*app)));
    APP.with(|a| a.set(app).ok());
    ns_app.run();
}

pub struct Ivars {
    jobs: Jobs,
    interval: Arc<AtomicU64>,
    config: RefCell<Config>,
    history: RefCell<History>,
    view: RefCell<View>,
    /// Tells the app job about `view`.
    views: OnceCell<Sender<Option<&'static dyn Monitor>>>,
    /// Every app for the open stat, or None until the first list is in.
    apps: RefCell<Option<Vec<processes::App>>>,
    item: OnceCell<Retained<NSStatusItem>>,
    /// What the menu bar item shows now, to skip needless redraws.
    drawn: RefCell<Option<(Vec<Slot>, Option<&'static str>)>>,
    /// The menu bar item that was clicked.
    picked: Cell<&'static str>,
    dragged: Cell<Option<&'static str>>,
    popover: OnceCell<(Retained<NSPopover>, Retained<PanelView>)>,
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
            let (iv, (tell, views)) = (self.ivars(), channel());
            iv.views.set(tell).ok();
            let (jobs, interval) = (iv.jobs, iv.interval.clone());
            std::thread::spawn(move || (jobs.sample)(interval));
            let interval = iv.interval.clone();
            std::thread::spawn(move || (jobs.watch_apps)(views, interval));
        }
    }

    unsafe impl NSPopoverDelegate for App {
        #[unsafe(method(popoverDidClose:))]
        fn popover_closed(&self, _: &NSNotification) {
            // A click on another stat may have reopened the panel already.
            if !self.is_open() {
                self.ivars().closed_at.set(Some(Instant::now()));
                self.set_view(View::Rows);
                self.end_session();
                self.draw_item();
            }
        }
    }

    impl App {
        // macOS 26 and earlier: a press in the menu bar, which may become a click or a drag.
        #[unsafe(method(itemPressed:))]
        fn item_pressed(&self, _: &AnyObject) {
            // The press itself may have closed the panel just before this runs.
            let just_closed = self.ivars().closed_at.get().is_some_and(|t| t.elapsed() < Duration::from_millis(250));
            let was_open = self.is_open() || just_closed;
            if self.drag_in_menu_bar() {
                return;
            }
            let same = self.pick_clicked_item();
            if !(same && was_open) {
                self.show_panel();
            } else if self.is_open() {
                self.popover().0.close();
            }
        }

        // macOS 27: the system opens and closes the panel through these two.
        #[unsafe(method(statusItem:didBeginExpandedInterfaceSession:))]
        fn session_began(&self, _: &NSStatusItem, _: &AnyObject) {
            self.pick_clicked_item();
            self.show_panel();
        }

        #[unsafe(method(statusItemDidEndExpandedInterfaceSession:animated:))]
        fn session_ended(&self, _: &NSStatusItem, _: Bool) {
            self.popover().0.close();
        }

        #[unsafe(method(openDetail:))]
        fn open_detail(&self, sender: &NSButton) {
            if let Some(monitor) = ALL.get(sender.tag() as usize) {
                self.set_view(View::Detail(*monitor));
                self.arrange_panel();
            }
        }

        #[unsafe(method(openApp:))]
        fn open_app(&self, sender: &NSButton) {
            let name = {
                let apps = self.ivars().apps.borrow();
                processes::busiest(apps.as_deref().unwrap_or_default()).nth(sender.tag() as usize).map(|a| a.owner.name.clone())
            };
            let monitor = self.ivars().view.borrow().monitor();
            if let (Some(monitor), Some(name)) = (monitor, name) {
                self.set_view(View::App(monitor, name));
                self.arrange_panel();
            }
        }

        #[unsafe(method(goBack:))]
        fn go_back(&self, _: Option<&AnyObject>) {
            let back = match &*self.ivars().view.borrow() {
                View::App(monitor, _) => View::Detail(*monitor),
                _ => View::Rows,
            };
            self.set_view(back);
            self.arrange_panel();
        }

        #[unsafe(method(quit:))]
        fn quit(&self, _: Option<&AnyObject>) {
            NSApplication::sharedApplication(self.mtm()).terminate(None);
        }

        #[unsafe(method(openSettings:))]
        fn open_settings(&self, _: Option<&AnyObject>) {
            self.popover().0.close();
            let s = self.ivars().settings.get_or_init(|| Settings::new(self));
            s.refresh(&self.ivars().config.borrow());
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

        #[unsafe(method(toggleItem:))]
        fn toggle_item(&self, sender: &NSButton) {
            if let Some((_, item)) = items().nth(sender.tag() as usize) {
                self.change(|c| c.toggle_item(item.id));
            }
        }

        #[unsafe(method(toggleMonitor:))]
        fn toggle_monitor(&self, sender: &NSButton) {
            if let Some(monitor) = ALL.get(sender.tag() as usize) {
                self.change(|c| c.toggle_monitor(*monitor));
            }
        }

        #[unsafe(method(pickInterval:))]
        fn pick_interval(&self, sender: &NSSegmentedControl) {
            if let Some(&secs) = INTERVALS.get(sender.selectedSegment() as usize) {
                self.ivars().interval.store(secs, Ordering::Relaxed);
                self.change(|c| c.interval = secs);
            }
        }
    }
);

impl App {
    fn new(mtm: MainThreadMarker, jobs: Jobs) -> Retained<Self> {
        let config = Config::load();
        let this = Self::alloc(mtm).set_ivars(Ivars {
            jobs,
            interval: Arc::new(AtomicU64::new(config.interval)),
            config: RefCell::new(config),
            history: Default::default(),
            view: RefCell::new(View::Rows),
            views: OnceCell::new(),
            apps: Default::default(),
            item: OnceCell::new(),
            drawn: Default::default(),
            picked: Cell::new(""),
            dragged: Cell::new(None),
            popover: OnceCell::new(),
            closed_at: Cell::new(None),
            settings: OnceCell::new(),
        });
        unsafe { msg_send![super(this), init] }
    }

    // ---- news from the background jobs ----

    pub fn fail(&self, error: &str) {
        let alert = NSAlert::new(self.mtm());
        alert.setMessageText(ns_string!("Pstats can't read this Mac's sensors"));
        alert.setInformativeText(&NSString::from_str(error));
        alert.runModal();
        NSApplication::sharedApplication(self.mtm()).terminate(None);
    }

    pub fn update(&self, m: Metrics) {
        self.ivars().history.borrow_mut().push(Instant::now(), m);
        self.draw_item();
        if self.is_open() {
            self.arrange_panel();
        }
        if let Some(s) = self.ivars().settings.get().filter(|s| s.window.isVisible()) {
            s.redraw_strip();
        }
    }

    pub fn show_apps(&self, monitor: &'static dyn Monitor, mut apps: Vec<processes::App>) {
        // A late list may belong to a view that has closed since.
        if self.ivars().view.borrow().monitor().is_some_and(|v| v.id() == monitor.id()) {
            {
                let mut shown = self.ivars().apps.borrow_mut();
                if let Some(shown) = shown.as_ref().filter(|_| self.popover().1.is_pointing_at_list()) {
                    processes::hold_order(&mut apps, shown);
                }
                *shown = Some(apps);
            }
            self.arrange_panel();
        }
    }

    // ---- settings ----

    /// Applies, shows and saves a change to the settings.
    fn change(&self, f: impl FnOnce(&mut Config)) {
        f(&mut self.ivars().config.borrow_mut());
        self.draw_item();
        let config = self.ivars().config.borrow();
        if let Some(s) = self.ivars().settings.get() {
            s.refresh(&config);
        }
        if let Err(e) = config.save() {
            eprintln!("pstats: settings not saved: {e}");
        }
    }

    /// Moves a dragged item when the pointer has passed a neighbour.
    fn drag(&self, item: &str, spans: &[Span], x: f64) {
        if let Some(target) = strip::drop_target(spans, item, x) {
            self.change(|c| c.move_to(item, target));
        }
    }

    // ---- menu bar ----

    /// What the menu bar shows, left to right.
    fn slots(&self) -> Vec<Slot> {
        let (history, config) = (self.ivars().history.borrow(), self.ivars().config.borrow());
        let slot = |(monitor, item): (&'static dyn Monitor, &'static crate::monitor::Item)| {
            Slot { monitor, item, chip: monitor.chip(item.id, history.latest()) }
        };
        config.shown().into_iter().map(slot).collect()
    }

    fn item(&self) -> &NSStatusItem {
        self.ivars().item.get_or_init(|| {
            let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
            item.setAutosaveName(Some(ns_string!("pstats")));
            if item.respondsToSelector(sel!(setExpandedInterfaceDelegate:)) {
                let _: () = unsafe { msg_send![&*item, setExpandedInterfaceDelegate: self] };
            } else if let Some(button) = item.button(self.mtm()) {
                unsafe {
                    button.setTarget(Some(self));
                    button.setAction(Some(sel!(itemPressed:)));
                }
                button.sendActionOn(NSEventMask::LeftMouseDown);
            }
            item
        })
    }

    fn draw_item(&self) {
        let iv = self.ivars();
        let lit = iv.dragged.get().or_else(|| self.is_open().then(|| iv.picked.get()));
        let new = (self.slots(), lit);
        if iv.drawn.borrow().as_ref() == Some(&new) {
            return;
        }
        if let Some(button) = self.item().button(self.mtm()) {
            button.setImage(Some(&strip::image(new.0.clone(), new.1)));
        }
        *iv.drawn.borrow_mut() = Some(new);
    }

    /// Where each item sits inside the menu bar button, and the pointer in the same coordinates.
    fn menu_bar_spans(&self) -> Option<(Vec<Span>, f64)> {
        let button = self.item().button(self.mtm())?;
        let pointer = button.window()?.convertPointFromScreen(NSEvent::mouseLocation());
        Some((strip::spans(&self.slots(), button.bounds().size.width), button.convertPoint_fromView(pointer, None).x))
    }

    /// Works out which item is under the pointer. Returns whether it was already the picked one.
    fn pick_clicked_item(&self) -> bool {
        // Opened from the keyboard, the pointer is elsewhere and the last item stays picked.
        let Some(item) = self.menu_bar_spans().and_then(|(spans, x)| strip::hit(&spans, x)) else { return true };
        self.ivars().picked.replace(item) == item
    }

    /// Follows the pointer until the button is let go. Returns whether that was a drag.
    fn drag_in_menu_bar(&self) -> bool {
        let Some((spans, start)) = self.menu_bar_spans() else { return false };
        let Some(item) = strip::hit(&spans, start) else { return false };
        let ns_app = NSApplication::sharedApplication(self.mtm());
        let events = NSEventMask::LeftMouseDragged | NSEventMask::LeftMouseUp;
        let dragged = &self.ivars().dragged;
        loop {
            let soon = NSDate::dateWithTimeIntervalSinceNow(0.1);
            let mode = unsafe { NSEventTrackingRunLoopMode };
            match ns_app.nextEventMatchingMask_untilDate_inMode_dequeue(events, Some(&soon), mode, true) {
                Some(e) if e.r#type() == NSEventType::LeftMouseUp => {
                    // The menu bar button is waiting for this one too.
                    ns_app.postEvent_atStart(&e, true);
                    break;
                }
                Some(_) => {
                    let Some((spans, x)) = self.menu_bar_spans() else { break };
                    if dragged.get().is_none() && (x - start).abs() > 4.0 {
                        dragged.set(Some(item));
                        self.popover().0.close();
                        self.draw_item();
                    }
                    if dragged.get().is_some() {
                        self.drag(item, &spans, x);
                    }
                }
                None if NSEvent::pressedMouseButtons() & 1 == 0 => break,
                None => {}
            }
        }
        let moved = dragged.take().is_some();
        self.draw_item();
        moved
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

    fn popover(&self) -> &(Retained<NSPopover>, Retained<PanelView>) {
        self.ivars().popover.get_or_init(|| {
            let view = PanelView::new(self);
            let controller = NSViewController::new(self.mtm());
            controller.setView(&view);
            let p = NSPopover::new(self.mtm());
            p.setContentViewController(Some(&controller));
            p.setBehavior(NSPopoverBehavior::Transient);
            p.setAnimates(false);
            p.setDelegate(Some(ProtocolObject::from_ref(self)));
            (p, view)
        })
    }

    fn is_open(&self) -> bool {
        self.ivars().popover.get().is_some_and(|(p, _)| p.isShown())
    }

    fn set_view(&self, view: View) {
        let iv = self.ivars();
        let monitor = view.monitor();
        if iv.view.replace(view).monitor().map(|v| v.id()) != monitor.map(|v| v.id()) {
            iv.apps.take();
            if let Some(tell) = iv.views.get() {
                tell.send(monitor).ok();
            }
        }
    }

    /// Fits the panel to its current view and redraws it.
    fn arrange_panel(&self) {
        let (popover, view) = self.popover();
        let size = view.arrange(self);
        if popover.contentSize() != size {
            popover.setContentSize(size);
        }
    }

    fn show_panel(&self) {
        let Some(button) = self.item().button(self.mtm()) else { return };
        let mut anchor = button.bounds();
        let spans = self.menu_bar_spans().map(|s| s.0).unwrap_or_default();
        if let Some(s) = spans.iter().find(|s| s.item == self.ivars().picked.get()) {
            (anchor.origin.x, anchor.size.width) = (s.x, s.w);
        }
        self.set_view(View::Rows);
        self.arrange_panel();
        let (popover, view) = self.popover();
        view.point_at(None);
        popover.showRelativeToRect_ofView_preferredEdge(anchor, &button, NSRectEdge::MinY);
        if let Some(w) = view.window() {
            w.makeKeyWindow();
        }
        self.draw_item();
    }
}
