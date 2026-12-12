//! Three template-image rows mirror the session panel. Only the working highlight moves.
use crate::worker::Request;
use block2::RcBlock;
use objc2::{
    MainThreadMarker,
    rc::Retained,
    runtime::{Bool, ProtocolObject},
};
use objc2_app_kit::*;
use objc2_foundation::{
    NSDistributedNotificationCenter, NSNotificationCenter, NSObjectProtocol, NSOperationQueue,
    NSPoint, NSRect, NSSize, NSString,
};
use std::{
    sync::mpsc::Sender,
    time::{Duration, Instant},
};

const STEP: Duration = Duration::from_secs(3);
const BASELINES: [f64; 3] = [11.6, 7.4, 3.2];

#[derive(Default)]
pub struct Stepper {
    row: usize,
    last: Option<Instant>,
}

impl Stepper {
    pub fn advance(&mut self, working: bool, now: Instant) -> usize {
        if !working {
            self.row = 0;
        } else if self
            .last
            .is_none_or(|last| now.duration_since(last) >= STEP)
        {
            self.row = (self.row + 1) % BASELINES.len();
            self.last = Some(now);
        }
        self.row
    }
}

pub fn cadence(open: bool, awake: bool, busy: bool) -> Duration {
    if open && awake {
        Duration::from_secs(1)
    } else if awake && busy {
        STEP
    } else {
        Duration::from_secs(5)
    }
}

fn image(highlight: usize) -> Retained<NSImage> {
    let draw = RcBlock::new(move |_: NSRect| {
        for (index, y) in BASELINES.into_iter().enumerate() {
            let alpha = if index == highlight { 1. } else { 0.45 };
            NSColor::blackColor()
                .colorWithAlphaComponent(alpha)
                .setFill();
            let dot = NSRect::new(NSPoint::new(0.6, y - 1.6), NSSize::new(3.4, 3.4));
            let bar = NSRect::new(NSPoint::new(6.4, y - 1.1), NSSize::new(11., 2.2));
            NSBezierPath::bezierPathWithOvalInRect(dot).fill();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(bar, 1.1, 1.1).fill();
        }
        Bool::YES
    });
    let image = NSImage::imageWithSize_flipped_drawingHandler(NSSize::new(18., 16.), false, &draw);
    image.setTemplate(true);
    image.setAccessibilityDescription(Some(&NSString::from_str("Remote Come Troll")));
    image
}

pub struct Icon {
    images: [Retained<NSImage>; 3],
    current: std::cell::Cell<usize>,
}

impl Icon {
    pub fn install(button: &NSStatusBarButton) -> Self {
        let images = std::array::from_fn(image);
        button.setImage(Some(&images[0]));
        button.setImagePosition(NSCellImagePosition::ImageLeading);
        button.setTitle(&NSString::from_str(""));
        button.setToolTip(Some(&NSString::from_str("Remote Come Troll")));
        button.setAccessibilityLabel(Some(&NSString::from_str("Remote Come Troll")));
        // SAFETY: AppKit exports its font weights as immutable framework constants.
        let bold = unsafe { NSFontWeightBold };
        let font = NSFont::monospacedDigitSystemFontOfSize_weight(NSFont::systemFontSize(), bold);
        button.setFont(Some(&font));
        Self {
            images,
            current: std::cell::Cell::new(0),
        }
    }

    pub fn update(&self, button: &NSStatusBarButton, row: usize, attention: usize) {
        if self.current.replace(row) != row {
            button.setImage(Some(&self.images[row]));
        }
        let badge = if attention > 0 {
            format!(" {attention}")
        } else {
            String::new()
        };
        let badge = NSString::from_str(&badge);
        if button.title() != badge {
            button.setTitle(&badge);
        }
    }
}

type Observer = (
    Retained<NSNotificationCenter>,
    Retained<ProtocolObject<dyn NSObjectProtocol>>,
);

pub struct ScreenNotifications(Vec<Observer>);

impl ScreenNotifications {
    pub fn watch(_mtm: MainThreadMarker, tx: Sender<Request>) -> Self {
        let workspace = NSWorkspace::sharedWorkspace().notificationCenter();
        let distributed = NSDistributedNotificationCenter::defaultCenter();
        let mut registrations = Vec::new();
        let mut watch = |center: &Retained<NSNotificationCenter>, name: &NSString, awake| {
            let tx = tx.clone();
            let block = RcBlock::new(move |_| {
                let _ = tx.send(Request::Awake(awake));
            });
            // SAFETY: The center retains the block until the token is removed; the queue is the main queue.
            let token = unsafe {
                center.addObserverForName_object_queue_usingBlock(
                    Some(name),
                    None,
                    Some(&NSOperationQueue::mainQueue()),
                    &block,
                )
            };
            registrations.push((center.clone(), token));
        };
        // SAFETY: AppKit exports these notification names as immutable framework constants.
        unsafe {
            watch(&workspace, NSWorkspaceScreensDidSleepNotification, false);
            watch(&workspace, NSWorkspaceWillSleepNotification, false);
            watch(&workspace, NSWorkspaceScreensDidWakeNotification, true);
            watch(&workspace, NSWorkspaceDidWakeNotification, true);
        }
        let distributed = Retained::into_super(distributed);
        watch(
            &distributed,
            &NSString::from_str("com.apple.screenIsLocked"),
            false,
        );
        watch(
            &distributed,
            &NSString::from_str("com.apple.screenIsUnlocked"),
            true,
        );
        Self(registrations)
    }
}

impl Drop for ScreenNotifications {
    fn drop(&mut self) {
        for (center, token) in &self.0 {
            // SAFETY: Each token came from addObserverForName on this center and is removed once.
            unsafe {
                center.removeObserver((**token).as_ref());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_records_share_one_three_second_step_and_sleep_resets_it() {
        let mut clock = Stepper::default();
        let now = Instant::now();
        assert_eq!(clock.advance(true, now), 1);
        assert_eq!(clock.advance(true, now + Duration::from_secs(2)), 1);
        assert_eq!(clock.advance(true, now + STEP), 2);
        assert_eq!(clock.advance(false, now + STEP), 0);
        assert_eq!(clock.advance(true, now + STEP * 2), 1);
    }

    #[test]
    fn only_visible_work_accelerates_the_clock() {
        assert_eq!(cadence(true, true, false).as_secs(), 1);
        assert_eq!(cadence(false, true, true).as_secs(), 3);
        assert_eq!(cadence(false, true, false).as_secs(), 5);
        assert_eq!(cadence(true, false, true).as_secs(), 5);
    }
}
