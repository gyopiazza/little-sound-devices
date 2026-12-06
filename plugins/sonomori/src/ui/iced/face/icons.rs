//! Sonomori's embedded Phosphor SVG icons mapped to [`ui::SvgIcon`].

use ui::{SvgAsset, SvgIcon};

use crate::ui::{BadgeIcon, Icon};

static PLAY: SvgAsset = SvgAsset::new(include_str!("../../../assets/icons/fill/play-fill.svg"));
static STOP: SvgAsset = SvgAsset::new(include_str!("../../../assets/icons/fill/stop-fill.svg"));
static IMPORT: SvgAsset = SvgAsset::new(include_str!("../../../assets/icons/regular/waveform.svg"));
static RANDOMIZE: SvgAsset =
    SvgAsset::new(include_str!("../../../assets/icons/regular/shuffle.svg"));
static UNDO: SvgAsset = SvgAsset::new(include_str!(
    "../../../assets/icons/regular/arrow-counter-clockwise.svg"
));
static SAVE: SvgAsset =
    SvgAsset::new(include_str!("../../../assets/icons/regular/floppy-disk.svg"));
static LOAD: SvgAsset =
    SvgAsset::new(include_str!("../../../assets/icons/regular/folder-open.svg"));
static EXCLUDE: SvgAsset = SvgAsset::new(include_str!("../../../assets/icons/regular/x.svg"));
static RESTORE: SvgAsset = SvgAsset::new(include_str!("../../../assets/icons/regular/plus.svg"));
static LOCK: SvgAsset = SvgAsset::new(include_str!("../../../assets/icons/fill/lock-fill.svg"));
static UNLOCK: SvgAsset =
    SvgAsset::new(include_str!("../../../assets/icons/regular/lock-open.svg"));

pub(super) fn icon(icon: Icon) -> SvgIcon {
    match icon {
        Icon::Play => SvgIcon::new(&PLAY),
        Icon::Stop => SvgIcon::new(&STOP),
        Icon::Import => SvgIcon::new(&IMPORT),
        Icon::Randomize => SvgIcon::new(&RANDOMIZE),
        Icon::Undo => SvgIcon::new(&UNDO),
        Icon::Save => SvgIcon::new(&SAVE),
        Icon::Load => SvgIcon::new(&LOAD),
    }
}

pub(super) fn badge(icon: BadgeIcon) -> SvgIcon {
    match icon {
        BadgeIcon::Exclude => SvgIcon::new(&EXCLUDE),
        BadgeIcon::Restore => SvgIcon::new(&RESTORE),
        BadgeIcon::Lock => SvgIcon::new(&LOCK),
        BadgeIcon::Unlock => SvgIcon::new(&UNLOCK),
    }
}
