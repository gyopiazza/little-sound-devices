//! Checks parameter access and saved settings against the plugins installed on this machine.
//! Needs third-party plugins, so it does nothing unless asked:
//! `DAW_TEST_PLUGINS=all cargo test -p daw-host --test installed_plugins`
//! (or part of a plugin name instead of `all`).

use daw_core::{DeviceSnapshot, MidiBuffer, ParamGroups, PluginFormat, PluginHost, PluginInstance};
use daw_host::RackPluginHost;

fn main() {
    let Ok(wanted) = std::env::var("DAW_TEST_PLUGINS") else {
        return;
    };
    let host = RackPluginHost::new();
    for desc in host.scan_plugins() {
        if desc.vendor == "Apple" || (wanted != "all" && !desc.name.contains(&wanted)) {
            continue;
        }
        let Ok(mut inst) = host.instantiate(&desc, 48_000.0, 512) else {
            println!("{:<28} could not be started", desc.name);
            continue;
        };
        let params = inst.parameters();
        let stable = inst.save_state() == inst.save_state();
        println!(
            "{:<28} {:?} params={} state={}B stable={stable}",
            desc.name,
            desc.format,
            params.len(),
            inst.save_state().map_or(0, |s| s.len()),
        );
        let groups = ParamGroups::of(&params).list(&params);
        let groups: Vec<_> = groups.iter().map(|g| (g.name.as_str(), g.count)).collect();
        println!("    groups={groups:?} suggested={:?}", inst.suggested_parameters());
        let Some(p) = params.iter().find(|p| p.step_count == 0) else {
            continue;
        };
        let target = if p.value_normalized < 0.5 { 0.75 } else { 0.25 };
        inst.set_parameters(&[(p.id, target)]).unwrap();
        let read = |i: &dyn Fn() -> Vec<daw_core::PluginParamInfo>| {
            i().iter().find(|q| q.id == p.id).unwrap().value_normalized
        };
        // The window belongs to the part of the plugin that is asked here.
        for value in [1.0 - target, target] {
            inst.show_parameter(p.id, value);
            let shown = read(&|| inst.parameters());
            if desc.format != PluginFormat::Clap {
                assert!((shown - value).abs() < 0.02, "{} shows {shown}", desc.name);
            }
        }
        let now = read(&|| inst.parameters());
        println!(
            "    {:?} group={:?} {:.3} -> {now:.3} {:?}",
            p.name,
            p.group,
            p.value_normalized,
            inst.parameter_text(p.id, now)
        );
        assert!(
            (now - target).abs() < 0.02,
            "{} ignored the new value",
            desc.name
        );

        let reload = |state: &[u8]| {
            let mut copy = host.instantiate(&desc, 48_000.0, 512).unwrap();
            copy.load_state(state).unwrap();
            read(&|| copy.parameters())
        };
        let unprocessed = reload(&inst.save_state().unwrap());
        let mut processor = inst.take_processor().unwrap();
        let (mut l, mut r) = (vec![0.0; 512], vec![0.0; 512]);
        processor.process(
            &mut l,
            &mut r,
            &[],
            &mut MidiBuffer::with_capacity(64),
            &Default::default(),
        );
        let processed = reload(&inst.save_state().unwrap());
        println!("    reloaded: {unprocessed:.3} before processing, {processed:.3} after");
        // Bypassed plugins never process, yet must save what was set.
        for reloaded in [unprocessed, processed] {
            assert!(
                (reloaded - target).abs() < 0.02,
                "{} lost the value",
                desc.name
            );
        }
        let _ = DeviceSnapshot::capture(&inst);
    }
}
