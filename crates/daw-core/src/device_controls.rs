//! The controls on the card of a device: which parameters of its plugin the user wants at hand,
//! and what each looks like.

use serde::{Deserialize, Serialize};

use crate::plugin::PluginParamInfo;

/// A plugin with no more parameters than this shows all of them until the user picks some.
pub const MAX_AUTOMATIC_CONTROLS: usize = 16;

/// Most values a menu lists.
const MAX_MENU_STEPS: u32 = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ControlKind {
    Knob,
    Fader,
    /// On or off.
    Toggle,
    /// One of a few values, by name.
    Menu,
}

impl ControlKind {
    pub const ALL: [Self; 4] = [Self::Knob, Self::Fader, Self::Toggle, Self::Menu];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Knob => "Knob",
            Self::Fader => "Fader",
            Self::Toggle => "Toggle",
            Self::Menu => "Menu",
        }
    }

    /// Whether every value of a parameter with `step_count` steps can be set with it.
    pub const fn fits(self, step_count: u32) -> bool {
        match self {
            Self::Knob | Self::Fader => true,
            Self::Toggle => step_count == 1,
            Self::Menu => step_count >= 1 && step_count <= MAX_MENU_STEPS,
        }
    }

    /// What suits a parameter with `step_count` steps best.
    pub const fn best_for(step_count: u32) -> Self {
        if Self::Toggle.fits(step_count) {
            Self::Toggle
        } else if Self::Menu.fits(step_count) {
            Self::Menu
        } else {
            Self::Knob
        }
    }
}

/// A parameter on the card of its device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceControl {
    pub param_id: u32,
    /// What the plugin calls it, to show while the plugin is not there.
    pub name: String,
    /// `None` for what suits the parameter best.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ControlKind>,
}

impl DeviceControl {
    pub fn new(param: &PluginParamInfo) -> Self {
        Self { param_id: param.id, name: param.name.clone(), kind: None }
    }

    /// The kind to show for a parameter with `step_count` steps, which may have changed since the
    /// user chose one.
    pub fn kind_for(&self, step_count: u32) -> ControlKind {
        self.kind
            .filter(|kind| kind.fits(step_count))
            .unwrap_or(ControlKind::best_for(step_count))
    }
}

/// The controls of a device for which the user has not picked any.
pub fn automatic_controls(params: &[PluginParamInfo]) -> Vec<DeviceControl> {
    if params.len() > MAX_AUTOMATIC_CONTROLS {
        return Vec::new();
    }
    params.iter().map(DeviceControl::new).collect()
}

/// The value closest to `normalized` that a parameter with `step_count` steps can have.
pub fn snap_to_step(normalized: f64, step_count: u32) -> f64 {
    let value = normalized.clamp(0.0, 1.0);
    if step_count == 0 {
        return value;
    }
    let steps = f64::from(step_count);
    (value * steps).round() / steps
}

#[cfg(test)]
mod tests {
    use super::*;

    fn param(id: u32, step_count: u32) -> PluginParamInfo {
        PluginParamInfo {
            id,
            name: format!("Param {id}"),
            group: String::new(),
            unit: String::new(),
            step_count,
            bipolar: false,
            default_normalized: 0.0,
            value_normalized: 0.0,
        }
    }

    #[test]
    fn a_control_suits_its_parameter() {
        assert_eq!(ControlKind::best_for(0), ControlKind::Knob);
        assert_eq!(ControlKind::best_for(1), ControlKind::Toggle);
        assert_eq!(ControlKind::best_for(5), ControlKind::Menu);
        assert_eq!(ControlKind::best_for(1000), ControlKind::Knob);

        let toggle = DeviceControl { kind: Some(ControlKind::Toggle), ..DeviceControl::new(&param(1, 1)) };
        assert_eq!(toggle.kind_for(1), ControlKind::Toggle);
        assert_eq!(toggle.kind_for(0), ControlKind::Knob, "after an update of the plugin");
    }

    #[test]
    fn only_small_plugins_show_all_parameters() {
        let params: Vec<_> = (0..=MAX_AUTOMATIC_CONTROLS as u32).map(|id| param(id, 0)).collect();
        assert_eq!(automatic_controls(&params), []);
        assert_eq!(automatic_controls(&params[1..]).len(), MAX_AUTOMATIC_CONTROLS);
    }

    #[test]
    fn values_snap_to_steps() {
        assert_eq!(snap_to_step(0.3, 0), 0.3);
        assert_eq!(snap_to_step(1.7, 0), 1.0);
        assert_eq!(snap_to_step(0.3, 2), 0.5);
        assert_eq!(snap_to_step(0.6, 1), 1.0);
    }
}
