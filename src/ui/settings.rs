//! The settings window.
use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadOnly, sel};
use objc2_app_kit::*;
use objc2_foundation::*;

use super::App;
use super::draw::rect;
use super::strip::StripView;
use crate::config::{Config, INTERVALS, MAX_ITEMS};
use crate::monitor::{ALL, items};

const SIZE: NSSize = NSSize::new(580.0, 540.0);
const LEFT: f64 = 24.0;
const WIDTH: f64 = SIZE.width - 2.0 * LEFT;
const ROW: f64 = 38.0;

pub struct Settings {
    pub window: Retained<NSWindow>,
    /// In the order of `ALL`. The tag of each is its place.
    monitors: Vec<Retained<NSButton>>,
    /// In the order of `items()`. The tag of each is its place.
    items: Vec<Retained<NSButton>>,
    strip: Retained<StripView>,
    count: Retained<NSTextField>,
}

impl Settings {
    pub fn new(app: &App) -> Self {
        let mtm = app.mtm();
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::ZERO, SIZE),
                NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(ns_string!("Pstats settings"));
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        window.setTitlebarAppearsTransparent(true);
        window.center();
        let root = window.contentView().expect("new windows have a content view");
        // Window coordinates start at the bottom; the numbers below read top to bottom.
        let put = |v: &NSView, x: f64, y: f64, w: f64, h: f64| {
            v.setFrame(rect(x, SIZE.height - y - h, w, h));
            root.addSubview(v);
        };
        let title = |text: &str, size: f64| {
            let l = NSTextField::labelWithString(&NSString::from_str(text), mtm);
            l.setFont(Some(&NSFont::boldSystemFontOfSize(size)));
            l
        };
        let check = |name: &str, action, tag: usize| {
            let b = unsafe { NSButton::checkboxWithTitle_target_action(&NSString::from_str(name), Some(app), Some(action), mtm) };
            b.setTag(tag as isize);
            b
        };
        let line = |y: f64| {
            let b = NSBox::new(mtm);
            b.setBoxType(NSBoxType::Separator);
            put(&b, LEFT, y, WIDTH, 1.0);
        };

        put(&title("Pstats settings", 17.0), LEFT, 6.0, 300.0, 24.0);
        let done = unsafe { NSButton::buttonWithTitle_target_action(ns_string!("Done"), Some(app), Some(sel!(closeSettings:)), mtm) };
        done.setKeyEquivalent(ns_string!("\r"));
        put(&done, LEFT + WIDTH - 80.0, 3.0, 80.0, 30.0);

        put(&title("Drag to reorder the menu bar", 13.0), LEFT, 52.0, 300.0, 18.0);
        let count = NSTextField::labelWithString(ns_string!(""), mtm);
        count.setTextColor(Some(&NSColor::secondaryLabelColor()));
        count.setAlignment(NSTextAlignment::Right);
        put(&count, LEFT + WIDTH - 200.0, 52.0, 200.0, 18.0);
        let strip = StripView::new(mtm);
        put(&strip, LEFT, 78.0, WIDTH, 52.0);

        put(&title("Use this stat", 13.0), LEFT, 152.0, 180.0, 18.0);
        put(&title("Show in the menu bar", 13.0), LEFT + 190.0, 152.0, 300.0, 18.0);
        let (mut monitors, mut boxes) = (vec![], vec![]);
        for (row, monitor) in ALL.iter().enumerate() {
            let y = 176.0 + ROW * row as f64;
            line(y);
            let b = check(monitor.name(), sel!(toggleMonitor:), row);
            b.setFont(Some(&NSFont::boldSystemFontOfSize(13.0)));
            put(&b, LEFT, y + 9.0, 186.0, 20.0);
            monitors.push(b);
            for (column, item) in monitor.items().iter().enumerate() {
                let b = check(item.name, sel!(toggleItem:), boxes.len());
                put(&b, LEFT + 190.0 + 170.0 * column as f64, y + 9.0, 160.0, 20.0);
                boxes.push(b);
            }
        }
        let end = 176.0 + ROW * ALL.len() as f64;
        line(end);

        put(&title("Update every", 13.0), LEFT, end + 28.0, 100.0, 18.0);
        let names = INTERVALS.map(|n| NSString::from_str(&format!("{n} second{}", if n == 1 { "" } else { "s" })));
        let speed = unsafe {
            NSSegmentedControl::segmentedControlWithLabels_trackingMode_target_action(
                &NSArray::from_retained_slice(&names), NSSegmentSwitchTracking::SelectOne, Some(app), Some(sel!(pickInterval:)), mtm)
        };
        let current = app.ivars().config.borrow().interval;
        speed.setSelectedSegment(INTERVALS.iter().position(|&n| n == current).unwrap_or(1) as isize);
        put(&speed, LEFT + WIDTH - 270.0, end + 24.0, 270.0, 26.0);
        Self { window, monitors, items: boxes, strip, count }
    }

    /// Shows the current choices.
    pub fn refresh(&self, config: &Config) {
        let state = |on| if on { NSControlStateValueOn } else { NSControlStateValueOff };
        for (b, monitor) in self.monitors.iter().zip(ALL) {
            b.setState(state(config.is_on(monitor)));
        }
        for (b, (monitor, item)) in self.items.iter().zip(items()) {
            b.setState(state(config.is_on(monitor) && config.is_picked(item.id)));
            b.setEnabled(config.can_toggle(item.id));
        }
        self.count.setStringValue(&NSString::from_str(&format!("{} of {MAX_ITEMS} places used", config.shown().len())));
        self.redraw_strip();
    }

    pub fn redraw_strip(&self) {
        self.strip.setNeedsDisplay(true);
    }
}
