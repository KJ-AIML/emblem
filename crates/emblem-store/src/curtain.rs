//! The Curtain's rows (`curtain` table, one per host): reading them back at launch.
//!
//! `Store::load_curtain` reads every row with `emblem_domain::curtain::read_row`, the same reader
//! the grammar lives in, so a row that was written by hand, by a newer Emblem or by a damaged
//! disk can do no more than a rule of the engine's own can:
//!
//! - a row that is **unusable** (its key is not a host, it is over `curtain::MAX_ROW_BYTES`, it is
//!   not the right JSON) is moved, alone, to the quarantine table as `curtain.unreadable-<ms>`
//!   (a counter when the name is taken). The other rows load as they are;
//! - a row that **reads but needed mending** (a rule outside the grammar, a duplicate, a long
//!   label, more than 200 rules) loads with the bad rules dropped and the first 200 kept; its
//!   original bytes are kept in quarantine as `curtain.repaired-<ms>` and the row is rewritten
//!   with what is left (deleted when nothing is), so the next launch reads it clean and makes no
//!   second copy;
//! - a row with no rules is no row: it is deleted;
//! - at most `curtain::MAX_HOSTS` hosts are used, in key order; a row past that is set aside as
//!   `curtain.overflow-<ms>`, not deleted.
//!
//! A row over the cap is never parsed (the size is checked on the bytes the table hands over, one
//! row at a time), so a hostile file cannot make the load allocate without bound.

use emblem_domain::curtain::{self, Curtain, MAX_ROW_BYTES, RowRead};
use emblem_primitives::Clock;
use redb::{ReadableDatabase, ReadableTable};

use crate::{Store, StoreError, quarantine, redb_err, tables};

/// What reading the rows gave.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CurtainLoad {
    /// The rules of every host that has some.
    pub curtain: Curtain,
    /// How many rows were mended (their originals are in quarantine as `curtain.repaired-*`).
    pub repaired: usize,
    /// How many rows were set aside whole (`curtain.unreadable-*`, `curtain.overflow-*`).
    pub set_aside: usize,
}

/// What a read of the table decided about the rows, before anything is written.
#[derive(Default)]
struct Plan {
    /// The hosts and rules to use, in key order.
    rows: Vec<(String, Vec<curtain::HiddenRule>)>,
    /// Rows to move to quarantine whole.
    unusable: Vec<String>,
    /// Rows that were mended: the host, the original bytes and what is left.
    mended: Vec<(String, Vec<u8>, Vec<curtain::HiddenRule>)>,
    /// Rows with no rules, to delete.
    empty: Vec<String>,
}

impl Store {
    /// The Curtain, and the `curtain` table made to match it (see the module docs). A store error
    /// (not a damaged row) is returned as it is: the caller must not write rows this run, or an
    /// empty Curtain would replace what is on disk.
    pub fn load_curtain(&self, clock: &dyn Clock) -> Result<CurtainLoad, StoreError> {
        let now = clock.now();
        let mut plan = Plan::default();
        {
            let txn = self.db.begin_read().map_err(redb_err)?;
            let table = txn.open_table(tables::CURTAIN).map_err(redb_err)?;
            for row in table.iter().map_err(redb_err)? {
                let (key, value) = row.map_err(redb_err)?;
                let host = key.value();
                let bytes = value.value();
                // Over the cap: not read, not copied.
                if bytes.len() > MAX_ROW_BYTES {
                    plan.unusable.push(host.to_owned());
                    continue;
                }
                match curtain::read_row(host, bytes) {
                    RowRead::Clean(rules) if rules.is_empty() => plan.empty.push(host.to_owned()),
                    RowRead::Clean(rules) => plan.rows.push((host.to_owned(), rules)),
                    RowRead::Repaired(rules) => {
                        plan.mended
                            .push((host.to_owned(), bytes.to_vec(), rules.clone()));
                        if !rules.is_empty() {
                            plan.rows.push((host.to_owned(), rules));
                        }
                    }
                    RowRead::Unusable => plan.unusable.push(host.to_owned()),
                }
            }
        }
        let (curtain, overflow) = Curtain::from_rows(plan.rows);
        let load = CurtainLoad {
            curtain,
            repaired: plan.mended.len(),
            set_aside: plan.unusable.len().saturating_add(overflow.len()),
        };
        let changes = !plan.unusable.is_empty()
            || !plan.mended.is_empty()
            || !plan.empty.is_empty()
            || !overflow.is_empty();
        if !changes {
            return Ok(load);
        }
        self.write(|tx| {
            quarantine::set_aside_rows(
                &tx.txn,
                tables::CURTAIN,
                &plan.unusable,
                &quarantine::curtain_unreadable_key(now),
            )?;
            quarantine::set_aside_rows(
                &tx.txn,
                tables::CURTAIN,
                &overflow,
                &quarantine::curtain_overflow_key(now),
            )?;
            for (host, original, rules) in &plan.mended {
                quarantine::keep_copy(&tx.txn, &quarantine::curtain_repaired_key(now), original)?;
                let mut table = tx.txn.open_table(tables::CURTAIN).map_err(redb_err)?;
                match curtain::encode_row(rules).filter(|_| !rules.is_empty()) {
                    Some(bytes) => {
                        table
                            .insert(host.as_str(), bytes.as_slice())
                            .map_err(redb_err)?;
                    }
                    None => {
                        table.remove(host.as_str()).map_err(redb_err)?;
                    }
                }
            }
            let mut table = tx.txn.open_table(tables::CURTAIN).map_err(redb_err)?;
            for host in &plan.empty {
                table.remove(host.as_str()).map_err(redb_err)?;
            }
            Ok(())
        })?;
        Ok(load)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persisted::fixtures::*;
    use crate::tables::{CURTAIN, QUARANTINE};
    use emblem_domain::curtain::{
        HiddenRule, MAX_HOSTS, MAX_ROW_BYTES, MAX_RULES_PER_HOST, encode_row,
    };
    use emblem_domain::{Event, Tab, TabOrigin};
    use emblem_primitives::{Millis, TabId};
    use emblem_testkit::FakeClock;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        (dir, store)
    }

    fn rule(selector: &str) -> HiddenRule {
        HiddenRule {
            selector: selector.to_owned(),
            label: "div Ad".to_owned(),
            at: Millis(7),
        }
    }

    fn row(rules: &[&str]) -> Vec<u8> {
        let rules: Vec<HiddenRule> = rules.iter().map(|s| rule(s)).collect();
        encode_row(&rules).unwrap()
    }

    /// The record the engine writes when a normal tab hides `selector` on `host`.
    fn hide(b: &mut Browser, host: &str, selector: &str) -> crate::Persisted<crate::Record> {
        let event = Event::HiddenAdded {
            tab: TabId(1),
            host: host.to_owned(),
            rule: rule(selector),
        };
        b.emit(event).unwrap()
    }

    fn browser() -> Browser {
        let mut b = Browser::new();
        let mut tab = Tab::new(TabId(1), Millis(0));
        tab.origin = TabOrigin::User;
        b.emit(Event::TabOpened(tab));
        b
    }

    #[test]
    fn a_row_is_written_replaced_and_removed() {
        let (_dir, store) = store();
        let mut b = browser();
        let first = hide(&mut b, "a.test", "#one");
        let second = hide(&mut b, "a.test", "#two");
        let other = hide(&mut b, "b.test", "#x");
        store.write(|tx| tx.put(&first)).unwrap();
        assert_eq!(
            store
                .load_curtain(&FakeClock::new(1))
                .unwrap()
                .curtain
                .rules("a.test")
                .len(),
            1
        );
        // The latest record of a host is the whole row.
        store.write(|tx| tx.put(&second)).unwrap();
        store.write(|tx| tx.put(&other)).unwrap();
        let load = store.load_curtain(&FakeClock::new(2)).unwrap();
        assert_eq!(
            load.curtain
                .rules("a.test")
                .iter()
                .map(|r| &*r.selector)
                .collect::<Vec<_>>(),
            ["#one", "#two"]
        );
        assert_eq!(load.curtain.rules("b.test").len(), 1);
        assert_eq!((load.repaired, load.set_aside), (0, 0));
        // Removing the last rule deletes the row.
        let gone = b
            .emit(Event::HiddenRemoved {
                host: "b.test".to_owned(),
                selector: "#x".to_owned(),
            })
            .unwrap();
        store.write(|tx| tx.put(&gone)).unwrap();
        assert_eq!(store.raw_keys(CURTAIN), ["a.test"]);
        assert!(
            store
                .load_curtain(&FakeClock::new(3))
                .unwrap()
                .curtain
                .rules("b.test")
                .is_empty()
        );
        assert!(store.raw_keys(QUARANTINE).is_empty());
    }

    #[test]
    fn one_unreadable_row_is_quarantined_alone() {
        let (_dir, store) = store();
        let good = row(&["#a", "#b"]);
        store.raw_put(CURTAIN, "a.test", &good);
        store.raw_put(CURTAIN, "b.test", b"{ not json");
        store.raw_put(CURTAIN, "c.test", &good);
        // Not a host: set aside too, and its bytes kept.
        store.raw_put(CURTAIN, "Not A Host", &good);
        // Over the row cap: set aside without being read.
        let mut big = good.clone();
        big.resize(MAX_ROW_BYTES + 1, b' ');
        store.raw_put(CURTAIN, "d.test", &big);
        let load = store.load_curtain(&FakeClock::new(1234)).unwrap();
        // The others still load, untouched.
        assert_eq!(load.curtain.host_count(), 2);
        assert_eq!(load.curtain.rules("a.test").len(), 2);
        assert_eq!(load.curtain.rules("c.test").len(), 2);
        assert_eq!((load.repaired, load.set_aside), (0, 3));
        assert_eq!(store.raw_get(CURTAIN, "a.test"), Some(good.clone()));
        assert_eq!(store.raw_keys(CURTAIN), ["a.test", "c.test"]);
        // Each bad row went to quarantine whole, under a name of its own.
        let keys = store.raw_keys(QUARANTINE);
        assert_eq!(keys.len(), 3, "{keys:?}");
        assert!(
            keys.iter()
                .all(|k| k.starts_with("curtain.unreadable-1234")),
            "{keys:?}"
        );
        let kept: Vec<Vec<u8>> = keys
            .iter()
            .filter_map(|k| store.raw_get(QUARANTINE, k))
            .collect();
        assert!(kept.contains(&b"{ not json".to_vec()));
        assert!(kept.contains(&good));
        assert!(kept.contains(&big));
        // The next launch meets nothing to set aside again.
        let again = store.load_curtain(&FakeClock::new(9999)).unwrap();
        assert_eq!(
            (again.curtain, again.repaired, again.set_aside),
            (load.curtain, 0, 0)
        );
        assert_eq!(store.raw_keys(QUARANTINE).len(), 3);
    }

    #[test]
    fn an_over_cap_row_is_cut_to_200_and_the_original_is_kept() {
        let (_dir, store) = store();
        // 300 valid rules written by hand (the engine never makes one), as a newer or damaged
        // file might hold.
        let rules: Vec<String> = (0..300)
            .map(|n| format!(r##"{{"selector":"#r{n}","label":"","at":1}}"##))
            .collect();
        let original = format!(r##"{{"rules":[{}]}}"##, rules.join(",")).into_bytes();
        store.raw_put(CURTAIN, "a.test", &original);
        let load = store.load_curtain(&FakeClock::new(55)).unwrap();
        let kept = load.curtain.rules("a.test");
        assert_eq!(kept.len(), MAX_RULES_PER_HOST);
        assert_eq!(
            (kept[0].selector.as_str(), kept[199].selector.as_str()),
            ("#r0", "#r199")
        );
        assert_eq!((load.repaired, load.set_aside), (1, 0));
        // The original bytes are in quarantine; the row is the mended one.
        assert_eq!(store.raw_keys(QUARANTINE), ["curtain.repaired-55"]);
        assert_eq!(
            store.raw_get(QUARANTINE, "curtain.repaired-55"),
            Some(original)
        );
        let mended = store.raw_get(CURTAIN, "a.test").unwrap();
        assert_eq!(
            emblem_domain::curtain::read_row("a.test", &mended),
            emblem_domain::curtain::RowRead::Clean(kept.to_vec())
        );
        // Read again: clean, and no second copy.
        let again = store.load_curtain(&FakeClock::new(56)).unwrap();
        assert_eq!((again.repaired, again.set_aside), (0, 0));
        assert_eq!(store.raw_keys(QUARANTINE), ["curtain.repaired-55"]);
    }

    #[test]
    fn a_rule_outside_the_grammar_is_dropped_and_the_rest_kept() {
        let (_dir, store) = store();
        let original = br##"{"rules":[
            {"selector":"#good","label":"ok","at":1},
            {"selector":"a{background:url(//evil.test/x)}","label":"evil","at":2},
            {"selector":"body","label":"page","at":3},
            {"selector":".also-good","label":"ok","at":4}]}"##;
        store.raw_put(CURTAIN, "a.test", original);
        let load = store.load_curtain(&FakeClock::new(8)).unwrap();
        assert_eq!(
            load.curtain
                .rules("a.test")
                .iter()
                .map(|r| &*r.selector)
                .collect::<Vec<_>>(),
            ["#good", ".also-good"]
        );
        // The evil rule is in the quarantine copy only, never in the row.
        let mended = String::from_utf8(store.raw_get(CURTAIN, "a.test").unwrap()).unwrap();
        assert!(!mended.contains("evil"), "{mended}");
        assert_eq!(
            store.raw_get(QUARANTINE, "curtain.repaired-8").as_deref(),
            Some(&original[..])
        );
    }

    #[test]
    fn a_row_with_nothing_usable_left_is_deleted_and_kept_aside() {
        let (_dir, store) = store();
        let original = br#"{"rules":[{"selector":"a{}","label":"","at":1}]}"#;
        store.raw_put(CURTAIN, "a.test", original);
        // An empty row is no row.
        store.raw_put(CURTAIN, "b.test", br#"{"rules":[]}"#);
        let load = store.load_curtain(&FakeClock::new(3)).unwrap();
        assert!(load.curtain.is_empty());
        assert!(store.raw_keys(CURTAIN).is_empty());
        assert_eq!(
            store.raw_get(QUARANTINE, "curtain.repaired-3").as_deref(),
            Some(&original[..])
        );
    }

    #[test]
    fn hosts_past_the_cap_are_set_aside_not_lost() {
        let (_dir, store) = store();
        let good = row(&["#x"]);
        for n in 0..MAX_HOSTS + 3 {
            store.raw_put(CURTAIN, &format!("h{n:04}.test"), &good);
        }
        let load = store.load_curtain(&FakeClock::new(1)).unwrap();
        assert_eq!(load.curtain.host_count(), MAX_HOSTS);
        assert_eq!(load.set_aside, 3);
        assert_eq!(store.raw_keys(CURTAIN).len(), MAX_HOSTS);
        assert_eq!(store.raw_keys(QUARANTINE).len(), 3);
    }

    #[test]
    fn a_row_over_the_cap_is_refused_on_write() {
        let (_dir, store) = store();
        let mut b = browser();
        let ok = hide(&mut b, "b.test", "#x");
        // A state the engine's caps never make (400 rules of the longest kind in one host): the
        // record of an event about it is the whole row, and the store will not write what a read
        // would set aside.
        let rules: Vec<HiddenRule> = (0..400)
            .map(|n| HiddenRule {
                selector: format!("#{n}{}", "a".repeat(500)),
                label: "é".repeat(80),
                at: Millis(1),
            })
            .collect();
        assert!(encode_row(&rules).is_none());
        b.state.curtain.set_host("a.test", rules);
        let record = hide(&mut b, "a.test", "#one-more");
        assert!(matches!(
            store.write(|tx| tx.put(&record)),
            Err(StoreError::TooLarge(_))
        ));
        // Nothing of it was written.
        assert!(store.raw_get(CURTAIN, "a.test").is_none());
        store.write(|tx| tx.put(&ok)).unwrap();
    }

    #[test]
    fn a_rule_that_names_nothing_is_dropped_on_load_and_the_original_kept() {
        // `:nth-of-type(1)` alone matches html, head, body and every first of its kind in WebKit: a
        // hand-edited or newer-version row with it must not blank the site's pages every launch.
        let (_dir, store) = store();
        let original = br##"{"rules":[
            {"selector":"#good","label":"ok","at":1},
            {"selector":":nth-of-type(1)","label":"every first","at":2},
            {"selector":"div>:nth-of-type(2)","label":"nested","at":3},
            {"selector":"p:nth-of-type(2)","label":"fine","at":4}]}"##;
        store.raw_put(CURTAIN, "a.test", original);
        let load = store.load_curtain(&FakeClock::new(12)).unwrap();
        assert_eq!(
            load.curtain
                .rules("a.test")
                .iter()
                .map(|r| &*r.selector)
                .collect::<Vec<_>>(),
            ["#good", "p:nth-of-type(2)"]
        );
        assert_eq!((load.repaired, load.set_aside), (1, 0));
        // The sheet that would reach the page has no tag-less rule.
        let css = emblem_domain::curtain::css_of(load.curtain.rules("a.test"));
        assert!(
            !css.contains("\n:nth-of-type") && !css.starts_with(":nth"),
            "{css}"
        );
        // The row on disk is the mended one; the original is the quarantine copy.
        let mended = String::from_utf8(store.raw_get(CURTAIN, "a.test").unwrap()).unwrap();
        assert!(
            !mended.contains("every first") && !mended.contains("nested"),
            "{mended}"
        );
        assert_eq!(
            store.raw_get(QUARANTINE, "curtain.repaired-12").as_deref(),
            Some(&original[..])
        );
        // Read again: clean, no second copy.
        let again = store.load_curtain(&FakeClock::new(13)).unwrap();
        assert_eq!((again.repaired, again.set_aside), (0, 0));
        assert_eq!(store.raw_keys(QUARANTINE), ["curtain.repaired-12"]);
    }
}
