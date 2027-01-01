//! Three template-image rows mirror the session panel. All rows are bright during work.
//! The icon rests between state changes, and sweeps its rows once when work starts or stops.
use crate::i18n::{Lang, current, t, tf};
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
use std::{sync::mpsc::Sender, time::Duration};

const BASELINES: [f64; 3] = [11.6, 7.4, 3.2];

pub fn cadence(open: bool, awake: bool, busy: bool) -> Duration {
    if open && awake {
        Duration::from_secs(1)
    } else if awake && busy {
        Duration::from_secs(3)
    } else {
        Duration::from_secs(5)
    }
}

const WORK_START: [(u64, Option<usize>); 4] =
    [(120, Some(0)), (240, Some(1)), (360, Some(2)), (480, None)];
const WORK_STOP: [(u64, Option<usize>); 3] = [(120, Some(2)), (240, Some(1)), (360, Some(0))];

/// The short sweep after a work change. `None` is the all-bright working image.
fn motion(working: bool) -> &'static [(u64, Option<usize>)] {
    if working { &WORK_START } else { &WORK_STOP }
}

fn image(highlight: Option<usize>) -> Retained<NSImage> {
    let draw = RcBlock::new(move |_: NSRect| {
        for (index, y) in BASELINES.into_iter().enumerate() {
            let alpha = match highlight {
                Some(row) if row != index => 0.45,
                _ => 1.,
            };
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
    image.setAccessibilityDescription(Some(&NSString::from_str(crate::i18n::t(
        "Remote Come Troll",
    ))));
    image
}

/// What VoiceOver says for the icon: the same facts that the picture and the number show.
pub fn label(working: bool, attention: usize) -> String {
    let mut parts = vec![t("Remote Come Troll").to_owned()];
    if attention > 0 {
        let count = attention.to_string();
        parts.push(tf("{count} need you", &[("count", &count)]));
    }
    if working {
        parts.push(t("Agent working").into());
    }
    parts.join(if current() == Lang::ZhTw { "，" } else { ", " })
}

pub struct Icon {
    rows: [Retained<NSImage>; 3],
    working: Retained<NSImage>,
    shows_work: std::cell::Cell<bool>,
    motion: std::cell::Cell<u64>,
}

impl Icon {
    pub fn install(button: &NSStatusBarButton) -> Self {
        let rows = std::array::from_fn(|row| image(Some(row)));
        let working = image(None);
        button.setImage(Some(&rows[0]));
        button.setImagePosition(NSCellImagePosition::ImageLeading);
        button.setTitle(&NSString::from_str(""));
        button.setToolTip(Some(&NSString::from_str(crate::i18n::t(
            "Remote Come Troll",
        ))));
        button.setAccessibilityLabel(Some(&NSString::from_str(crate::i18n::t(
            "Remote Come Troll",
        ))));
        // SAFETY: AppKit exports its font weights as immutable framework constants.
        let bold = unsafe { NSFontWeightBold };
        let font = NSFont::monospacedDigitSystemFontOfSize_weight(NSFont::systemFontSize(), bold);
        button.setFont(Some(&font));
        Self {
            rows,
            working,
            shows_work: std::cell::Cell::new(false),
            motion: std::cell::Cell::new(0),
        }
    }

    fn show(&self, button: &NSStatusBarButton, frame: Option<usize>) {
        let image = match frame {
            Some(row) => &self.rows[row],
            None => &self.working,
        };
        button.setImage(Some(image));
    }

    pub fn update(&self, button: &NSStatusBarButton, working: bool, attention: usize) {
        if self.shows_work.replace(working) != working {
            let token = self.motion.get().wrapping_add(1).max(1);
            self.motion.set(token);
            self.show(button, if working { None } else { Some(0) });
            for &(delay, frame) in motion(working) {
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(delay));
                    crate::on_main(move |c| {
                        let state = c.state();
                        if state.icon.motion.get() != token {
                            return;
                        }
                        let Some(mtm) = MainThreadMarker::new() else {
                            return;
                        };
                        if let Some(button) = state.item.button(mtm) {
                            state.icon.show(&button, frame);
                        }
                    });
                });
            }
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
    fn the_icon_sweeps_once_and_rests_on_the_final_image() {
        assert_eq!(motion(true).last().unwrap().1, None);
        assert_eq!(motion(false).last().unwrap().1, Some(0));
        for working in [true, false] {
            assert!(motion(working).windows(2).all(|pair| pair[1].0 > pair[0].0));
        }
    }

    #[test]
    fn only_visible_work_accelerates_the_clock() {
        assert_eq!(cadence(true, true, false).as_secs(), 1);
        assert_eq!(cadence(false, true, true).as_secs(), 3);
        assert_eq!(cadence(false, true, false).as_secs(), 5);
        assert_eq!(cadence(true, false, true).as_secs(), 5);
    }
}
