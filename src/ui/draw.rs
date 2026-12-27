//! Shapes and text shared by the menu bar, the panel and Settings. Views are flipped, so y grows down.
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::AnyThread;
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::monitor::{Meter, Tint};

pub fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

pub fn contains(r: NSRect, p: NSPoint) -> bool {
    (r.origin.x..r.max().x).contains(&p.x) && (r.origin.y..r.max().y).contains(&p.y)
}

fn is_dark() -> bool {
    NSAppearance::currentDrawingAppearance().name().to_string().contains("Dark")
}

pub fn ink() -> Retained<NSColor> {
    NSColor::labelColor()
}

pub fn muted() -> Retained<NSColor> {
    NSColor::secondaryLabelColor()
}

/// A faint shade of the text color, for tracks and gridlines.
pub fn shade(alpha: f64) -> Retained<NSColor> {
    ink().colorWithAlphaComponent(alpha)
}

/// The system orange is too pale to read on white, so light mode gets a darker one.
pub fn warning() -> Retained<NSColor> {
    if is_dark() { NSColor::systemOrangeColor() } else { NSColor::colorWithSRGBRed_green_blue_alpha(0.65, 0.31, 0.0, 1.0) }
}

pub fn text_color(warn: bool, normal: Retained<NSColor>) -> Retained<NSColor> {
    if warn { warning() } else { normal }
}

pub fn card(r: NSRect, picked: bool) {
    let fill = match (picked, is_dark()) {
        (true, _) => tint(Tint::Main).colorWithAlphaComponent(0.16),
        (false, true) => NSColor::whiteColor().colorWithAlphaComponent(0.07),
        (false, false) => NSColor::whiteColor().colorWithAlphaComponent(0.7),
    };
    round_fill(r, 10.0, &fill);
}

pub fn tint(t: Tint) -> Retained<NSColor> {
    match t {
        Tint::Main => NSColor::controlAccentColor(),
        Tint::Second => NSColor::systemPinkColor(),
        Tint::Third => NSColor::systemGrayColor(),
        Tint::Empty => shade(0.14),
        Tint::Warn => warning(),
    }
}

pub fn regular() -> NSFontWeight {
    unsafe { NSFontWeightRegular }
}

pub fn semibold() -> NSFontWeight {
    unsafe { NSFontWeightSemibold }
}

pub fn styled(s: &str, size: f64, weight: NSFontWeight, color: &NSColor) -> Retained<NSAttributedString> {
    let font = NSFont::monospacedDigitSystemFontOfSize_weight(size, weight);
    unsafe {
        let attrs = NSDictionary::from_slices(
            &[NSFontAttributeName, NSForegroundColorAttributeName], &[&font as &AnyObject, color]);
        NSAttributedString::initWithString_attributes(NSAttributedString::alloc(), &NSString::from_str(s), Some(&attrs))
    }
}

/// Draws one line with its top left at (x, y) and returns where it ends.
pub fn text(s: &str, x: f64, y: f64, size: f64, weight: NSFontWeight, color: &NSColor) -> f64 {
    let s = styled(s, size, weight, color);
    s.drawAtPoint(NSPoint::new(x, y));
    x + s.size().width
}

/// Draws one line that ends at `right` and returns its width.
pub fn text_right(s: &str, right: f64, y: f64, size: f64, weight: NSFontWeight, color: &NSColor) -> f64 {
    let s = styled(s, size, weight, color);
    let w = s.size().width;
    s.drawAtPoint(NSPoint::new(right - w, y));
    w
}

/// Draws a name, cut with an ellipsis when it is wider than `w`.
pub fn text_within(s: &str, x: f64, y: f64, w: f64, size: f64, color: &NSColor) {
    let (mut kept, mut line) = (s.to_string(), styled(s, size, regular(), color));
    while line.size().width > w && kept.pop().is_some() {
        line = styled(&format!("{}…", kept.trim_end()), size, regular(), color);
    }
    line.drawAtPoint(NSPoint::new(x, y));
}

pub fn round_fill(r: NSRect, radius: f64, color: &NSColor) {
    color.setFill();
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(r, radius, radius).fill();
}

pub fn line(points: &[NSPoint], width: f64, color: &NSColor) {
    let Some((first, rest)) = points.split_first() else { return };
    let path = NSBezierPath::bezierPath();
    path.moveToPoint(*first);
    rest.iter().for_each(|p| path.lineToPoint(*p));
    path.setLineWidth(width);
    path.setLineJoinStyle(NSLineJoinStyle::Round);
    color.setStroke();
    path.stroke();
}

/// Fills between a line and the height `base`.
pub fn area(points: &[NSPoint], base: f64, color: &NSColor) {
    let (Some(first), Some(last)) = (points.first(), points.last()) else { return };
    let path = NSBezierPath::bezierPath();
    path.moveToPoint(NSPoint::new(first.x, base));
    points.iter().for_each(|p| path.lineToPoint(*p));
    path.lineToPoint(NSPoint::new(last.x, base));
    path.closePath();
    color.setFill();
    path.fill();
}

/// A rounded bar whose parts sit side by side with small gaps.
pub fn meter(m: &Meter, r: NSRect) {
    let radius = r.size.height / 2.0;
    round_fill(r, radius, &tint(Tint::Empty));
    NSGraphicsContext::saveGraphicsState_class();
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(r, radius, radius).addClip();
    let mut x = r.origin.x;
    for part in m.parts.iter().filter(|p| p.share > 0.0) {
        let w = part.share * r.size.width;
        tint(part.tint).setFill();
        NSBezierPath::fillRect(rect(x, r.origin.y, (w - 2.0).max(1.0), r.size.height));
        x += w;
    }
    NSGraphicsContext::restoreGraphicsState_class();
}
