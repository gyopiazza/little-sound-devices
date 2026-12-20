//! Which editor implementation this build links.

#[allow(dead_code)]
#[derive(Clone, Copy, Debug)]
pub(crate) enum Ui {
    Iced,
}

#[allow(dead_code)]
pub const BACKEND: Ui = Ui::Iced;
