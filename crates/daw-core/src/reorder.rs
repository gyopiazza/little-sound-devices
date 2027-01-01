//! Moving several items of a list at once. An order says which item, by its present place, comes
//! to each place.

/// The order with the moved items next to each other in a gap: 0 is before the first item, and the
/// number of items, or more, after the last. `None` if nothing changes.
pub(crate) fn moved_into_gap(is_moved: &[bool], gap: usize) -> Option<Vec<usize>> {
    let gap = gap.min(is_moved.len());
    let stay = |range: std::ops::Range<usize>| range.filter(|&i| !is_moved[i]);
    let moved = (0..is_moved.len()).filter(|&i| is_moved[i]);
    let order = stay(0..gap).chain(moved).chain(stay(gap..is_moved.len())).collect();
    unless_same(order)
}

/// The order with every moved item one place further, to the front or to the back, as far as there
/// is room. Those apart stay apart. `None` if nothing changes.
pub(crate) fn moved_by_one(is_moved: &[bool], to_front: bool) -> Option<Vec<usize>> {
    let mut order: Vec<usize> = (0..is_moved.len()).collect();
    if to_front {
        for i in 1..order.len() {
            if is_moved[order[i]] && !is_moved[order[i - 1]] {
                order.swap(i, i - 1);
            }
        }
    } else {
        for i in (1..order.len()).rev() {
            if is_moved[order[i - 1]] && !is_moved[order[i]] {
                order.swap(i, i - 1);
            }
        }
    }
    unless_same(order)
}

fn unless_same(order: Vec<usize>) -> Option<Vec<usize>> {
    (!order.is_sorted()).then_some(order)
}

pub(crate) fn reorder<T>(items: &mut Vec<T>, order: &[usize]) {
    let mut old: Vec<Option<T>> = items.drain(..).map(Some).collect();
    items.extend(order.iter().filter_map(|&i| old[i].take()));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Moves the capital letters.
    fn moved(items: &str, order: impl Fn(&[bool]) -> Option<Vec<usize>>) -> Option<String> {
        let mut chars: Vec<char> = items.chars().collect();
        let is_moved: Vec<bool> = chars.iter().map(|c| c.is_uppercase()).collect();
        reorder(&mut chars, &order(&is_moved)?);
        Some(chars.into_iter().collect())
    }

    #[test]
    fn items_come_together_in_a_gap() {
        let into = |items, gap| moved(items, |is_moved| moved_into_gap(is_moved, gap));
        assert_eq!(into("AbCd", 4).as_deref(), Some("bdAC"));
        assert_eq!(into("AbCd", 99).as_deref(), Some("bdAC"));
        assert_eq!(into("aBcD", 0).as_deref(), Some("BDac"));
        // Between two of them, and beside one of them.
        assert_eq!(into("AbcD", 2).as_deref(), Some("bADc"));
        assert_eq!(into("AbCd", 1).as_deref(), Some("ACbd"));
        // They are there already.
        for gap in 1..=3 {
            assert_eq!(into("aBCd", gap), None);
        }
        assert_eq!(into("abc", 1), None);
        assert_eq!(into("", 0), None);
    }

    #[test]
    fn items_move_by_one_without_coming_together() {
        let to = |items, to_front| moved(items, |is_moved| moved_by_one(is_moved, to_front));
        assert_eq!(to("aBcD", true).as_deref(), Some("BaDc"));
        assert_eq!(to("AbCd", false).as_deref(), Some("bAdC"));
        assert_eq!(to("abCD", true).as_deref(), Some("aCDb"));
        assert_eq!(to("ABcd", false).as_deref(), Some("cABd"));
        // What is at the end already waits there for the others.
        assert_eq!(to("AbC", true).as_deref(), Some("ACb"));
        assert_eq!(to("ABc", true), None);
        assert_eq!(to("aBC", false), None);
    }
}
