//! Embedded Phosphor SVG icons mapped to [`ui::SvgIcon`].

use ui::{SvgAsset, SvgIcon};

use crate::ui::Icon;

static PLAY: SvgAsset = SvgAsset::new(include_str!("../../../assets/icons/fill/play-fill.svg"));
static STOP: SvgAsset = SvgAsset::new(include_str!("../../../assets/icons/fill/stop-fill.svg"));
static LATCH: SvgAsset = SvgAsset::new(include_str!("../../../assets/icons/fill/lock-fill.svg"));
static UNLATCH: SvgAsset =
    SvgAsset::new(include_str!("../../../assets/icons/regular/lock-open.svg"));
static CLEAR: SvgAsset = SvgAsset::new(include_str!("../../../assets/icons/regular/x.svg"));
static RESET: SvgAsset = SvgAsset::new(include_str!(
    "../../../assets/icons/regular/arrow-counter-clockwise.svg"
));

pub(super) fn icon(icon: Icon) -> SvgIcon {
    match icon {
        Icon::Play => SvgIcon::new(&PLAY),
        Icon::Stop => SvgIcon::new(&STOP),
        Icon::Latch => SvgIcon::new(&LATCH),
        Icon::Unlatch => SvgIcon::new(&UNLATCH),
        Icon::Clear => SvgIcon::new(&CLEAR),
        Icon::Reset => SvgIcon::new(&RESET),
    }
}
