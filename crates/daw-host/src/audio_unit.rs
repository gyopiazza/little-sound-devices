//! Audio Unit features of macOS that `truce-rack-au` does not cover.

use std::collections::HashSet;
use std::ffi::c_void;
use std::ptr;

use objc2::encode::{Encode, Encoding};
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{class, msg_send};
use objc2_app_kit::NSView;
use objc2_foundation::{NSArray, NSBundle, NSNumber, NSString};
use truce_rack::au::AuPlugin;

/// Architecture of this process, as `NSBundle` numbers them.
const HOST_ARCHITECTURE: isize = if cfg!(target_arch = "aarch64") {
    0x0100_000c
} else {
    0x0100_0007
};

/// The `AudioUnit` of a plugin that is kept alive elsewhere.
#[derive(Clone, Copy)]
pub(crate) struct AudioUnitRef(truce_rack::au::AudioComponentInstance);

// SAFETY: only used on the main thread, see the functions that take it.
unsafe impl Send for AudioUnitRef {}

impl AudioUnitRef {
    pub(crate) fn of(plugin: &AuPlugin) -> Self {
        Self(plugin.audio_unit())
    }
}

/// `AudioUnitParameter`, one in the global scope.
#[repr(C)]
struct UnitParameter {
    unit: truce_rack::au::AudioComponentInstance,
    id: u32,
    scope: u32,
    element: u32,
}

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AUParameterListenerNotify(
        sending_listener: *const c_void,
        sending_object: *const c_void,
        parameter: *const UnitParameter,
    ) -> i32;
}

/// Stands for all parameters of a plugin (`kAUParameterListener_AnyParameter`).
pub(crate) const ANY_PARAMETER: u32 = u32::MAX;

/// Tell the window of a plugin that parameters have changed. Audio Units do not do so themselves
/// when the host sets a value. Main thread only.
pub(crate) fn announce_parameters(unit: AudioUnitRef, ids: impl IntoIterator<Item = u32>) {
    for id in ids {
        let parameter = UnitParameter { unit: unit.0, id, scope: 0, element: 0 };
        // SAFETY: documented signature and layout. The unit is alive, and without a sender the
        // change goes to all who listen.
        unsafe { AUParameterListenerNotify(ptr::null(), ptr::null(), &parameter) };
    }
}

/// Apple's list of all parameters and presets, for plugins without a window of their own. Main
/// thread only; the view must be gone before the plugin is.
pub(crate) fn parameter_view(unit: AudioUnitRef) -> Option<Retained<NSView>> {
    const TITLE_PROPERTIES_AND_PARAMETERS: u32 = 0b111;
    let class = framework_class("CoreAudioKit", c"AUGenericView")?;
    // SAFETY: these are the documented types of `-[AUGenericView initWithAudioUnit:displayFlags:]`,
    // and `AUGenericView` is an `NSView`.
    unsafe {
        let view: Allocated<NSView> = msg_send![class, alloc];
        msg_send![view, initWithAudioUnit: unit.0, displayFlags: TITLE_PROPERTIES_AND_PARAMETERS]
    }
}

/// Ids of the installed Audio Units built only for another kind of processor. macOS runs those
/// in a process of their own.
pub(crate) fn foreign_components() -> HashSet<String> {
    let Some(manager) = framework_class("AVFAudio", c"AVAudioUnitComponentManager") else {
        return HashSet::new();
    };
    // SAFETY: documented types of `AVAudioUnitComponentManager` and `AVAudioUnitComponent`.
    unsafe {
        let manager: Retained<AnyObject> = msg_send![manager, sharedAudioUnitComponentManager];
        let all: Retained<AnyObject> = msg_send![class!(NSPredicate), predicateWithValue: true];
        let components: Retained<NSArray<AnyObject>> =
            msg_send![&manager, componentsMatchingPredicate: &*all];
        components
            .iter()
            .filter(|component| {
                let built_for: Retained<NSArray<NSNumber>> =
                    msg_send![component, availableArchitectures];
                !built_for.is_empty() && built_for.iter().all(|a| a.as_isize() != HOST_ARCHITECTURE)
            })
            .map(|component| {
                let id: ComponentDescription = msg_send![&component, audioComponentDescription];
                [id.kind, id.subtype, id.manufacturer]
                    .map(four_cc)
                    .join(":")
            })
            .collect()
    }
}

/// A component code the way `truce-rack-au` writes it in plugin ids.
fn four_cc(code: u32) -> String {
    let bytes = code.to_be_bytes();
    if bytes.iter().all(|b| b.is_ascii_graphic() && *b != b':') {
        bytes.iter().copied().map(char::from).collect()
    } else {
        format!("{code:08x}")
    }
}

/// `AudioComponentDescription`.
#[repr(C)]
struct ComponentDescription {
    kind: u32,
    subtype: u32,
    manufacturer: u32,
    flags: u32,
    flags_mask: u32,
}

// SAFETY: same layout and name as the C type.
unsafe impl Encode for ComponentDescription {
    const ENCODING: Encoding = Encoding::Struct(
        "AudioComponentDescription",
        &[
            u32::ENCODING,
            u32::ENCODING,
            u32::ENCODING,
            u32::ENCODING,
            u32::ENCODING,
        ],
    );
}

/// A class of a system framework, loaded only now that it is needed.
fn framework_class(framework: &str, class: &std::ffi::CStr) -> Option<&'static AnyClass> {
    AnyClass::get(class).or_else(|| {
        let path = format!("/System/Library/Frameworks/{framework}.framework");
        let bundle = NSBundle::bundleWithPath(&NSString::from_str(&path))?;
        // SAFETY: runs the initializers of a framework that ships with macOS.
        unsafe { bundle.load() }
            .then(|| AnyClass::get(class))
            .flatten()
    })
}
