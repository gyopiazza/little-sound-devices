//! The sections that the parameters of a plugin are in, for plugins that have hundreds of them.

use std::collections::{HashMap, HashSet};

use crate::plugin::PluginParamInfo;

/// A named section of a plugin and how many parameters it has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParamGroup {
    pub name: String,
    pub count: usize,
}

/// Section a parameter belongs to: the one the plugin reports, unless nearly all are in it, else the
/// leading words of the name that it shares with other parameters ("Osc 1 Level" -> "Osc 1").
pub struct ParamGroups {
    prefixes: HashSet<String>,
    /// The group that nearly all parameters are in, which says nothing about them.
    catch_all: Option<String>,
}

/// Share of the parameters from which on a group says nothing about them.
const CATCH_ALL: f32 = 0.9;

impl ParamGroups {
    pub fn of(params: &[PluginParamInfo]) -> Self {
        let mut seen = HashSet::new();
        let mut prefixes = HashSet::new();
        for param in params {
            let prefix = name_prefix(&param.name);
            if !prefix.is_empty() && !seen.insert(prefix) {
                prefixes.insert(prefix.to_string());
            }
        }
        let mut sizes: HashMap<&str, usize> = HashMap::new();
        for param in params.iter().filter(|param| !param.group.is_empty()) {
            *sizes.entry(&param.group).or_default() += 1;
        }
        let is_catch_all = |size: usize| size as f32 >= CATCH_ALL * params.len() as f32;
        let catch_all = sizes.into_iter().find(|(_, size)| is_catch_all(*size));
        Self { prefixes, catch_all: catch_all.map(|(group, _)| group.to_string()) }
    }

    /// Group of `param`, or `""` if it stands alone.
    pub fn name<'a>(&self, param: &'a PluginParamInfo) -> &'a str {
        if !param.group.is_empty() && self.catch_all.as_ref() != Some(&param.group) {
            return &param.group;
        }
        let prefix = name_prefix(&param.name);
        if self.prefixes.contains(prefix) {
            prefix
        } else {
            ""
        }
    }

    /// Groups in the plugin's own order.
    pub fn list(&self, params: &[PluginParamInfo]) -> Vec<ParamGroup> {
        let mut groups: Vec<ParamGroup> = Vec::new();
        for param in params {
            let name = self.name(param);
            match groups.iter_mut().find(|g| g.name == name) {
                Some(group) => group.count += 1,
                None => groups.push(ParamGroup {
                    name: name.to_string(),
                    count: 1,
                }),
            }
        }
        groups
    }
}

/// First word of a name plus a number following it.
fn name_prefix(name: &str) -> &str {
    let mut words = name.match_indices(' ').map(|(i, _)| i);
    let Some(first) = words.next() else {
        return "";
    };
    let second = words.next().unwrap_or(name.len());
    let numbered = name[first + 1..second].chars().all(|c| c.is_ascii_digit());
    if numbered && second < name.len() {
        &name[..second]
    } else {
        &name[..first]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn param(id: u32, name: &str, group: &str) -> PluginParamInfo {
        PluginParamInfo {
            id,
            name: name.into(),
            group: group.into(),
            unit: String::new(),
            step_count: 0,
            bipolar: false,
            default_normalized: 0.0,
            value_normalized: 0.0,
        }
    }

    #[test]
    fn groups_come_from_the_plugin_or_shared_name_prefixes() {
        let params = [
            param(0, "Osc 1 Level", ""),
            param(1, "Osc 1 Pan", ""),
            param(2, "Osc 2 Level", ""),
            param(3, "Osc 2 Pan", ""),
            param(4, "Master Tune", ""),
            param(5, "Cutoff", "Filter/A"),
        ];
        let groups = ParamGroups::of(&params).list(&params);
        let names: Vec<_> = groups.iter().map(|g| (g.name.as_str(), g.count)).collect();
        assert_eq!(
            names,
            [("Osc 1", 2), ("Osc 2", 2), ("", 1), ("Filter/A", 1)]
        );
    }

    #[test]
    fn a_group_with_nearly_everything_says_nothing() {
        let mut params: Vec<_> = (0..20).map(|i| param(i, &format!("BLK{} Gate", i / 5), "Global")).collect();
        params.push(param(20, "Bypass", ""));
        let groups = ParamGroups::of(&params).list(&params);
        let names: Vec<_> = groups.iter().map(|g| (g.name.as_str(), g.count)).collect();
        assert_eq!(names, [("BLK0", 5), ("BLK1", 5), ("BLK2", 5), ("BLK3", 5), ("", 1)]);
    }
}
