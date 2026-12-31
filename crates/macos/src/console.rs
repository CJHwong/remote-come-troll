//! One in-app window for the web console. Each menu action reuses the same window.
use super::*;
use crate::i18n::t;
use block2::RcBlock;
use objc2::runtime::{Bool, ProtocolObject};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained};
use objc2_foundation::{NSArray, NSNotification, NSNotificationCenter, NSURL, NSURLRequest};
use objc2_web_kit::{
    WKFrameInfo, WKNavigationAction, WKOpenPanelParameters, WKUIDelegate, WKWebView,
    WKWebViewConfiguration, WKWindowFeatures,
};
use std::cell::Cell;
use std::ptr::NonNull;

const WIDTH: f64 = 1220.;
const HEIGHT: f64 = 820.;
const MIN_WIDTH: f64 = 720.;
const MIN_HEIGHT: f64 = 480.;

define_class!(
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    struct ConsoleDelegate;
    unsafe impl NSObjectProtocol for ConsoleDelegate {}
    unsafe impl WKUIDelegate for ConsoleDelegate {
        /// A link with `target="_blank"` opens in the default browser.
        #[unsafe(method_id(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        fn create_web_view(
            &self,
            _web_view: &WKWebView,
            _configuration: &WKWebViewConfiguration,
            navigation_action: &WKNavigationAction,
            _window_features: &WKWindowFeatures,
        ) -> Option<Retained<WKWebView>> {
            // SAFETY: AppKit supplies a live navigation action for this delegate call.
            let request = unsafe { navigation_action.request() };
            if let Some(url) = request.URL()
                && url
                    .scheme()
                    .is_some_and(|scheme| matches!(scheme.to_string().as_str(), "http" | "https"))
                && !NSWorkspace::sharedWorkspace().openURL(&url)
            {
                eprintln!("Could not open the link in the default browser.");
            }
            None
        }
        #[unsafe(method(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn alert(
            &self,
            _web_view: &WKWebView,
            message: &NSString,
            _frame: &WKFrameInfo,
            completion_handler: &block2::DynBlock<dyn Fn()>,
        ) {
            let alert = NSAlert::new(self.mtm());
            alert.setMessageText(message);
            alert.addButtonWithTitle(&NSString::from_str(t("Close")));
            alert.runModal();
            completion_handler.call(());
        }
        #[unsafe(method(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn confirm(
            &self,
            _web_view: &WKWebView,
            message: &NSString,
            _frame: &WKFrameInfo,
            completion_handler: &block2::DynBlock<dyn Fn(Bool)>,
        ) {
            let alert = NSAlert::new(self.mtm());
            alert.setMessageText(message);
            alert.addButtonWithTitle(&NSString::from_str(t("Confirm")));
            alert.addButtonWithTitle(&NSString::from_str(t("Cancel")));
            completion_handler.call((Bool::new(alert.runModal() == NSAlertFirstButtonReturn),));
        }
        /// The image picker in the composer needs a native open panel.
        #[unsafe(method(webView:runOpenPanelWithParameters:initiatedByFrame:completionHandler:))]
        fn open_panel(
            &self,
            _web_view: &WKWebView,
            parameters: &WKOpenPanelParameters,
            _frame: &WKFrameInfo,
            completion_handler: &block2::DynBlock<dyn Fn(*mut NSArray<NSURL>)>,
        ) {
            let panel = NSOpenPanel::openPanel(self.mtm());
            // SAFETY: AppKit supplies live parameters for this delegate call.
            let (multiple, directories) = unsafe {
                (
                    parameters.allowsMultipleSelection(),
                    parameters.allowsDirectories(),
                )
            };
            panel.setCanChooseFiles(!directories);
            panel.setCanChooseDirectories(directories);
            panel.setAllowsMultipleSelection(multiple);
            let selected = panel.runModal() == NSModalResponseOK;
            let pointer = if selected {
                Retained::autorelease_ptr(panel.URLs())
            } else {
                std::ptr::null_mut()
            };
            completion_handler.call((pointer,));
        }
    }
);

impl ConsoleDelegate {
    fn make(m: MainThreadMarker) -> Retained<Self> {
        // SAFETY: NSObject's initializer runs on the main thread and returns a retained object.
        unsafe { msg_send![super(Self::alloc(m).set_ivars(())), init] }
    }
}

pub(super) struct Window {
    pub(super) window: Retained<NSWindow>,
    webview: Retained<WKWebView>,
    /// Counts loads into the reused window, so the native check can see a second open.
    loads: Cell<u64>,
    /// WKWebView holds its delegates weakly, so this window keeps the delegate alive.
    _delegate: Retained<ConsoleDelegate>,
}

impl Window {
    pub(super) fn new(m: MainThreadMarker) -> Self {
        // SAFETY: AppKit windows are created on the main thread and retained by Window.
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(m),
                NSRect::new(NSPoint::new(0., 0.), NSSize::new(WIDTH, HEIGHT)),
                NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::Miniaturizable
                    | NSWindowStyleMask::Resizable,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        // SAFETY: The retained window lives with the controller across close and reopen.
        unsafe {
            window.setReleasedWhenClosed(false);
        }
        window.setContentMinSize(NSSize::new(MIN_WIDTH, MIN_HEIGHT));
        window.setTitle(&NSString::from_str(t("Remote Come Troll")));
        window.center();
        // SAFETY: The configuration is created and used on the main thread.
        let configuration = unsafe { WKWebViewConfiguration::new(m) };
        // SAFETY: The web view is created on the main thread and retained by this window.
        let webview = unsafe {
            WKWebView::initWithFrame_configuration(
                WKWebView::alloc(m),
                NSRect::new(NSPoint::new(0., 0.), NSSize::new(WIDTH, HEIGHT)),
                &configuration,
            )
        };
        webview.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        let delegate = ConsoleDelegate::make(m);
        // SAFETY: The delegate outlives the web view and both stay on the main thread.
        unsafe {
            webview.setUIDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        }
        window.setContentView(Some(&webview));
        observe(&window);
        Self {
            window,
            webview,
            loads: Cell::new(0),
            _delegate: delegate,
        }
    }

    pub(super) fn show(&self, address: &str) -> Result<(), String> {
        let Some(url) = NSURL::URLWithString(&NSString::from_str(address)) else {
            return Err(t("Could not open the web console.").into());
        };
        let request = NSURLRequest::requestWithURL(&url);
        // SAFETY: The web view is live on the main thread and loadRequest starts a load.
        let loaded = unsafe { self.webview.loadRequest(&request) };
        if loaded.is_none() {
            return Err(t("Could not open the web console.").into());
        }
        self.loads.set(self.loads.get() + 1);
        self.window.makeFirstResponder(Some(&self.webview));
        Ok(())
    }

    pub(super) fn loads(&self) -> u64 {
        self.loads.get()
    }

    pub(super) fn page_loaded(&self) -> bool {
        // SAFETY: The web view lives on the main thread and these getters read its state.
        unsafe { !self.webview.isLoading() && self.webview.URL().is_some() }
    }

    /// Drop the loaded page and its live stream while the window stays closed.
    pub(super) fn unload(&self) {
        let Some(url) = NSURL::URLWithString(&NSString::from_str("about:blank")) else {
            return;
        };
        let request = NSURLRequest::requestWithURL(&url);
        // SAFETY: The web view lives on the main thread and loadRequest starts a load.
        let _ = unsafe { self.webview.loadRequest(&request) };
    }
}

/// Closing the console returns the app to accessory mode, unless Settings is still open.
fn observe(window: &NSWindow) {
    let block = RcBlock::new(move |_: NonNull<NSNotification>| {
        if let Some(mtm) = MainThreadMarker::new() {
            let policy = if crate::settings_window_visible() {
                NSApplicationActivationPolicy::Regular
            } else {
                NSApplicationActivationPolicy::Accessory
            };
            NSApplication::sharedApplication(mtm).setActivationPolicy(policy);
        }
        on_main(|c| c.console_closed());
    });
    // SAFETY: NSWindowWillCloseNotification is an AppKit constant and this observer runs on main.
    let _observer = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(NSWindowWillCloseNotification),
            Some(window.as_ref()),
            None,
            &block,
        )
    };
}
