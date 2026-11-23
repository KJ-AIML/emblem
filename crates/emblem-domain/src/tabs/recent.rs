//! The recent-tab switcher (⌃Tab, P3e): the ring of a strip's tabs in use order.

use emblem_primitives::TabId;

use super::Strip;

/// The ring the switcher steps through, at most `cap`: the selected tab first, then the others by
/// `last_used`, newest first, ties in strip order. A strip with nothing selected starts with the
/// most recently used tab. Pure: it reads the strip and changes nothing (R1: no tab is woken).
pub fn recent_ring(strip: &Strip, cap: usize) -> Vec<TabId> {
    let selected = strip.selected_tab().map(|t| t.id);
    let mut others: Vec<(usize, &super::Tab)> = strip
        .tabs
        .iter()
        .enumerate()
        .filter(|(_, t)| Some(t.id) != selected)
        .collect();
    // Newest first; among equal stamps the one further left first (the sort is stable, but the
    // index makes the tie rule explicit).
    others.sort_by(|(ia, a), (ib, b)| b.last_used.cmp(&a.last_used).then(ia.cmp(ib)));
    selected
        .into_iter()
        .chain(others.into_iter().map(|(_, t)| t.id))
        .take(cap)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::Life;
    use super::super::fixtures::*;
    use super::*;

    fn ring(strip: &Strip, cap: usize) -> Vec<u64> {
        recent_ring(strip, cap).into_iter().map(|t| t.0).collect()
    }

    #[test]
    fn the_selected_tab_comes_first_then_the_others_newest_first() {
        let s = strip(
            vec![
                tab(1, Life::Background, 10),
                tab(2, Life::Active, 5),
                tab(3, Life::Background, 30),
                tab(4, Life::Record, 20),
            ],
            Some(2),
        );
        assert_eq!(ring(&s, 10), [2, 3, 4, 1]);
        // Nothing selected: the newest first.
        let none = strip(s.tabs.clone(), None);
        assert_eq!(ring(&none, 10), [3, 4, 1, 2]);
    }

    #[test]
    fn ties_go_in_strip_order() {
        let s = strip(
            vec![
                tab(5, Life::Record, 7),
                tab(1, Life::Active, 1),
                tab(9, Life::Record, 7),
                tab(3, Life::Record, 7),
            ],
            Some(1),
        );
        assert_eq!(ring(&s, 10), [1, 5, 9, 3]);
    }

    #[test]
    fn the_ring_is_capped_and_keeps_the_selected_tab() {
        let tabs = (1..=15).map(|i| tab(i, Life::Record, i)).collect();
        let s = strip(tabs, Some(2));
        assert_eq!(ring(&s, 10), [2, 15, 14, 13, 12, 11, 10, 9, 8, 7]);
        assert_eq!(ring(&s, 1), [2]);
        assert!(ring(&s, 0).is_empty());
    }

    #[test]
    fn one_tab_is_a_ring_of_one_and_an_empty_strip_none() {
        let s = strip(vec![tab(4, Life::Active, 0)], Some(4));
        assert_eq!(ring(&s, 10), [4]);
        assert!(ring(&Strip::default(), 10).is_empty());
    }
}
