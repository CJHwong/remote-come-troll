//! Native macOS session panel. Coordinates in the content list start at its top left.
use crate::i18n::{t, tf};
use crate::model::{Accent, Group, Row, Snapshot};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, rc::Retained, runtime::Sel, sel};
use objc2_app_kit::*;
use objc2_foundation::{
    NSArray, NSNumber, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
};
use objc2_quartz_core::{CABasicAnimation, CAMediaTiming, CAMediaTimingFunction, CAShapeLayer};

pub const WIDTH: f64 = 380.0;
const BEAK: f64 = 7.0;
const HEADER: f64 = 33.0;
const AGE_TAG: isize = 1000;
const ROW: f64 = 46.0;
const MAX_LIST_HEIGHT: f64 = 520.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Picker {
    pub label: String,
    pub options: Vec<String>,
}

define_class!(
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    pub(super) struct ListView;
    unsafe impl NSObjectProtocol for ListView {}
    impl ListView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool { true }
    }
);

impl ListView {
    pub(super) fn make(mtm: MainThreadMarker) -> Retained<Self> {
        // SAFETY: NSView's designated initializer runs on the main thread and returns a retained view.
        unsafe { objc2::msg_send![Self::alloc(mtm), initWithFrame: rect(0., 0., WIDTH, 1.)] }
    }
}

pub(super) fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
    NSRect::new(
        NSPoint::new(x, y),
        NSSize::new(width.max(0.), height.max(0.)),
    )
}

enum Style {
    Header,
    Host,
    Agent,
    Folder,
    Tab,
    Detail,
    StrongDetail,
    Muted,
    Attention,
    Age,
    Message,
}

impl Style {
    fn font(&self) -> Retained<NSFont> {
        // SAFETY: AppKit exports its standard weights as immutable framework constants.
        let regular = unsafe { NSFontWeightRegular };
        // SAFETY: AppKit exports its standard weights as immutable framework constants.
        let medium = unsafe { NSFontWeightMedium };
        // SAFETY: AppKit exports its standard weights as immutable framework constants.
        let semibold = unsafe { NSFontWeightSemibold };
        let (size, weight) = match self {
            Self::Header => (11., semibold),
            Self::Host => (10.5, medium),
            Self::Agent => (11.5, medium),
            Self::Attention => (10., medium),
            Self::Folder => (11.5, regular),
            Self::Tab => (10.5, regular),
            Self::Muted => (10., regular),
            Self::Age => return NSFont::monospacedSystemFontOfSize_weight(10.5, regular),
            Self::Detail | Self::StrongDetail | Self::Message => (11., regular),
        };
        NSFont::systemFontOfSize_weight(size, weight)
    }

    fn color(&self) -> Retained<NSColor> {
        match self {
            Self::Header | Self::Host | Self::Folder | Self::Detail | Self::Message => {
                NSColor::secondaryLabelColor()
            }
            Self::Muted | Self::Tab | Self::Age => NSColor::tertiaryLabelColor(),
            Self::Attention => NSColor::systemOrangeColor(),
            Self::Agent | Self::StrongDetail => NSColor::labelColor(),
        }
    }

    fn field(&self, text: &str, mtm: MainThreadMarker) -> Retained<NSTextField> {
        let field = NSTextField::labelWithString(&NSString::from_str(text), mtm);
        field.setFont(Some(&self.font()));
        field.setTextColor(Some(&self.color()));
        field.setUsesSingleLineMode(true);
        field.setLineBreakMode(if matches!(self, Self::Folder) {
            NSLineBreakMode::ByTruncatingMiddle
        } else {
            NSLineBreakMode::ByTruncatingTail
        });
        field
    }
}

struct Layout<'a> {
    view: &'a NSView,
    target: &'a NSObject,
    mtm: MainThreadMarker,
}

// The label's natural width measures glyphs. Its text cell paints two points
// inside each horizontal edge, even when intrinsicContentSize omits that inset.
fn label_frame(x: f64, top: f64, text_width: f64, height: f64) -> NSRect {
    rect(x - 2., top, text_width + 4., height.ceil())
}

impl Layout<'_> {
    fn label(&self, text: &str, style: Style, x: f64, top: f64, max_width: f64) -> f64 {
        let field = style.field(text, self.mtm);
        let size = field.intrinsicContentSize();
        let limit = max_width.max(0.);
        let width = if matches!(style, Style::Folder) && size.width > limit && limit > 0. {
            // The next label starts after the last visible glyph, including the ellipsis.
            let paragraph = NSMutableParagraphStyle::new();
            paragraph.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
            let font = style.font();
            // SAFETY: AppKit exports these attribute names as immutable framework constants.
            let names = unsafe { [NSFontAttributeName, NSParagraphStyleAttributeName] };
            let attributes =
                objc2_foundation::NSDictionary::<NSString, objc2::runtime::AnyObject>::from_slices(
                    &names,
                    &[&font, &paragraph],
                );
            // SAFETY: The dictionary holds the font and paragraph style that AppKit requires.
            let bounds = unsafe {
                field
                    .stringValue()
                    .boundingRectWithSize_options_attributes_context(
                        NSSize::new(limit, size.height),
                        NSStringDrawingOptions::UsesLineFragmentOrigin
                            | NSStringDrawingOptions::TruncatesLastVisibleLine,
                        Some(&attributes),
                        None,
                    )
            };
            (bounds.size.width * 2.).ceil().min(limit * 2.) / 2.
        } else {
            size.width.min(limit)
        };
        field.setFrame(label_frame(x, top, width, size.height));
        self.view.addSubview(&field);
        width
    }

    fn trailing(&self, text: &str, style: Style, right: f64, top: f64, tag: isize) -> f64 {
        let field = style.field(text, self.mtm);
        let size = field.intrinsicContentSize();
        let width = size.width;
        let left = right - width;
        field.setTag(tag);
        field.setFrame(label_frame(left, top, width, size.height));
        self.view.addSubview(&field);
        left
    }

    fn message(&self, text: &str, top: f64, padding: f64) -> f64 {
        let field = NSTextField::wrappingLabelWithString(&NSString::from_str(text), self.mtm);
        field.setFont(Some(&Style::Message.font()));
        field.setTextColor(Some(&Style::Message.color()));
        let width = WIDTH - 24.;
        field.setPreferredMaxLayoutWidth(width);
        let height = field.intrinsicContentSize().height.ceil();
        field.setFrame(rect(12., top + padding, width, height));
        self.view.addSubview(&field);
        2. * padding + height
    }

    fn line(&self, x: f64, top: f64) {
        let view = NSView::initWithFrame(NSView::alloc(self.mtm), rect(x, top, WIDTH - x, 0.5));
        view.setWantsLayer(true);
        if let Some(layer) = view.layer() {
            layer.setBackgroundColor(Some(&NSColor::separatorColor().CGColor()));
        }
        self.view.addSubview(&view);
    }

    fn button(&self, title: &str, selector: Sel, tag: usize, frame: NSRect) -> Retained<NSButton> {
        // SAFETY: The controller implements each single-sender action passed to this helper.
        let button = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str(title),
                Some(self.target),
                Some(selector),
                self.mtm,
            )
        };
        button.setBordered(false);
        button.setTransparent(true);
        button.setTag(tag as isize);
        button.setFrame(frame);
        button.setToolTip(Some(&NSString::from_str(title)));
        self.view.addSubview(&button);
        button
    }

    fn symbol(&self, name: &str, frame: NSRect) {
        let Some(image) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str(name),
            None,
        ) else {
            return;
        };
        let icon = NSImageView::initWithFrame(NSImageView::alloc(self.mtm), frame);
        icon.setImage(Some(&image));
        icon.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        icon.setContentTintColor(Some(&NSColor::tertiaryLabelColor()));
        self.view.addSubview(&icon);
    }

    fn header(&self, snapshot: &Snapshot) {
        let end = 14. + self.label(t("Agents"), Style::Header, 14., 10., 90.);
        if snapshot.attention > 0 {
            self.label(
                &tf(
                    "{count} need you",
                    &[("count", &snapshot.attention.to_string())],
                ),
                Style::Attention,
                end + 6.,
                11.,
                110.,
            );
        }
        let count: usize = snapshot.groups.iter().map(|g| g.rows.len()).sum();
        if count > 0 {
            let template = if count == 1 {
                "{count} session"
            } else {
                "{count} sessions"
            };
            self.trailing(
                &tf(template, &[("count", &count.to_string())]),
                Style::Muted,
                WIDTH - 14.,
                11.,
                0,
            );
        }
        self.line(0., HEADER - 0.5);
    }

    fn group(&self, group: &Group, top: f64, start: usize) -> f64 {
        let mut end = 14. + self.label(&group.host, Style::Host, 14., top + 7., WIDTH - 110.);
        if group.is_local {
            end += 5. + self.label(t("this machine"), Style::Muted, end + 5., top + 8., 110.);
        }
        if let Some(connection) = &group.connection {
            let connection = match connection.as_str() {
                "connected" => t("connected"),
                "offline" => t("offline"),
                other => other,
            };
            self.label(
                connection,
                Style::Muted,
                end + 5.,
                top + 8.,
                WIDTH - end - 19.,
            );
        }
        let mut y = top + 26.;
        if group.rows.is_empty() && group.connection.as_deref() == Some("connected") {
            y += self.message(t("No active sessions"), y, 8.);
        }
        for (offset, row) in group.rows.iter().enumerate() {
            if offset > 0 {
                self.line(14., y);
                y += 0.5;
            }
            self.row(row, start + offset, y);
            y += ROW;
        }
        y
    }

    fn row(&self, row: &Row, index: usize, top: f64) {
        let tag = AGE_TAG + (index as isize) * 2;
        let age_left = self.trailing(&row.age, Style::Age, WIDTH - 41.5, top + 9., tag);
        let button_right = age_left - 8.;
        // The Swift row ends in a six-point spacer with nine points of stack spacing.
        let right = button_right - 15.;
        let agent_width = self.label(&row.agent, Style::Agent, 29., top + 7., right - 29.);
        let folder_x = 29. + agent_width + 5.;
        let available = (right - folder_x).max(0.);
        let folder_limit = if row.tab.is_some() {
            // The capped title frame receives half the remaining stack proposal.
            // A short folder returns its unused width to the title.
            let remaining = (available - 5.).max(0.);
            remaining - (remaining / 2.).min(150.)
        } else {
            available
        };
        let folder_width = self.label(&row.folder, Style::Folder, folder_x, top + 7., folder_limit);
        if let Some(tab) = &row.tab {
            let x = folder_x + folder_width + 5.;
            self.label(
                &format!("({tab})"),
                Style::Tab,
                x,
                top + 8.,
                (right - x).min(150.),
            );
        }
        let style = if row.detail_primary {
            Style::StrongDetail
        } else {
            Style::Detail
        };
        let detail = style.field(&row.detail, self.mtm);
        detail.setTag(tag + 1);
        detail.setFrame(label_frame(
            29.,
            top + 24.,
            right - 29.,
            detail.intrinsicContentSize().height,
        ));
        self.view.addSubview(&detail);
        dot(self.view, row, top, self.mtm);
        self.symbol("xmark", rect(WIDTH - 27., top + 10., 9., 9.));
        let title = tf(
            "Go to {agent} {folder}",
            &[("agent", &row.agent), ("folder", &row.folder)],
        );
        let frame = rect(0., top, button_right, ROW);
        let button = self.button(&title, sel!(jump:), index, frame);
        // Only the colour of the dot shows the state, and VoiceOver cannot read a colour.
        button.setAccessibilityLabel(Some(&NSString::from_str(&tf(
            "{title}: {state}",
            &[("title", &title), ("state", state_name(row.accent))],
        ))));
        self.button(
            t("Hide this row"),
            sel!(dismiss:),
            index,
            rect(WIDTH - 35., top + 3., 24., 23.),
        );
    }

    fn picker(&self, picker: &Picker) -> f64 {
        self.label(&picker.label, Style::Host, 14., 8., WIDTH - 28.);
        let mut top = 28.;
        for (index, option) in picker.options.iter().enumerate() {
            let icon = if option == t("Open a new tab") {
                "plus.square.on.square"
            } else {
                "macwindow"
            };
            self.symbol(icon, rect(14., top + 8., 13., 12.));
            self.label(option, Style::StrongDetail, 35., top + 7., WIDTH - 49.);
            self.button(option, sel!(pick:), index, rect(0., top, WIDTH, 28.));
            top += 28.;
        }
        self.label(t("Cancel"), Style::Detail, 14., top + 7., 100.);
        self.button(t("Cancel"), sel!(cancel:), 0, rect(0., top, 70., 28.));
        top + 28.
    }
}

// SwiftUI reference frames measured in the 380-point panel at 2x scale.
pub(crate) fn check_row_text(mtm: MainThreadMarker, target: &NSObject, sample: &Row) {
    let mut row = sample.clone();
    row.agent = "Codex".into();
    row.age = "2m".into();
    for (folder, tab, expected_folder_width, expected_tab_x) in [
        (
            "synchronization-project-with-a-very-long-folder-name".into(),
            Some("test"),
            112.5,
            187.,
        ),
        (
            "日本語中文長資料夾名稱".into(),
            Some("這是一個很長的工作階段名稱還有更多字"),
            103.,
            177.5,
        ),
        (
            "abc".into(),
            Some("a long session title that exceeds the maximum title width"),
            20.,
            94.5,
        ),
        ("abc".into(), None, 20., 0.),
    ] {
        row.folder = folder;
        row.tab = tab.map(String::from);
        let list = ListView::make(mtm);
        Layout {
            view: &list,
            target,
            mtm,
        }
        .row(&row, 0, 0.);
        let labels = list.subviews();
        let field = |text: &str| {
            labels
                .iter()
                .find_map(|v| {
                    v.downcast::<NSTextField>()
                        .ok()
                        .filter(|f| f.stringValue().to_string() == text)
                })
                .expect("row text")
        };
        let agent = field("Codex");
        assert!(agent.frame().size.width >= agent.intrinsicContentSize().width + 4.);
        let folder = field(&row.folder);
        assert!(
            (folder.frame().origin.x + 2. - 69.5).abs() <= 0.5,
            "folder origin {:?}",
            folder.frame()
        );
        assert!((folder.frame().size.width - 4. - expected_folder_width).abs() <= 1.);
        assert_eq!(folder.lineBreakMode(), NSLineBreakMode::ByTruncatingMiddle);
        if let Some(title) = &row.tab {
            let title = field(&format!("({title})"));
            assert!((title.frame().origin.x + 2. - expected_tab_x).abs() <= 1.);
            assert!(title.frame().size.width <= 154.);
            assert_eq!(title.lineBreakMode(), NSLineBreakMode::ByTruncatingTail);
        }
    }
}

/// The state behind the colour of the dot.
fn state_name(accent: Accent) -> &'static str {
    match accent {
        Accent::Yellow => t("Needs you"),
        Accent::Red => t("Unread reply"),
        Accent::Green => t("Agent working"),
        Accent::Orange => t("Failed"),
        Accent::Purple => t("Interrupted"),
        Accent::Blue => t("Ready"),
        Accent::Secondary => t("Ended"),
    }
}

/// The agent stopped, but its background task runs on. The ring stands still, because a
/// moving layer in the menu costs energy for as long as the task runs.
fn task_ring(parent: &NSView, top: f64, mtm: MainThreadMarker) {
    const SIZE: f64 = 16.;
    let ring = NSView::initWithFrame(
        NSView::alloc(mtm),
        rect(17. - SIZE / 2., top + 15. - SIZE / 2., SIZE, SIZE),
    );
    ring.setWantsLayer(true);
    parent.addSubview(&ring);
    let Some(layer) = ring.layer() else { return };
    let shape = CAShapeLayer::layer();
    let path = NSBezierPath::bezierPathWithOvalInRect(rect(1., 1., SIZE - 2., SIZE - 2.));
    shape.setPath(Some(&path.CGPath()));
    shape.setFillColor(None);
    shape.setStrokeColor(Some(&NSColor::secondaryLabelColor().CGColor()));
    shape.setLineWidth(1.5);
    let dash = NSNumber::numberWithDouble(3.);
    let gap = NSNumber::numberWithDouble(2.5);
    shape.setLineDashPattern(Some(&NSArray::from_retained_slice(&[dash, gap])));
    layer.addSublayer(&shape);
}

fn dot(parent: &NSView, row: &Row, top: f64, mtm: MainThreadMarker) {
    let size = if row.accent == Accent::Yellow {
        12.
    } else {
        6.
    };
    let dot = NSView::initWithFrame(
        NSView::alloc(mtm),
        rect(17. - size / 2., top + 15. - size / 2., size, size),
    );
    dot.setWantsLayer(true);
    parent.addSubview(&dot);
    let Some(layer) = dot.layer() else { return };
    let color = match row.accent {
        Accent::Yellow => NSColor::systemYellowColor(),
        Accent::Red => NSColor::systemRedColor(),
        Accent::Blue => NSColor::systemBlueColor(),
        Accent::Green => NSColor::systemGreenColor(),
        Accent::Orange => NSColor::systemOrangeColor(),
        Accent::Purple => NSColor::systemPurpleColor(),
        Accent::Secondary => NSColor::secondaryLabelColor(),
    };
    layer.setCornerRadius(size / 2.);
    layer.setBackgroundColor(Some(&color.CGColor()));
    if row.accent == Accent::Yellow {
        let label = Style::StrongDetail.field("?", mtm);
        label.setTextColor(Some(&NSColor::blackColor()));
        let size = label.intrinsicContentSize();
        label.setFrame(rect(
            17. - size.width / 2.,
            top + 15. - size.height / 2.,
            size.width,
            size.height,
        ));
        parent.addSubview(&label);
    }
    if row.tasks > 0 {
        task_ring(parent, top, mtm);
    }
    if row.working {
        let animation =
            CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str("opacity")));
        // SAFETY: An opacity animation accepts boxed NSNumber values for these properties.
        unsafe {
            animation.setFromValue(Some(&NSNumber::numberWithDouble(1.)));
            animation.setToValue(Some(&NSNumber::numberWithDouble(0.25)));
        }
        animation.setDuration(0.9);
        animation.setAutoreverses(true);
        animation.setRepeatCount(f32::INFINITY);
        animation.setTimingFunction(Some(&CAMediaTimingFunction::functionWithName(
            &NSString::from_str("easeInEaseOut"),
        )));
        layer.addAnimation_forKey(&animation, Some(&NSString::from_str("pulse")));
    }
}

fn material(mtm: MainThreadMarker, height: f64, beak_x: f64) -> Retained<NSVisualEffectView> {
    let effect = NSVisualEffectView::initWithFrame(
        NSVisualEffectView::alloc(mtm),
        rect(0., 0., WIDTH, height),
    );
    effect.setMaterial(NSVisualEffectMaterial::Popover);
    effect.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
    effect.setState(NSVisualEffectState::Active);
    effect.setWantsLayer(true);
    let body = height - BEAK;
    let x = beak_x.clamp(18., WIDTH - 18.);
    let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
        rect(0., 0., WIDTH, body),
        10.,
        10.,
    );
    path.moveToPoint(NSPoint::new(x - 8., body));
    path.lineToPoint(NSPoint::new(x, height));
    path.lineToPoint(NSPoint::new(x + 8., body));
    path.closePath();
    let mask = CAShapeLayer::layer();
    mask.setPath(Some(&path.CGPath()));
    if let Some(layer) = effect.layer() {
        // SAFETY: A new detached shape layer is a valid mask for exactly this effect.
        unsafe {
            layer.setMask(Some(&mask));
        }
    }
    effect
}

fn scroll_offset(panel: &NSPanel) -> f64 {
    let Some(content) = panel.contentView() else {
        return 0.;
    };
    content
        .subviews()
        .iter()
        .find_map(|child| {
            let scroll = child.downcast_ref::<NSScrollView>()?;
            Some(scroll.documentVisibleRect().origin.y)
        })
        .unwrap_or_default()
}

/// Keep a tracking button, running dot and scroll gesture alive across clock ticks.
/// The age uses a monospaced font, so only a change in length requires layout.
pub fn update_text(panel: &NSPanel, old: &Snapshot, new: &Snapshot) -> bool {
    if old.attention != new.attention
        || old.empty_hint != new.empty_hint
        || old.groups.len() != new.groups.len()
    {
        return false;
    }
    let mut rows = Vec::new();
    for (before, after) in old.groups.iter().zip(&new.groups) {
        if before.host != after.host
            || before.connection != after.connection
            || before.is_local != after.is_local
            || before.rows.len() != after.rows.len()
        {
            return false;
        }
        for (a, b) in before.rows.iter().zip(&after.rows) {
            if a.id != b.id
                || a.agent != b.agent
                || a.folder != b.folder
                || a.tab != b.tab
                || a.working != b.working
                || (a.tasks > 0) != (b.tasks > 0)
                || a.accent != b.accent
                || a.detail_primary != b.detail_primary
                || a.age.len() != b.age.len()
            {
                return false;
            }
            rows.push((a, b));
        }
    }
    if rows
        .iter()
        .all(|(a, b)| a.age == b.age && a.detail == b.detail)
    {
        return true;
    }
    let Some(content) = panel.contentView() else {
        return false;
    };
    let children = content.subviews();
    let Some(list) = children.iter().nth(1) else {
        return false;
    };
    let document = if let Some(scroll) = list.downcast_ref::<NSScrollView>() {
        let Some(document) = scroll.documentView() else {
            return false;
        };
        document
    } else {
        list
    };
    for child in document.subviews().iter() {
        let Some(label) = child.downcast_ref::<NSTextField>() else {
            continue;
        };
        let tag = label.tag() - AGE_TAG;
        if tag < 0 {
            continue;
        }
        let Some((a, b)) = rows.get(tag as usize / 2) else {
            return false;
        };
        let (previous, current) = if tag % 2 == 0 {
            (&a.age, &b.age)
        } else {
            (&a.detail, &b.detail)
        };
        if previous != current {
            label.setStringValue(&NSString::from_str(current));
        }
    }
    true
}

#[allow(clippy::too_many_arguments)]
pub fn render(
    mtm: MainThreadMarker,
    panel: &NSPanel,
    target: &NSObject,
    snapshot: &Snapshot,
    picker: Option<&Picker>,
    status: Option<&str>,
    max_height: f64,
    beak_x: f64,
) -> f64 {
    let list = ListView::make(mtm);
    let layout = Layout {
        view: &list,
        target,
        mtm,
    };
    let content_height = if let Some(picker) = picker {
        layout.picker(picker)
    } else if let Some(hint) = &snapshot.empty_hint {
        layout.message(hint, 0., 18.)
    } else {
        let mut y = 0.;
        let mut index = 0;
        for group in &snapshot.groups {
            y = layout.group(group, y, index);
            index += group.rows.len();
        }
        y
    };
    list.setFrameSize(NSSize::new(WIDTH, content_height));
    let footer = ListView::make(mtm);
    let footer_height = status.map_or(0., |text| {
        let layout = Layout {
            view: &footer,
            target,
            mtm,
        };
        layout.line(0., 0.);
        layout.message(text, 1., 7.) + 1.
    });
    // Swift switches to a scroll view from a row-count estimate. Match its
    // viewport height even when the estimate slightly exceeds the measured list.
    let estimated = if let Some(picker) = picker {
        80. + picker.options.len() as f64 * 30.
    } else if snapshot.empty_hint.is_some() {
        60.
    } else {
        snapshot
            .groups
            .iter()
            .map(|group| {
                let empty =
                    group.rows.is_empty() && group.connection.as_deref() == Some("connected");
                29. + group.rows.len() as f64 * 50. + if empty { 30. } else { 0. }
            })
            .sum()
    };
    let chrome = HEADER + footer_height;
    let body_height = if estimated > MAX_LIST_HEIGHT {
        48. + MAX_LIST_HEIGHT + if status.is_some() { 30. } else { 0. }
    } else {
        chrome + content_height
    };
    let height = body_height.clamp(60., max_height.max(60.)) + BEAK;
    let visible = (height - BEAK - chrome).max(1.);
    let offset = scroll_offset(panel);
    let effect = material(mtm, height, beak_x);
    let header = ListView::make(mtm);
    header.setFrame(rect(0., height - BEAK - HEADER, WIDTH, HEADER));
    Layout {
        view: &header,
        target,
        mtm,
    }
    .header(snapshot);
    effect.addSubview(&header);
    if visible < content_height {
        let scroll = NSScrollView::initWithFrame(
            NSScrollView::alloc(mtm),
            rect(0., footer_height, WIDTH, visible),
        );
        scroll.setHasVerticalScroller(true);
        scroll.setScrollerStyle(NSScrollerStyle::Overlay);
        scroll.setAutohidesScrollers(true);
        scroll.setDrawsBackground(false);
        scroll.setDocumentView(Some(&list));
        effect.addSubview(&scroll);
        let clip = scroll.contentView();
        clip.scrollToPoint(NSPoint::new(0., offset.clamp(0., content_height - visible)));
        scroll.reflectScrolledClipView(&clip);
    } else {
        list.setFrameOrigin(NSPoint::new(0., height - BEAK - HEADER - content_height));
        effect.addSubview(&list);
    }
    if footer_height > 0. {
        footer.setFrame(rect(0., 0., WIDTH, footer_height));
        effect.addSubview(&footer);
    }
    let frame = panel.frame();
    if frame.size != NSSize::new(WIDTH, height) {
        // Keep the top fixed during a resize, as the status button anchors it.
        panel.setFrame_display(
            rect(
                frame.origin.x,
                frame.origin.y + frame.size.height - height,
                WIDTH,
                height,
            ),
            false,
        );
    }
    panel.setContentView(Some(&effect));
    height
}
