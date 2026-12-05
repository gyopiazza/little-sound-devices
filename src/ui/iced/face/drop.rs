//! Drag-and-drop audio import for the editor window (standalone and DAW).
//!
//! `iced_baseview` ignores `baseview`'s drag events, so on macOS we attach
//! `NSDraggingDestination` handlers directly to this view instance's unique
//! `BaseviewNSView_*` class. Both direct file URLs (Finder, DAW browsers) and
//! `NSFilePromiseReceiver` drags (DAW arrangement/session clips) are supported.

use nice_plug_iced::iced::PollSubNotifier;
use nice_plug_iced::iced::window::Window;

use crate::session::Shared;

pub(super) fn attach(window: &dyn Window, shared: Shared, repaint: PollSubNotifier) -> usize {
    #[cfg(target_os = "macos")]
    {
        mac::attach(window, shared, repaint)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (window, shared, repaint);
        0
    }
}

pub(super) fn shutdown(key: usize) {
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
    use std::path::PathBuf;
    use std::ptr::NonNull;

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

    use super::{PollSubNotifier, Shared};
    use crate::sample::is_supported_extension;

    struct Target {
        shared: Shared,
        repaint: PollSubNotifier,
        queue: Retained<NSOperationQueue>,
    }

    thread_local! {
        static TARGETS: RefCell<HashMap<usize, Target>> = RefCell::new(HashMap::new());
    }

    pub(super) fn attach(
        window: &dyn super::Window,
        shared: Shared,
        repaint: PollSubNotifier,
    ) -> usize {
        let Some(view) = ns_view(window) else {
            return 0;
        };
        let key = Retained::as_ptr(&view) as usize;

        // Register file URLs, legacy filename lists, and file promises (used by
        // macOS DAWs when dragging audio clips from tracks or session slots).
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
                    shared,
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
        TARGETS.with(|map| {
            if let Some(target) = map.borrow_mut().remove(&key) {
                target.shared.set_drag_hover(false);
            }
        });
    }

    fn ns_view(window: &dyn super::Window) -> Option<Retained<NSView>> {
        let handle = window.window_handle().ok()?;
        let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
            return None;
        };
        let ptr = appkit.ns_view.as_ptr().cast::<NSView>();
        unsafe { Retained::retain(ptr) }
    }

    fn set_hover(key: usize, hovered: bool) {
        TARGETS.with(|map| {
            let map = map.borrow();
            if let Some(target) = map.get(&key) {
                let was = target.shared.drag_hover();
                if was != hovered {
                    target.shared.set_drag_hover(hovered);
                    target.repaint.notify();
                }
            }
        });
    }

    fn accepts_pasteboard(pasteboard: &NSPasteboard) -> bool {
        extract_audio_path(pasteboard).is_some() || find_audio_promise(pasteboard).is_some()
    }

    fn extract_audio_path(pasteboard: &NSPasteboard) -> Option<PathBuf> {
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
                    if is_supported_extension(&path) {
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
                    if is_supported_extension(&path) {
                        return Some(path);
                    }
                }
            }
        }

        None
    }

    fn find_audio_promise(pasteboard: &NSPasteboard) -> Option<Retained<NSFilePromiseReceiver>> {
        let classes = NSArray::from_slice(&[NSFilePromiseReceiver::class()]);
        let objects = unsafe { pasteboard.readObjectsForClasses_options(&classes, None) }?;
        for i in 0..objects.count() {
            let obj = objects.objectAtIndex(i);
            if let Ok(receiver) = obj.downcast::<NSFilePromiseReceiver>()
                && promise_looks_like_audio(&receiver)
            {
                return Some(receiver);
            }
        }
        None
    }

    fn promise_looks_like_audio(receiver: &NSFilePromiseReceiver) -> bool {
        let names = receiver.fileNames();
        if names.count() > 0 {
            for i in 0..names.count() {
                let name = names.objectAtIndex(i).to_string();
                if is_supported_extension(std::path::Path::new(&name)) {
                    return true;
                }
            }
            return false;
        }

        let types = receiver.fileTypes();
        if types.count() > 0 {
            for i in 0..types.count() {
                let uti = types.objectAtIndex(i).to_string().to_ascii_lowercase();
                if uti.contains("audio")
                    || uti.contains("wav")
                    || uti.contains("aiff")
                    || uti.contains("mp3")
                    || uti.contains("mpeg")
                    || uti.contains("flac")
                    || uti.contains("ogg")
                    || uti.contains("aac")
                    || uti.contains("m4a")
                    || uti == "public.data"
                    || uti == "public.item"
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
        let accepted = sender
            .map(|info| accepts_pasteboard(&info.draggingPasteboard()))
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
        let accepted = sender
            .map(|info| accepts_pasteboard(&info.draggingPasteboard()))
            .unwrap_or(false);
        set_hover(key, accepted);
        if accepted {
            NSDragOperation::Copy
        } else {
            NSDragOperation::None
        }
    }

    extern "C-unwind" fn prepare_for_drag_operation(
        _this: &AnyObject,
        _sel: Sel,
        sender: Option<&ProtocolObject<dyn NSDraggingInfo>>,
    ) -> Bool {
        let accepted = sender
            .map(|info| accepts_pasteboard(&info.draggingPasteboard()))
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

        let Some(info) = sender else {
            return Bool::NO;
        };
        let pasteboard = info.draggingPasteboard();

        if let Some(path) = extract_audio_path(&pasteboard) {
            TARGETS.with(|map| {
                if let Some(target) = map.borrow().get(&key) {
                    target.shared.push_dropped_file(path);
                    target.repaint.notify();
                }
            });
            return Bool::YES;
        }

        if let Some(receiver) = find_audio_promise(&pasteboard) {
            let dest_dir = std::env::temp_dir().join("sonomori-drops");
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
                let shared = target.shared.clone();
                let repaint = target.repaint.clone();
                let block = RcBlock::new(move |url: NonNull<NSURL>, err: *mut NSError| {
                    if !err.is_null() {
                        return;
                    }
                    let url = unsafe { url.as_ref() };
                    if let Some(path_str) = url.path() {
                        shared.push_dropped_file(PathBuf::from(path_str.to_string()));
                        repaint.notify();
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
