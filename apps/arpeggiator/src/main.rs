use nice_plug::prelude::*;

fn main() {
    if !nice_export_standalone::<arpeggiator::Arpeggiator>() {
        std::process::exit(1);
    }
}
