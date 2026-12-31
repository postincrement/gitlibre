//! macOS Dock icon menu: New Window opens another Open Workspace window.
//!
//! Tauri does not expose the Dock menu. tao's app delegate also has no
//! `applicationDockMenu:`, so that selector is added to the existing delegate
//! class at startup.

use std::cell::OnceCell;
use std::sync::OnceLock;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Imp, Sel};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSApplication, NSMenu, NSMenuItem};
use objc2_foundation::{NSObject, NSObjectProtocol, ns_string};
use tauri::AppHandle;

static APP: OnceLock<AppHandle> = OnceLock::new();

thread_local! {
    /// Menu item targets are weak, and AppKit does not retain the Dock menu.
    static DOCK_MENU: OnceCell<(Retained<NSMenu>, Retained<DockTarget>)> = const { OnceCell::new() };
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and DockTarget does not implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "GitLibreDockTarget"]
    struct DockTarget;

    unsafe impl NSObjectProtocol for DockTarget {}

    impl DockTarget {
        #[unsafe(method(newWindow:))]
        fn new_window(&self, _sender: Option<&AnyObject>) {
            if let Some(app) = APP.get() {
                let _ = crate::menu::open_workspace_window(app, "open");
            }
        }
    }
);

impl DockTarget {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        // SAFETY: `init` is NSObject's designated initializer and DockTarget has no ivars.
        unsafe { msg_send![Self::alloc(mtm), init] }
    }
}

/// `-(NSMenu *)applicationDockMenu:(NSApplication *)`
extern "C-unwind" fn application_dock_menu(
    _delegate: &AnyObject,
    _cmd: Sel,
    _sender: *mut AnyObject,
) -> *mut NSMenu {
    DOCK_MENU.with(|kept| {
        kept.get().map_or(std::ptr::null_mut(), |(menu, _)| {
            Retained::as_ptr(menu).cast_mut()
        })
    })
}

/// Installs the Dock menu after tao has set the application delegate.
pub fn install(app: &AppHandle) {
    let Some(mtm) = MainThreadMarker::new() else {
        eprintln!("GitLibre: Dock menu unavailable: not on the main thread");
        return;
    };
    let ns_app = NSApplication::sharedApplication(mtm);
    let Some(delegate) = ns_app.delegate() else {
        eprintln!("GitLibre: Dock menu unavailable: the app has no delegate");
        return;
    };

    let _ = APP.set(app.clone());
    let target = DockTarget::new(mtm);
    // SAFETY: `newWindow:` is DockTarget's method, and `target` is kept in DOCK_MENU.
    let item = unsafe {
        let item = NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            ns_string!("New Window"),
            Some(sel!(newWindow:)),
            ns_string!(""),
        );
        item.setTarget(Some(&target));
        item
    };
    let menu = NSMenu::new(mtm);
    menu.addItem(&item);
    if DOCK_MENU.with(|kept| kept.set((menu, target))).is_err() {
        return;
    }

    let object: &AnyObject = delegate.as_ref();
    let class = object.class();
    // SAFETY: `application_dock_menu` matches `-(NSMenu *)applicationDockMenu:(NSApplication *)`.
    let added = unsafe {
        let imp: Imp =
            std::mem::transmute(application_dock_menu as extern "C-unwind" fn(_, _, _) -> _);
        objc2::ffi::class_addMethod(
            (class as *const objc2::runtime::AnyClass).cast_mut(),
            sel!(applicationDockMenu:),
            imp,
            c"@@:@".as_ptr(),
        )
    };
    if !added.as_bool() {
        eprintln!("GitLibre: Dock menu unavailable: the app delegate already has one");
        return;
    }

    // AppKit caches which selectors the delegate answers; resetting it refreshes that.
    ns_app.setDelegate(None);
    ns_app.setDelegate(Some(&delegate));
}
