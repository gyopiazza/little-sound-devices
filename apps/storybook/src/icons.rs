//! Self-contained vector icons for Storybook buttons.
//!
//! Uses `ui::SvgAsset` / `ui::SvgIcon` so icons are parsed once via `OnceLock`
//! and painted directly as `canvas::Path` geometry with zero rasterization.

use ui::{SvgAsset, SvgIcon};

static PLAY: SvgAsset = SvgAsset::new(
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256"><path d="M240 128a15.74 15.74 0 0 1-7.6 13.51L88.32 229.65a16 16 0 0 1-16.2.3A15.86 15.86 0 0 1 64 216.13V39.87a15.86 15.86 0 0 1 8.12-13.82 16 16 0 0 1 16.2.3l144.08 88.14A15.74 15.74 0 0 1 240 128Z"/></svg>"#,
);

static STOP: SvgAsset = SvgAsset::new(
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256"><path d="M216 56v144a16 16 0 0 1-16 16H56a16 16 0 0 1-16-16V56a16 16 0 0 1 16-16h144a16 16 0 0 1 16 16Z"/></svg>"#,
);

static POWER: SvgAsset = SvgAsset::new(
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256"><path d="M120 124V48a8 8 0 0 1 16 0v76a8 8 0 0 1-16 0Zm60.37-78.7a8 8 0 0 0-8.74 13.4C194.74 73.77 208 99.69 208 128a80 80 0 0 1-160 0c0-28.31 13.26-54.23 36.37-69.3a8 8 0 0 0-8.74-13.4C47.78 63.48 32 94.37 32 128a96 96 0 0 0 192 0c0-33.63-15.78-64.52-43.63-82.7Z"/></svg>"#,
);

static LOCK: SvgAsset = SvgAsset::new(
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256"><path d="M208 80h-32V56a48 48 0 0 0-96 0v24H48a16 16 0 0 0-16 16v112a16 16 0 0 0 16 16h160a16 16 0 0 0 16-16V96a16 16 0 0 0-16-16ZM96 56a32 32 0 0 1 64 0v24H96Zm40 101.94V184a8 8 0 0 1-16 0v-26.06a20 20 0 1 1 16 0Z"/></svg>"#,
);

static RESET: SvgAsset = SvgAsset::new(
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256"><path d="M224 128a96 96 0 0 1-94.71 96H128a95.38 95.38 0 0 1-65.9-26.2 8 8 0 0 1 11-11.63A80 80 0 1 0 71.43 71.39a3.07 3.07 0 0 1-.26.25L44.59 96H72a8 8 0 0 1 0 16H24a8 8 0 0 1-8-8V56a8 8 0 0 1 16 0v29.8l27.72-25.43A96 96 0 0 1 224 128Z"/></svg>"#,
);

static PLUS: SvgAsset = SvgAsset::new(
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256"><path d="M224 128a8 8 0 0 1-8 8h-80v80a8 8 0 0 1-16 0v-80H40a8 8 0 0 1 0-16h80V40a8 8 0 0 1 16 0v80h80a8 8 0 0 1 8 8Z"/></svg>"#,
);

pub const fn play() -> SvgIcon {
    SvgIcon::new(&PLAY)
}

pub const fn stop() -> SvgIcon {
    SvgIcon::new(&STOP)
}

pub const fn power() -> SvgIcon {
    SvgIcon::new(&POWER)
}

pub const fn lock() -> SvgIcon {
    SvgIcon::new(&LOCK)
}

pub const fn reset() -> SvgIcon {
    SvgIcon::new(&RESET)
}

pub const fn plus() -> SvgIcon {
    SvgIcon::new(&PLUS)
}
