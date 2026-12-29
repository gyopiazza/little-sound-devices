//! Checks that plugin windows are as large as the plugin's interface. Uses Audio Units that come
//! with macOS; the windows stay hidden, as this is not an active application.
//!
//! `DAW_TEST_PLUGINS=all cargo test -p daw-host --test editor_windows` also checks every other
//! installed plugin (or part of a plugin name instead of `all`), and `DAW_TEST_BUNDLE=<path>` the
//! plugins in a bundle that is not installed.

#[cfg(target_os = "macos")]
fn main() {
    mac::main();
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
mod mac {
    use std::path::Path;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use daw_core::{MidiBuffer, PluginDescriptor, PluginHost, PluginInstance, ProcessContext};
    use daw_host::RackPluginHost;
    use objc2::rc::Retained;
    use objc2::{MainThreadMarker, Message};
    use objc2_app_kit::{NSApplication, NSControl, NSScrollView, NSView, NSWindow, NSWindowDelegate};
    use objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize};

    /// Name and the least size of the interface.
    const WITH_MACOS: [(&str, f64, f64); 4] = [
        ("AUBandpass", 400.0, 150.0),
        ("AUGraphicEQ", 600.0, 300.0),
        ("AUSampler", 700.0, 500.0),
        // Has no window of its own.
        ("AUMIDISynth", 400.0, 100.0),
    ];

    pub fn main() {
        let mtm = MainThreadMarker::new().unwrap();
        NSApplication::sharedApplication(mtm);
        let host = Arc::new(RackPluginHost::new());
        let mut plugins = host.scan_plugins();
        if let Ok(bundle) = std::env::var("DAW_TEST_BUNDLE") {
            plugins = host.scan_single_plugin(Path::new(&bundle)).unwrap();
        } else {
            let wanted = std::env::var("DAW_TEST_PLUGINS").ok();
            plugins.retain(|p| match &wanted {
                Some(name) => name == "all" || p.name.contains(name.as_str()),
                None => WITH_MACOS.iter().any(|(name, ..)| p.name == *name),
            });
        }
        assert!(!plugins.is_empty());
        for desc in &plugins {
            let mut plugin = match start(&host, desc) {
                Ok(plugin) => plugin,
                Err(err) => {
                    println!("{:<28} could not be started: {err}", desc.name);
                    continue;
                }
            };
            // The user closes the window and opens it again.
            for _ in 0..2 {
                check_window(desc, plugin.as_mut());
            }
            plugin.close_editor();
            assert!(plugin.editor_window().is_none());
        }
    }

    /// Start a plugin like the app does.
    fn start(
        host: &Arc<RackPluginHost>,
        desc: &PluginDescriptor,
    ) -> Result<Box<dyn PluginInstance>, String> {
        if !host.starts_in_background(desc) {
            return host
                .instantiate(desc, 48_000.0, 512)
                .map_err(|e| e.to_string());
        }
        println!("{:<28} starts in the background", desc.name);
        let (host, desc) = (Arc::clone(host), desc.clone());
        let started = std::thread::spawn(move || {
            host.instantiate(&desc, 48_000.0, 512)
                .map_err(|e| e.to_string())
        });
        while !started.is_finished() {
            run_loop(Duration::from_millis(5));
        }
        started.join().unwrap()
    }

    fn check_window(desc: &PluginDescriptor, plugin: &mut dyn PluginInstance) {
        let name = &desc.name;
        if let Err(err) = plugin.open_editor() {
            println!("{name:<28} {:?} {err}", desc.format);
            assert!(WITH_MACOS.iter().all(|(known, ..)| known != name), "{err}");
            return;
        }
        let id = plugin.editor_window().unwrap();
        // SAFETY: ids are the address of a window, which exists while the editor is open.
        let window = unsafe { Retained::retain(id.0 as *mut NSWindow) }.unwrap();

        // Interfaces from another process arrive late.
        let opened = Instant::now();
        run_loop(Duration::from_millis(300));
        while view_size(&window).width <= 1.0 && opened.elapsed() < Duration::from_secs(5) {
            run_loop(Duration::from_millis(20));
        }
        let size = view_size(&window);
        println!(
            "{name:<28} {:?} {}x{} resizable={}",
            desc.format,
            size.width,
            size.height,
            window.isResizable()
        );
        assert_fits(name, &window);
        if name == "AUMIDISynth" {
            check_values_are_shown(&window, plugin);
            check_automation_is_shown(&window, plugin);
        }
        for (known, width, height) in WITH_MACOS {
            if known == name {
                assert!(
                    size.width >= width && size.height >= height,
                    "{name} is {size:?}"
                );
            }
        }

        // What AppKit does while the user drags a corner.
        if window.isResizable() {
            let delegate = window.delegate().unwrap();
            for step in [80.0, -40.0] {
                let content = content_size(&window);
                let wanted = NSSize::new(content.width + step, content.height + step);
                let frame = window
                    .frameRectForContentRect(NSRect::new(NSPoint::ZERO, wanted))
                    .size;
                let accepted = delegate.windowWillResize_toSize(&window, frame);
                window.setFrame_display(NSRect::new(window.frame().origin, accepted), true);
                run_loop(Duration::from_millis(100));
                let now = content_size(&window);
                println!("    dragged to {wanted:?}, now {now:?}");
                assert_fits(name, &window);
            }
        }
        window.close();
        assert!(!plugin.is_editor_open());
        run_loop(Duration::from_millis(20));
    }

    /// What the DAW sets shows in the window.
    fn check_values_are_shown(window: &NSWindow, plugin: &mut dyn PluginInstance) {
        let param = plugin.parameters().into_iter().find(|p| p.step_count == 0).unwrap();
        let state = plugin.save_state().unwrap();
        let original = values_in(&plugin_view(window));
        let mut shown = original.clone();
        for (value, is_dragged) in [(0.25, false), (0.75, false), (0.5, true)] {
            if is_dragged {
                plugin.show_parameter(param.id, value);
            } else {
                plugin.set_parameters(&[(param.id, value)]).unwrap();
            }
            run_loop(Duration::from_millis(300));
            let now = values_in(&plugin_view(window));
            println!("    {} at {value}: {}", param.name, now != shown);
            assert_ne!(now, shown, "{} is still shown as it was", param.name);
            shown = now;
        }
        plugin.load_state(&state).unwrap();
        run_loop(Duration::from_millis(300));
        assert_eq!(values_in(&plugin_view(window)), original, "after loading its settings");
    }

    /// So does what automation sets on the audio thread.
    fn check_automation_is_shown(window: &NSWindow, plugin: &mut dyn PluginInstance) {
        // Taken when the window was opened for the first time.
        let Some(mut processor) = plugin.take_processor() else {
            return;
        };
        let param = plugin.parameters().into_iter().find(|p| p.step_count == 0).unwrap();
        let before = values_in(&plugin_view(window));
        let value = if param.value_normalized < 0.5 { 0.8 } else { 0.2 };
        std::thread::spawn(move || {
            let (mut left, mut right) = ([0.0; 512], [0.0; 512]);
            let mut midi_out = MidiBuffer::with_capacity(64);
            let context = ProcessContext { sample_rate: 48_000.0, ..ProcessContext::default() };
            processor.set_parameter(param.id, value);
            processor.process(&mut left, &mut right, &[], &mut midi_out, &context);
        })
        .join()
        .unwrap();
        plugin.show_automation(&[param.id]);
        run_loop(Duration::from_millis(300));
        assert_ne!(values_in(&plugin_view(window)), before, "{} is still shown as it was", param.name);
        println!("    {} follows automation", param.name);
    }

    /// The text or number in every control of `view`.
    fn values_in(view: &NSView) -> Vec<String> {
        let own = view.downcast_ref::<NSControl>().map(|control| control.stringValue().to_string());
        let nested = view.subviews().iter().flat_map(|view| values_in(&view)).collect::<Vec<_>>();
        own.into_iter().chain(nested).collect()
    }

    fn assert_fits(name: &str, window: &NSWindow) {
        let (view, content) = (view_size(window), content_size(window));
        assert_eq!(plugin_view(window).frame().origin, NSPoint::ZERO, "{name}");
        // A long list of parameters scrolls.
        let scrolls = plugin_view(window).enclosingScrollView().is_some();
        assert!(
            (view.width - content.width).abs() < 1.0
                && ((view.height - content.height).abs() < 1.0
                    || scrolls && view.height > content.height),
            "{name}: the interface is {view:?} in a window of {content:?}"
        );
    }

    fn content_size(window: &NSWindow) -> NSSize {
        window.contentView().unwrap().frame().size
    }

    fn view_size(window: &NSWindow) -> NSSize {
        plugin_view(window).frame().size
    }

    fn plugin_view(window: &NSWindow) -> Retained<NSView> {
        let view = window
            .contentView()
            .unwrap()
            .subviews()
            .lastObject()
            .unwrap();
        match view.downcast_ref::<NSScrollView>() {
            Some(scroll) => scroll.documentView().unwrap(),
            None => view.retain(),
        }
    }

    fn run_loop(time: Duration) {
        let end = NSDate::dateWithTimeIntervalSinceNow(time.as_secs_f64());
        while end.timeIntervalSinceNow() > 0.0 {
            NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.005));
        }
    }
}
