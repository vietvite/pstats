//! The row of stats, in the menu bar and in Settings.
use std::cell::Cell;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::*;
use objc2_foundation::*;

use super::draw::*;
use super::with_app;
use crate::monitor::{Chip, Item, Monitor};

pub const HEIGHT: f64 = 22.0;
/// Space on each side of a stat.
const PAD: f64 = 4.5;

/// One stat as it shows now.
#[derive(Clone)]
pub struct Slot {
    pub monitor: &'static dyn Monitor,
    pub item: &'static Item,
    pub chip: Chip,
}

impl PartialEq for Slot {
    fn eq(&self, other: &Self) -> bool {
        self.item.id == other.item.id && self.chip == other.chip
    }
}

/// Where a stat sits.
#[derive(Clone, Copy)]
pub struct Span {
    pub item: &'static str,
    pub x: f64,
    pub w: f64,
}

/// Font sizes of the two lines.
fn sizes(pair: bool) -> (f64, f64) {
    if pair { (10.0, 10.0) } else { (8.0, 11.5) }
}

fn slot_width(s: &Slot) -> f64 {
    let (top, low) = sizes(s.chip.pair);
    let width = |s: &str, size| styled(s, size, semibold(), &ink()).size().width;
    width(&s.chip.top, top).max(width(s.item.widest, low)).max(width(&s.chip.low, low)).ceil() + 2.0 * PAD
}

fn width(slots: &[Slot]) -> f64 {
    slots.iter().map(slot_width).sum()
}

/// The place of each stat when the row is centered in `outer`.
pub fn spans(slots: &[Slot], outer: f64) -> Vec<Span> {
    let mut x = (outer - width(slots)) / 2.0;
    slots.iter().map(|s| {
        let w = slot_width(s);
        x += w;
        Span { item: s.item.id, x: x - w, w }
    }).collect()
}

pub fn hit(spans: &[Span], x: f64) -> Option<&'static str> {
    spans.iter().find(|s| (s.x..s.x + s.w).contains(&x)).map(|s| s.item)
}

/// The neighbour that a dragged stat should trade places with. Only past that one's middle, so
/// stats of different widths don't flicker.
pub fn drop_target(spans: &[Span], dragged: &str, x: f64) -> Option<&'static str> {
    let from = spans.iter().position(|s| s.item == dragged)?;
    let before = spans[..from].iter().find(|s| x < s.x + s.w / 2.0);
    let after = || spans[from + 1..].iter().rev().find(|s| x > s.x + s.w / 2.0);
    before.or_else(after).map(|s| s.item)
}

fn paint(slots: &[Slot], lit: Option<&str>, outer: f64, y: f64) {
    for (s, span) in slots.iter().zip(spans(slots, outer)) {
        if lit == Some(span.item) {
            round_fill(rect(span.x, y, span.w, HEIGHT), 5.0, &shade(0.18));
        }
        let (c, color) = (&s.chip, text_color(s.chip.warn, ink()));
        let (top, low) = sizes(c.pair);
        let faded = if c.pair { color.clone() } else { color.colorWithAlphaComponent(0.75) };
        for (s, size, color, dy) in [(&c.top, top, &faded, 0.0), (&c.low, low, &color, if c.pair { 10.0 } else { 8.0 })] {
            let s = styled(s, size, semibold(), color);
            // Pairs line up on the left so their arrows or letters stay put.
            let dx = if c.pair { PAD } else { (span.w - s.size().width) / 2.0 };
            s.drawAtPoint(NSPoint::new(span.x + dx, y + dy - 0.5));
        }
    }
}

/// The picture for the menu bar, or an icon when nothing is chosen.
pub fn image(slots: Vec<Slot>, lit: Option<&'static str>) -> Retained<NSImage> {
    if slots.is_empty() {
        let icon = NSImage::imageWithSystemSymbolName_accessibilityDescription(ns_string!("chart.bar.fill"), Some(ns_string!("Pstats")));
        return icon.unwrap_or_default();
    }
    let warn = slots.iter().any(|s| s.chip.warn);
    let words: Vec<_> = slots.iter().map(|s| format!("{} {}: {}", s.monitor.name(), s.item.name, s.chip.spoken())).collect();
    let size = NSSize::new(width(&slots), HEIGHT);
    let draw = RcBlock::new(move |r: NSRect| -> Bool {
        paint(&slots, lit, r.size.width, 0.0);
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
    #[ivars = Cell<Option<&'static str>>]
    pub struct StripView;

    impl StripView {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw(&self, _: NSRect) {
            let outer = self.bounds().size.width;
            round_fill(self.bounds(), 10.0, &shade(0.08));
            with_app(|a| {
                let slots = a.slots();
                paint(&slots, self.ivars().get(), outer, 12.0);
                // Grips show that these can be dragged.
                for s in spans(&slots, outer) {
                    for i in 0..6 {
                        let (dx, dy) = ((i % 3) as f64 * 4.0 - 5.0, (i / 3) as f64 * 4.0);
                        round_fill(rect(s.x + s.w / 2.0 + dx, 40.0 + dy, 2.0, 2.0), 1.0, &muted());
                    }
                }
            });
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, e: &NSEvent) {
            with_app(|a| self.ivars().set(hit(&spans(&a.slots(), self.bounds().size.width), self.x(e))));
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, e: &NSEvent) {
            let Some(item) = self.ivars().get() else { return };
            with_app(|a| a.drag(item, &spans(&a.slots(), self.bounds().size.width), self.x(e)));
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _: &NSEvent) {
            self.ivars().set(None);
            self.setNeedsDisplay(true);
        }
    }
);

impl StripView {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Cell::new(None));
        unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] }
    }

    fn x(&self, e: &NSEvent) -> f64 {
        self.convertPoint_fromView(e.locationInWindow(), None).x
    }
}
