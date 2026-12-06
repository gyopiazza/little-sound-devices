use nice_plug::prelude::*;

fn main() {
    if !nice_export_standalone::<storybook::Storybook>() {
        std::process::exit(1);
    }
}
