//! Native file drag-and-drop for plugin editor windows (standalone and DAW).
//!
//! `iced_baseview` ignores `baseview`'s drag events, so on macOS we attach
//! `NSDraggingDestination` handlers directly to this view instance's unique
//! `BaseviewNSView_*` class. Both direct file URLs (Finder, DAW browsers) and
//! `NSFilePromiseReceiver` drags (DAW arrangement/session clips) are supported.

use std::path::PathBuf;

use nice_plug_iced::iced::PollSubNotifier;
use nice_plug_iced::iced::window::Window;

/// Attach drag-and-drop handlers to `window`.
///
/// - `accept_ext` receives the file extension (without leading dot) and returns
///   `true` if the file should be accepted.
/// - `on_drop` is called with the dropped (or promised) file path.
/// - `repaint` is notified after a drop completes.
///
/// Returns an opaque key to pass to [`shutdown`] when the editor closes, or `0`
/// if drag-and-drop could not be attached (including on non-macOS targets).
pub fn attach<F, C>(
    window: &dyn Window,
    accept_ext: F,
    on_drop: C,
    repaint: PollSubNotifier,
) -> usize
where
    F: Fn(&str) -> bool + Send + Sync + 'static,
    C: Fn(PathBuf) + Send + Sync + 'static,
{
    attach_with_hover(window, accept_ext, on_drop, |_| {}, repaint)
}

/// Like [`attach`], also invoking `on_hover(bool)` when an accepted drag enters
/// or leaves the editor window.
pub fn attach_with_hover<F, C, H>(
    window: &dyn Window,
    accept_ext: F,
    on_drop: C,
    on_hover: H,
    repaint: PollSubNotifier,
) -> usize
where
    F: Fn(&str) -> bool + Send + Sync + 'static,
    C: Fn(PathBuf) + Send + Sync + 'static,
    H: Fn(bool) + Send + Sync + 'static,
{
    #[cfg(target_os = "macos")]
    {
        mac::attach(window, accept_ext, on_drop, on_hover, repaint)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (window, accept_ext, on_drop, on_hover, repaint);
        0
    }
}

/// Detach drag-and-drop handlers registered for `key`.
pub fn shutdown(key: usize) {
    #[cfg(target_os = "macos")]
    mac::shutdown(key);
    #[cfg(not(target_os = "macos"))]
    let _ = key;
}

#[cfg(target_os = "macos")]
mod mac {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::path::{Path, PathBuf};
    use std::ptr::NonNull;
    use std::sync::Arc;

    use block2::RcBlock;
    use objc2::ffi::{class_replaceMethod, object_getClass};
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool, Imp, ProtocolObject, Sel};
    use objc2::{ClassType, sel};
    use objc2_app_kit::{
        NSDragOperation, NSDraggingInfo, NSFilePromiseReceiver, NSPasteboard,
        NSPasteboardTypeFileURL, NSView,
    };
    use objc2_foundation::{
        NSArray, NSDictionary, NSError, NSOperationQueue, NSString, NSURL, ns_string,
    };
    use raw_window_handle::RawWindowHandle;

    use super::{PollSubNotifier, Window};

    type AcceptFn = Arc<dyn Fn(&str) -> bool + Send + Sync>;
    type DropFn = Arc<dyn Fn(PathBuf) + Send + Sync>;
    type HoverFn = Arc<dyn Fn(bool) + Send + Sync>;

    struct Target {
        accept_ext: AcceptFn,
        on_drop: DropFn,
        on_hover: HoverFn,
        hovered: bool,
        repaint: PollSubNotifier,
        queue: Retained<NSOperationQueue>,
    }

    thread_local! {
        static TARGETS: RefCell<HashMap<usize, Target>> = RefCell::new(HashMap::new());
    }

    pub(super) fn attach<F, C, H>(
        window: &dyn Window,
        accept_ext: F,
        on_drop: C,
        on_hover: H,
        repaint: PollSubNotifier,
    ) -> usize
    where
        F: Fn(&str) -> bool + Send + Sync + 'static,
        C: Fn(PathBuf) + Send + Sync + 'static,
        H: Fn(bool) + Send + Sync + 'static,
    {
        let Some(view) = ns_view(window) else {
            return 0;
        };
        let key = Retained::as_ptr(&view) as usize;

        // Register file URLs, legacy filename lists, and file promises (used by
        // macOS DAWs when dragging clips from tracks or session slots).
        let mut types: Vec<Retained<NSString>> = Vec::new();
        unsafe {
            types.push(Retained::from(NSPasteboardTypeFileURL));
        }
        types.push(NSString::from_str("NSFilenamesPboardType"));
        let promise_types = NSFilePromiseReceiver::readableDraggedTypes();
        for i in 0..promise_types.count() {
            types.push(promise_types.objectAtIndex(i));
        }
        let type_refs: Vec<&NSString> = types.iter().map(|s| &**s).collect();
        let types_array = NSArray::from_slice(&type_refs);
        view.registerForDraggedTypes(&types_array);

        // `baseview` creates a unique `BaseviewNSView_<random>` class per view
        // instance, so replacing these methods only affects this editor view.
        unsafe {
            let obj_ptr = Retained::as_ptr(&view).cast::<AnyObject>();
            let cls = object_getClass(obj_ptr).cast_mut();
            if !cls.is_null() {
                let replace = |selector: Sel, func: *const c_void, encoding: &std::ffi::CStr| {
                    let imp: Imp = std::mem::transmute(func);
                    class_replaceMethod(cls, selector, imp, encoding.as_ptr());
                };
                replace(
                    sel!(draggingEntered:),
                    dragging_entered as *const c_void,
                    c"Q@:@",
                );
                replace(
                    sel!(draggingUpdated:),
                    dragging_updated as *const c_void,
                    c"Q@:@",
                );
                replace(
                    sel!(prepareForDragOperation:),
                    prepare_for_drag_operation as *const c_void,
                    c"B@:@",
                );
                replace(
                    sel!(performDragOperation:),
                    perform_drag_operation as *const c_void,
                    c"B@:@",
                );
                replace(
                    sel!(draggingExited:),
                    dragging_exited as *const c_void,
                    c"v@:@",
                );
            }
        }

        let queue = NSOperationQueue::new();
        TARGETS.with(|map| {
            map.borrow_mut().insert(
                key,
                Target {
                    accept_ext: Arc::new(accept_ext),
                    on_drop: Arc::new(on_drop),
                    on_hover: Arc::new(on_hover),
                    hovered: false,
                    repaint,
                    queue,
                },
            );
        });
        key
    }

    pub(super) fn shutdown(key: usize) {
        if key == 0 {
            return;
        }
        let removed = TARGETS.with(|map| map.borrow_mut().remove(&key));
        if let Some(target) = removed
            && target.hovered
        {
            (target.on_hover)(false);
        }
    }

    fn ns_view(window: &dyn Window) -> Option<Retained<NSView>> {
        let handle = window.window_handle().ok()?;
        let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
            return None;
        };
        let ptr = appkit.ns_view.as_ptr().cast::<NSView>();
        unsafe { Retained::retain(ptr) }
    }

    fn accept_fn(key: usize) -> Option<AcceptFn> {
        TARGETS.with(|map| map.borrow().get(&key).map(|t| t.accept_ext.clone()))
    }

    fn set_hover(key: usize, hovered: bool) {
        let changed = TARGETS.with(|map| {
            let mut map = map.borrow_mut();
            let target = map.get_mut(&key)?;
            if target.hovered == hovered {
                return None;
            }
            target.hovered = hovered;
            Some((target.on_hover.clone(), target.repaint.clone()))
        });
        if let Some((on_hover, repaint)) = changed {
            on_hover(hovered);
            super::super::shell::request_repaint(&repaint);
        }
    }

    fn path_accepted(path: &Path, accept_ext: &dyn Fn(&str) -> bool) -> bool {
        path.extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(accept_ext)
    }

    fn accepts_pasteboard(pasteboard: &NSPasteboard, accept_ext: &dyn Fn(&str) -> bool) -> bool {
        extract_accepted_path(pasteboard, accept_ext).is_some()
            || find_accepted_promise(pasteboard, accept_ext).is_some()
    }

    fn extract_accepted_path(
        pasteboard: &NSPasteboard,
        accept_ext: &dyn Fn(&str) -> bool,
    ) -> Option<PathBuf> {
        if let Some(items) = pasteboard.pasteboardItems() {
            for i in 0..items.count() {
                let item = items.objectAtIndex(i);
                let url_str = unsafe { item.stringForType(NSPasteboardTypeFileURL) };
                if let Some(url_str) = url_str
                    && let Some(url) = NSURL::URLWithString(&url_str)
                    && let Some(file_url) = url.filePathURL()
                    && let Some(path_str) = file_url.path()
                {
                    let path = PathBuf::from(path_str.to_string());
                    if path_accepted(&path, accept_ext) {
                        return Some(path);
                    }
                }
            }
        }

        let legacy_type = ns_string!("NSFilenamesPboardType");
        if let Some(plist) = pasteboard.propertyListForType(legacy_type)
            && let Ok(array) = plist.downcast::<NSArray>()
        {
            for i in 0..array.count() {
                let elem = array.objectAtIndex(i);
                if let Ok(path_str) = elem.downcast::<NSString>() {
                    let path = PathBuf::from(path_str.to_string());
                    if path_accepted(&path, accept_ext) {
                        return Some(path);
                    }
                }
            }
        }

        None
    }

    fn find_accepted_promise(
        pasteboard: &NSPasteboard,
        accept_ext: &dyn Fn(&str) -> bool,
    ) -> Option<Retained<NSFilePromiseReceiver>> {
        let classes = NSArray::from_slice(&[NSFilePromiseReceiver::class()]);
        let objects = unsafe { pasteboard.readObjectsForClasses_options(&classes, None) }?;
        for i in 0..objects.count() {
            let obj = objects.objectAtIndex(i);
            if let Ok(receiver) = obj.downcast::<NSFilePromiseReceiver>()
                && promise_accepted(&receiver, accept_ext)
            {
                return Some(receiver);
            }
        }
        None
    }

    fn promise_accepted(
        receiver: &NSFilePromiseReceiver,
        accept_ext: &dyn Fn(&str) -> bool,
    ) -> bool {
        let names = receiver.fileNames();
        if names.count() > 0 {
            for i in 0..names.count() {
                let name = names.objectAtIndex(i).to_string();
                if path_accepted(Path::new(&name), accept_ext) {
                    return true;
                }
            }
            return false;
        }

        let types = receiver.fileTypes();
        if types.count() > 0 {
            for i in 0..types.count() {
                let uti = types.objectAtIndex(i).to_string().to_ascii_lowercase();
                if uti == "public.data"
                    || uti == "public.item"
                    || uti.contains("audio")
                    || uti
                        .rsplit('.')
                        .next()
                        .is_some_and(accept_ext)
                {
                    return true;
                }
            }
            return false;
        }

        // Some DAWs do not populate fileNames or fileTypes until the drop completes.
        true
    }

    extern "C-unwind" fn dragging_entered(
        this: &AnyObject,
        _sel: Sel,
        sender: Option<&ProtocolObject<dyn NSDraggingInfo>>,
    ) -> NSDragOperation {
        let key = this as *const AnyObject as usize;
        let accepted = accept_fn(key)
            .zip(sender)
            .map(|(accept, info)| accepts_pasteboard(&info.draggingPasteboard(), &*accept))
            .unwrap_or(false);
        set_hover(key, accepted);
        if accepted {
            NSDragOperation::Copy
        } else {
            NSDragOperation::None
        }
    }

    extern "C-unwind" fn dragging_updated(
        this: &AnyObject,
        _sel: Sel,
        sender: Option<&ProtocolObject<dyn NSDraggingInfo>>,
    ) -> NSDragOperation {
        let key = this as *const AnyObject as usize;
        let accepted = accept_fn(key)
            .zip(sender)
            .map(|(accept, info)| accepts_pasteboard(&info.draggingPasteboard(), &*accept))
            .unwrap_or(false);
        set_hover(key, accepted);
        if accepted {
            NSDragOperation::Copy
        } else {
            NSDragOperation::None
        }
    }

    extern "C-unwind" fn prepare_for_drag_operation(
        this: &AnyObject,
        _sel: Sel,
        sender: Option<&ProtocolObject<dyn NSDraggingInfo>>,
    ) -> Bool {
        let key = this as *const AnyObject as usize;
        let accepted = accept_fn(key)
            .zip(sender)
            .map(|(accept, info)| accepts_pasteboard(&info.draggingPasteboard(), &*accept))
            .unwrap_or(false);
        Bool::new(accepted)
    }

    extern "C-unwind" fn perform_drag_operation(
        this: &AnyObject,
        _sel: Sel,
        sender: Option<&ProtocolObject<dyn NSDraggingInfo>>,
    ) -> Bool {
        let key = this as *const AnyObject as usize;
        set_hover(key, false);

        let (Some(accept), Some(info)) = (accept_fn(key), sender) else {
            return Bool::NO;
        };
        let pasteboard = info.draggingPasteboard();

        if let Some(path) = extract_accepted_path(&pasteboard, &*accept) {
            let callbacks = TARGETS.with(|map| {
                map.borrow()
                    .get(&key)
                    .map(|t| (t.on_drop.clone(), t.repaint.clone()))
            });
            if let Some((on_drop, repaint)) = callbacks {
                on_drop(path);
                super::super::shell::request_repaint(&repaint);
            }
            return Bool::YES;
        }

        if let Some(receiver) = find_accepted_promise(&pasteboard, &*accept) {
            let dest_dir = std::env::temp_dir().join("ui-drops");
            if std::fs::create_dir_all(&dest_dir).is_err() {
                return Bool::NO;
            }
            let Some(dest_str) = dest_dir.to_str() else {
                return Bool::NO;
            };
            let dest_url = NSURL::fileURLWithPath_isDirectory(&NSString::from_str(dest_str), true);

            let received = TARGETS.with(|map| {
                let map = map.borrow();
                let target = map.get(&key)?;
                let on_drop = target.on_drop.clone();
                let repaint = target.repaint.clone();
                let block = RcBlock::new(move |url: NonNull<NSURL>, err: *mut NSError| {
                    if !err.is_null() {
                        return;
                    }
                    let url = unsafe { url.as_ref() };
                    if let Some(path_str) = url.path() {
                        on_drop(PathBuf::from(path_str.to_string()));
                        super::super::shell::request_repaint(&repaint);
                    }
                });
                let options: Retained<NSDictionary> = NSDictionary::new();
                unsafe {
                    receiver.receivePromisedFilesAtDestination_options_operationQueue_reader(
                        &dest_url,
                        &options,
                        &target.queue,
                        &block,
                    );
                }
                Some(())
            });
            return Bool::new(received.is_some());
        }

        Bool::NO
    }

    extern "C-unwind" fn dragging_exited(
        this: &AnyObject,
        _sel: Sel,
        _sender: Option<&ProtocolObject<dyn NSDraggingInfo>>,
    ) {
        let key = this as *const AnyObject as usize;
        set_hover(key, false);
    }
}
