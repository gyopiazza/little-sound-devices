//! Finding the right parameters of a plugin that may have thousands of them.

use std::collections::HashSet;

use daw_core::{PARAM_EPSILON, PluginParamInfo};

use crate::limits::{MAX_CANDIDATES, MAX_GROUPS};
use crate::tools::ParamRef;
use crate::wire::ToolError;

/// A named section of a plugin and how many parameters it has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub name: String,
    pub count: usize,
}

/// Section a parameter belongs to: the one the plugin reports, else the leading words of the
/// name that it shares with other parameters ("Osc 1 Level" -> "Osc 1").
pub struct Groups {
    prefixes: HashSet<String>,
}

impl Groups {
    pub fn of(params: &[PluginParamInfo]) -> Self {
        let mut seen = HashSet::new();
        let mut prefixes = HashSet::new();
        for param in params {
            let prefix = name_prefix(&param.name);
            if !prefix.is_empty() && !seen.insert(prefix) {
                prefixes.insert(prefix.to_string());
            }
        }
        Self { prefixes }
    }

    /// Group of `param`, or `""` if it stands alone.
    pub fn name<'a>(&self, param: &'a PluginParamInfo) -> &'a str {
        if !param.group.is_empty() {
            return &param.group;
        }
        let prefix = name_prefix(&param.name);
        if self.prefixes.contains(prefix) {
            prefix
        } else {
            ""
        }
    }

    /// Groups in the plugin's own order, and how many more there are than returned.
    pub fn list(&self, params: &[PluginParamInfo]) -> (Vec<Group>, usize) {
        let mut groups: Vec<Group> = Vec::new();
        for param in params {
            let name = self.name(param);
            match groups.iter_mut().find(|g| g.name == name) {
                Some(group) => group.count += 1,
                None => groups.push(Group {
                    name: name.to_string(),
                    count: 1,
                }),
            }
        }
        let omitted = groups.len().saturating_sub(MAX_GROUPS);
        groups.truncate(MAX_GROUPS);
        (groups, omitted)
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

pub fn is_changed(param: &PluginParamInfo) -> bool {
    (param.value_normalized - param.default_normalized).abs() > PARAM_EPSILON.max(1e-4)
}

/// Rank how well `text` matches all words of `query` (higher is better).
pub fn match_score(query: &str, name: &str, context: &str) -> Option<u32> {
    let (query, name) = (query.trim().to_lowercase(), name.to_lowercase());
    let context = context.to_lowercase();
    if query.is_empty() {
        return Some(0);
    }
    if name == query {
        return Some(u32::MAX);
    }
    let mut score = if name.starts_with(&query) { 50 } else { 0 };
    for word in query.split_whitespace() {
        score += if name.split_whitespace().any(|w| w == word) {
            20
        } else if name.split_whitespace().any(|w| w.starts_with(word)) {
            10
        } else if name.contains(word) {
            5
        } else if context.contains(word) {
            3
        } else {
            return None;
        };
    }
    Some(score)
}

/// Resolve what the agent wrote to exactly one parameter, or explain the options.
pub fn resolve<'a>(
    params: &'a [PluginParamInfo],
    wanted: &ParamRef,
) -> Result<&'a PluginParamInfo, ToolError> {
    let name = match wanted {
        ParamRef::Id(id) => {
            return params.iter().find(|p| p.id == *id).ok_or_else(|| {
                format!("There is no parameter {id}; look it up with params_find.").into()
            });
        }
        ParamRef::Name(name) => name.trim(),
    };
    let exact: Vec<&PluginParamInfo> = params
        .iter()
        .filter(|p| p.name.eq_ignore_ascii_case(name))
        .collect();
    if let [only] = exact.as_slice() {
        return Ok(only);
    }
    let groups = Groups::of(params);
    let quote = |options: &[&PluginParamInfo]| {
        let mut text: Vec<String> = options
            .iter()
            .take(MAX_CANDIDATES)
            .map(|p| match groups.name(p) {
                "" => format!("{} ({})", p.id, p.name),
                group => format!("{} ({group}: {})", p.id, p.name),
            })
            .collect();
        if options.len() > MAX_CANDIDATES {
            text.push(format!("{} more", options.len() - MAX_CANDIDATES));
        }
        text.join(", ")
    };
    if !exact.is_empty() {
        return Err(format!(
            "{} parameters are named '{name}'; use an id: {}",
            exact.len(),
            quote(&exact)
        )
        .into());
    }
    let mut similar: Vec<(u32, &PluginParamInfo)> = params
        .iter()
        .filter_map(|p| Some((match_score(name, &p.name, groups.name(p))?, p)))
        .collect();
    similar.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    if similar.is_empty() {
        return Err(format!("There is no parameter '{name}'; search with params_find.").into());
    }
    let similar: Vec<&PluginParamInfo> = similar.into_iter().map(|(_, p)| p).collect();
    Err(format!(
        "There is no parameter named exactly '{name}'. Similar: {}",
        quote(&similar)
    )
    .into())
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
        let (groups, omitted) = Groups::of(&params).list(&params);
        let names: Vec<_> = groups.iter().map(|g| (g.name.as_str(), g.count)).collect();
        assert_eq!(
            names,
            [("Osc 1", 2), ("Osc 2", 2), ("", 1), ("Filter/A", 1)]
        );
        assert_eq!(omitted, 0);
    }

    #[test]
    fn search_ranks_exact_names_first_and_uses_groups() {
        let score = |name, group| match_score("cutoff", name, group);
        assert!(score("Cutoff", "") > score("Cutoff Mod", ""));
        assert!(score("Cutoff Mod", "") > score("LFO Cutoff", ""));
        assert_eq!(score("Resonance", ""), None);
        assert!(match_score("filter 1 cutoff", "Cutoff", "Filter 1").is_some());
    }

    #[test]
    fn ambiguous_names_list_their_ids() {
        let params = [
            param(3, "Cutoff", "Filter 1"),
            param(9, "Cutoff", "Filter 2"),
        ];
        let error = resolve(&params, &ParamRef::Name("cutoff".into()))
            .unwrap_err()
            .0;
        assert!(
            error.contains("3 (Filter 1: Cutoff), 9 (Filter 2: Cutoff)"),
            "{error}"
        );
        assert_eq!(resolve(&params, &ParamRef::Id(9)).unwrap().id, 9);
        let error = resolve(&params, &ParamRef::Name("cut".into()))
            .unwrap_err()
            .0;
        assert!(error.contains("Similar"), "{error}");
    }
}
