#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
mod native {
    use cocoa_foundation::foundation::{NSPoint, NSRect, NSSize};
    use gpui_kit::{Action, App, AsyncApp, MenuItem, Pixels, Point, Task, Window};
    use objc::{
        class,
        declare::ClassDecl,
        msg_send,
        rc::StrongPtr,
        runtime::{Class, Object, Sel, BOOL, NO, YES},
        sel, sel_impl,
    };
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::{
        cell::{Cell, RefCell},
        ffi::{c_char, c_void, CString},
        sync::OnceLock,
    };
    thread_local! {
        static CONTEXT: RefCell<Option<AsyncApp>> = const { RefCell::new(None) };
        static QUITTING: Cell<bool> = const { Cell::new(false) };
        static MENU_TAG: Cell<isize> = const { Cell::new(-1) };
    }
    unsafe extern "C" {
        fn class_addMethod(
            class: *const Class,
            selector: Sel,
            implementation: *const c_void,
            types: *const c_char,
        ) -> BOOL;
    }
    extern "C" fn should_terminate(_: &Object, _: Sel, _: *mut Object) -> usize {
        CONTEXT.with(|context| {
            context.borrow().as_ref().map_or(1, |context| {
                context.update(|cx| {
                    if cx.global::<crate::Desktop>().windows.is_empty() {
                        return 1;
                    }
                    QUITTING.set(true);
                    crate::quit(cx);
                    2
                })
            })
        })
    }
    extern "C" fn menu_item_clicked(_: &Object, _: Sel, sender: *mut Object) {
        let tag: isize = unsafe { msg_send![sender, tag] };
        MENU_TAG.with(|selected| selected.set(tag));
    }
    fn menu_target_class() -> &'static Class {
        static CLASS: OnceLock<&'static Class> = OnceLock::new();
        CLASS.get_or_init(|| {
            let mut decl = ClassDecl::new("HachistepContextMenuTarget", class!(NSObject))
                .expect("register context menu target class");
            unsafe {
                decl.add_method(
                    sel!(menuItemClicked:),
                    menu_item_clicked as extern "C" fn(&Object, Sel, *mut Object),
                );
            }
            decl.register()
        })
    }
    unsafe fn ns_string(text: &str) -> *mut Object {
        let cstr = CString::new(text.replace('\0', "")).unwrap_or_default();
        msg_send![class!(NSString), stringWithUTF8String: cstr.as_ptr()]
    }
    unsafe fn build_ns_menu(
        items: &[MenuItem],
        target: *mut Object,
        actions: &mut Vec<Box<dyn Action>>,
    ) -> StrongPtr {
        let menu: *mut Object = msg_send![class!(NSMenu), alloc];
        let menu: *mut Object = msg_send![menu, init];
        let menu = StrongPtr::new(menu);
        let _: () = msg_send![*menu, setAutoenablesItems: NO];
        let empty = ns_string("");
        for item in items {
            match item {
                MenuItem::Separator => {
                    let sep: *mut Object = msg_send![class!(NSMenuItem), separatorItem];
                    let _: () = msg_send![*menu, addItem: sep];
                }
                MenuItem::Action {
                    name,
                    action,
                    checked,
                    disabled,
                    ..
                } => {
                    let title = ns_string(name);
                    let ns_item: *mut Object = msg_send![class!(NSMenuItem), alloc];
                    let ns_item: *mut Object = msg_send![
                        ns_item,
                        initWithTitle: title
                        action: if *disabled { Sel::from_ptr(std::ptr::null()) } else { sel!(menuItemClicked:) }
                        keyEquivalent: empty
                    ];
                    let ns_item = StrongPtr::new(ns_item);
                    let _: () = msg_send![*ns_item, setEnabled: if *disabled { NO } else { YES }];
                    if *checked {
                        let _: () = msg_send![*ns_item, setState: 1isize];
                    }
                    if !*disabled {
                        let tag = actions.len() as isize;
                        actions.push(action.boxed_clone());
                        let _: () = msg_send![*ns_item, setTag: tag];
                        let _: () = msg_send![*ns_item, setTarget: target];
                    }
                    let _: () = msg_send![*menu, addItem: *ns_item];
                }
                MenuItem::Submenu(submenu) => {
                    let title = ns_string(&submenu.name);
                    let ns_item: *mut Object = msg_send![class!(NSMenuItem), alloc];
                    let ns_item: *mut Object = msg_send![
                        ns_item,
                        initWithTitle: title
                        action: Sel::from_ptr(std::ptr::null())
                        keyEquivalent: empty
                    ];
                    let ns_item = StrongPtr::new(ns_item);
                    let disabled = submenu.disabled || submenu.items.is_empty();
                    let _: () = msg_send![*ns_item, setEnabled: if disabled { NO } else { YES }];
                    if !disabled {
                        let child = build_ns_menu(&submenu.items, target, actions);
                        let _: () = msg_send![*ns_item, setSubmenu: *child];
                    }
                    let _: () = msg_send![*menu, addItem: *ns_item];
                }
                MenuItem::SystemMenu(_) => {}
            }
        }
        menu
    }
    /// Show a native macOS context menu anchored in screen coordinates (`inView: nil`)
    /// so menus extend freely past small walker window boundaries without inner clipping.
    pub fn show_context_menu(
        items: Vec<MenuItem>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Ok(handle) = HasWindowHandle::window_handle(window) else {
            return;
        };
        let RawWindowHandle::AppKit(raw) = handle.as_raw() else {
            return;
        };
        let view = unsafe { StrongPtr::retain(raw.ns_view.as_ptr().cast::<Object>()) };
        let window_handle = Window::window_handle(window);
        cx.spawn(async move |cx| {
            let selected = objc::rc::autoreleasepool(|| unsafe {
                let ns_window: *mut Object = msg_send![*view, window];
                if ns_window.is_null() {
                    return None;
                }
                let visible: BOOL = msg_send![ns_window, isVisible];
                if visible == NO {
                    return None;
                }
                let bounds: NSRect = msg_send![*view, bounds];
                let flipped: BOOL = msg_send![*view, isFlipped];
                let y = if flipped == YES {
                    f64::from(f32::from(position.y))
                } else {
                    bounds.size.height - f64::from(f32::from(position.y))
                };
                let in_view = NSPoint::new(f64::from(f32::from(position.x)), y);
                let in_window: NSPoint =
                    msg_send![*view, convertPoint: in_view toView: std::ptr::null::<Object>()];
                let screen_rect: NSRect = msg_send![
                    ns_window,
                    convertRectToScreen: NSRect::new(in_window, NSSize::new(0., 0.))
                ];
                let target: *mut Object = msg_send![menu_target_class(), new];
                let target = StrongPtr::new(target);
                let mut actions = Vec::new();
                let menu = build_ns_menu(&items, *target, &mut actions);
                MENU_TAG.with(|cell| cell.set(-1));
                let _: BOOL = msg_send![
                    *menu,
                    popUpMenuPositioningItem: std::ptr::null::<Object>()
                    atLocation: screen_rect.origin
                    inView: std::ptr::null::<Object>()
                ];
                let tag = MENU_TAG.with(Cell::get);
                if tag >= 0 {
                    actions.get(tag as usize).map(|action| action.boxed_clone())
                } else {
                    None
                }
            });
            cx.update(move |app| {
                let _ = window_handle.update(app, move |_, window, app| {
                    if let Some(action) = selected {
                        window.dispatch_action(action, app);
                    }
                    window.refresh();
                });
            });
        })
        .detach();
    }
    pub fn install(cx: &App) {
        CONTEXT.with(|context| *context.borrow_mut() = Some(cx.to_async()));
        // GPUI 0.3.9 exposes termination notification, but no cancellable quit request.
        unsafe {
            let app: *mut Object = msg_send![class!(NSApplication), sharedApplication];
            let delegate: *mut Object = msg_send![app, delegate];
            class_addMethod(
                (*delegate).class(),
                sel!(applicationShouldTerminate:),
                should_terminate as *const c_void,
                c"Q@:@".as_ptr(),
            );
        }
    }
    pub fn finish_quit(allow: bool) -> bool {
        if !QUITTING.replace(false) {
            return false;
        }
        unsafe {
            let app: *mut Object = msg_send![class!(NSApplication), sharedApplication];
            let _: () =
                msg_send![app, replyToApplicationShouldTerminate: if allow { YES } else { NO }];
        }
        true
    }
    pub fn resize_settings(window: &mut Window, height: Pixels, cx: &App) -> Option<Task<()>> {
        if window.is_fullscreen() {
            return None;
        }
        let Ok(handle) = HasWindowHandle::window_handle(window) else {
            return None;
        };
        let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
            return None;
        };
        let view = unsafe { StrongPtr::retain(handle.ns_view.as_ptr().cast::<Object>()) };
        let native: *mut Object = unsafe { msg_send![*view, window] };
        if native.is_null() {
            return None;
        }
        let native = unsafe { StrongPtr::retain(native) };
        Some(cx.foreground_executor().spawn(async move {
            unsafe {
                let current: *mut Object = msg_send![*view, window];
                let visible: BOOL = msg_send![*native, isVisible];
                if current != *native || visible == NO {
                    return;
                }
                let frame: NSRect = msg_send![*native, frame];
                let content: NSRect = msg_send![*view, frame];
                let top = frame.origin.y + frame.size.height;
                let mut target = frame;
                target.size.height += f64::from(f32::from(height)) - content.size.height;
                let screen: *mut Object = msg_send![*native, screen];
                if !screen.is_null() {
                    let available: NSRect = msg_send![screen, visibleFrame];
                    target.size.height = target.size.height.min(available.size.height);
                    target.origin.y = (top.min(available.origin.y + available.size.height) - target.size.height)
                        .max(available.origin.y);
                } else {
                    target.origin.y = top - target.size.height;
                }
                if (frame.size.height - target.size.height).abs() < 1.
                    && (frame.origin.y - target.origin.y).abs() < 1.
                {
                    return;
                }
                let workspace: *mut Object = msg_send![class!(NSWorkspace), sharedWorkspace];
                let reduce_motion: BOOL = msg_send![workspace, accessibilityDisplayShouldReduceMotion];
                // Run outside GPUI's update borrow so AppKit resize callbacks can update layout.
                let _: () = msg_send![*native, setFrame: target display: YES animate: if reduce_motion == YES { NO } else { YES }];
            }
        }))
    }
    pub fn bring_all() {
        unsafe {
            let app: *mut Object = msg_send![class!(NSApplication), sharedApplication];
            let _: () = msg_send![app, arrangeInFront: std::ptr::null::<Object>()];
        }
    }
}
#[cfg(target_os = "macos")]
pub(crate) use native::*;
#[cfg(not(target_os = "macos"))]
pub(crate) fn install(_: &gpui_kit::App) {}
#[cfg(not(target_os = "macos"))]
pub(crate) fn finish_quit(_: bool) -> bool {
    false
}
#[cfg(not(target_os = "macos"))]
pub(crate) fn bring_all() {}
#[cfg(not(target_os = "macos"))]
pub(crate) fn show_context_menu(
    items: Vec<gpui_kit::MenuItem>,
    position: gpui_kit::Point<gpui_kit::Pixels>,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::App,
) {
    crate::commands::native(items).show(position, window, cx);
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn resize_settings(
    window: &mut gpui_kit::Window,
    height: gpui_kit::Pixels,
    _: &gpui_kit::App,
) -> Option<gpui_kit::Task<()>> {
    if !window.is_fullscreen() {
        window.resize(gpui_kit::size(window.viewport_size().width, height));
    }
    None
}
