use nice_plug::prelude::*;

fn main() {
    if !nice_export_standalone::<bassline::Bassline>() {
        std::process::exit(1);
    }
}
