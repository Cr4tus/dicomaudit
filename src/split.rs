//! Builds a train/val/test split map in which linked files stay together.

use std::collections::{BTreeMap, HashMap};

use clap::ValueEnum;

use crate::error::{Error, Result};
use crate::extract::{Record, Status};
use crate::rules::{display_patient_key, patient_key};
use crate::sha256::sha256_hex;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum GroupBy {
    /// Keep every file of a patient together
    Patient,
    /// Keep every file of a study together (one patient may span splits)
    Study,
}

#[derive(Debug, Clone)]
pub struct Options {
    pub names: Vec<String>,
    pub ratios: Vec<f64>,
    pub seed: u64,
    pub group_by: GroupBy,
}

impl Options {
    fn validate(&self) -> Result<()> {
        let bad = |m: &str| Err(Error::SplitOptions(m.to_string()));
        if self.names.len() != self.ratios.len() {
            return bad("--names and --ratios must have the same number of entries");
        }
        if self.names.len() < 2 {
            return bad("at least two splits are needed");
        }
        if self.names.iter().any(|n| n.is_empty()) {
            return bad("split names must not be empty");
        }
        let mut sorted = self.names.clone();
        sorted.sort();
        sorted.dedup();
        if sorted.len() != self.names.len() {
            return bad("split names must be unique");
        }
        if self.ratios.iter().any(|r| !r.is_finite() || *r < 0.0) {
            return bad("ratios must be non-negative numbers");
        }
        if self.ratios.iter().sum::<f64>() <= 0.0 {
            return bad("ratios must not all be zero");
        }
        Ok(())
    }
}

/// The header values that link files.
#[derive(Debug, Clone, Default)]
pub struct Item {
    pub rel: String,
    /// Normalised patient key, as used by the `patient-overlap` rule.
    pub patient: Option<String>,
    pub study: Option<String>,
    pub series: Option<String>,
    pub frame_of_reference: Option<String>,
    pub sop_instance: Option<String>,
}

/// Turns parsed records into items. Returns the items and the number of
/// unreadable files that were skipped.
pub fn items_from_records(records: &[Record]) -> (Vec<Item>, usize) {
    let mut items = Vec::new();
    let mut unreadable = 0;
    for r in records {
        match &r.status {
            Status::Unreadable(_) => unreadable += 1,
            Status::Parsed { meta, .. } => items.push(Item {
                rel: r.rel.clone(),
                patient: patient_key(meta),
                study: meta.study_uid.clone(),
                series: meta.series_uid.clone(),
                frame_of_reference: meta.frame_of_reference_uid.clone(),
                sop_instance: meta.sop_instance_uid.clone(),
            }),
        }
    }
    (items, unreadable)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    /// Relative path to split name.
    pub assignment: BTreeMap<String, String>,
    /// Files per split, in the order of `Options::names`.
    pub counts: Vec<usize>,
    /// Files without the key chosen by `--group-by`; each is its own group.
    pub ungrouped: usize,
    pub warnings: Vec<String>,
}

struct UnionFind(Vec<usize>);

impl UnionFind {
    fn find(&mut self, mut x: usize) -> usize {
        while self.0[x] != x {
            self.0[x] = self.0[self.0[x]];
            x = self.0[x];
        }
        x
    }
    fn union(&mut self, a: usize, b: usize) {
        let (a, b) = (self.find(a), self.find(b));
        // The lower index becomes the root, so roots do not depend on call order.
        self.0[a.max(b)] = a.min(b);
    }
}

struct Group {
    members: Vec<usize>,
    /// Smallest relative path; names the group for ordering.
    first: String,
    /// Hashed display of the smallest patient key, when any member has one.
    patient: Option<String>,
}

/// Assigns every item to a split. Linked files (shared patient, study, series,
/// frame of reference or SOP instance) end in the same split. The result
/// depends only on the items' contents, the options and the seed, not on the
/// order of `items`.
pub fn plan(items: &[Item], opts: &Options) -> Result<Plan> {
    opts.validate()?;
    let n = items.len();
    let mut uf = UnionFind((0..n).collect());
    let mut seen: HashMap<(u8, &str), usize> = HashMap::new();
    let mut ungrouped = 0;
    for (i, it) in items.iter().enumerate() {
        let group_key = match opts.group_by {
            GroupBy::Patient => it.patient.as_deref(),
            GroupBy::Study => it.study.as_deref(),
        };
        if group_key.is_none() {
            ungrouped += 1;
        }
        let mut keys: Vec<(u8, &str)> = Vec::new();
        if opts.group_by == GroupBy::Patient
            && let Some(p) = &it.patient
        {
            keys.push((0, p));
        }
        for (tag, v) in [
            (1, &it.study),
            (2, &it.series),
            (3, &it.frame_of_reference),
            (4, &it.sop_instance),
        ] {
            if let Some(v) = v {
                keys.push((tag, v));
            }
        }
        for k in keys {
            match seen.get(&k) {
                Some(&j) => uf.union(j, i),
                None => {
                    seen.insert(k, i);
                }
            }
        }
    }

    let mut by_root: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for i in 0..n {
        let r = uf.find(i);
        by_root.entry(r).or_default().push(i);
    }
    let mut groups: Vec<Group> = by_root
        .into_values()
        .map(|members| {
            let first = members
                .iter()
                .map(|&i| items[i].rel.clone())
                .min()
                .unwrap_or_default();
            let patient = members
                .iter()
                .filter_map(|&i| items[i].patient.as_ref())
                .min()
                .map(|k| display_patient_key(k, false));
            Group {
                members,
                first,
                patient,
            }
        })
        .collect();
    // Largest first gives the greedy fill the best chance to hit the ratios.
    // The seed only breaks ties between groups of equal size.
    let seed = opts.seed;
    let mut keyed: Vec<(String, Group)> = groups
        .drain(..)
        .map(|g| (sha256_hex(format!("{seed}:{}", g.first).as_bytes()), g))
        .collect();
    keyed.sort_by(|(ka, a), (kb, b)| {
        b.members
            .len()
            .cmp(&a.members.len())
            .then_with(|| ka.cmp(kb))
            .then_with(|| a.first.cmp(&b.first))
    });

    let sum: f64 = opts.ratios.iter().sum();
    let targets: Vec<f64> = opts.ratios.iter().map(|r| r / sum * n as f64).collect();
    let mut counts = vec![0usize; opts.names.len()];
    let mut assignment = BTreeMap::new();
    let mut warnings = Vec::new();
    for (_, g) in &keyed {
        let mut best = 0;
        let mut best_deficit = f64::NEG_INFINITY;
        for (s, target) in targets.iter().enumerate() {
            let deficit = target - counts[s] as f64;
            if deficit > best_deficit {
                best = s;
                best_deficit = deficit;
            }
        }
        let size = g.members.len();
        if size as f64 > 2.0 * targets[best] {
            let who = match &g.patient {
                Some(h) => format!("group {h}"),
                None => format!("group containing {}", g.first),
            };
            warnings.push(format!(
                "{who} has {size} files, more than twice the target of {:.1} files for split '{}'",
                targets[best], opts.names[best]
            ));
        }
        counts[best] += size;
        for &i in &g.members {
            assignment.insert(items[i].rel.clone(), opts.names[best].clone());
        }
    }
    Ok(Plan {
        assignment,
        counts,
        ungrouped,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts() -> Options {
        Options {
            names: vec!["train".into(), "val".into(), "test".into()],
            ratios: vec![0.7, 0.15, 0.15],
            seed: 0,
            group_by: GroupBy::Patient,
        }
    }

    fn item(rel: &str, patient: Option<&str>) -> Item {
        Item {
            rel: rel.into(),
            patient: patient.map(str::to_string),
            ..Item::default()
        }
    }

    /// `patients` patients with `per` files each, all unlinked otherwise.
    fn cohort(patients: usize, per: usize) -> Vec<Item> {
        (0..patients)
            .flat_map(|p| {
                (0..per).map(move |f| item(&format!("p{p}/{f}.dcm"), Some(&format!("p{p}"))))
            })
            .collect()
    }

    fn split_of<'a>(plan: &'a Plan, rel: &str) -> &'a str {
        &plan.assignment[rel]
    }

    #[test]
    fn patient_files_stay_together() {
        let items = cohort(30, 4);
        let p = plan(&items, &opts()).unwrap();
        for pat in 0..30 {
            let s = split_of(&p, &format!("p{pat}/0.dcm"));
            for f in 1..4 {
                assert_eq!(split_of(&p, &format!("p{pat}/{f}.dcm")), s);
            }
        }
        assert_eq!(p.assignment.len(), 120);
    }

    #[test]
    fn ratios_are_met_with_many_small_groups() {
        let p = plan(&cohort(100, 3), &opts()).unwrap();
        assert_eq!(p.counts.iter().sum::<usize>(), 300);
        assert!((p.counts[0] as i64 - 210).abs() <= 3, "{:?}", p.counts);
        assert!((p.counts[1] as i64 - 45).abs() <= 3, "{:?}", p.counts);
        assert!((p.counts[2] as i64 - 45).abs() <= 3, "{:?}", p.counts);
        assert!(p.warnings.is_empty());
    }

    #[test]
    fn shared_uids_link_different_patients() {
        let mut items = vec![
            item("a.dcm", Some("a")),
            item("b.dcm", Some("b")),
            item("c.dcm", Some("c")),
            item("d.dcm", Some("d")),
            item("e.dcm", Some("e")),
        ];
        items[0].study = Some("1.1".into());
        items[1].study = Some("1.1".into()); // a-b by study
        items[1].series = Some("2.2".into());
        items[2].series = Some("2.2".into()); // b-c by series
        items[2].frame_of_reference = Some("3.3".into());
        items[3].frame_of_reference = Some("3.3".into()); // c-d by frame of reference
        let p = plan(&items, &opts()).unwrap();
        let s = split_of(&p, "a.dcm");
        for r in ["b.dcm", "c.dcm", "d.dcm"] {
            assert_eq!(split_of(&p, r), s);
        }
    }

    #[test]
    fn duplicate_sop_instances_stay_together() {
        let mut items = vec![item("a.dcm", Some("a")), item("b.dcm", Some("b"))];
        items[0].sop_instance = Some("9.9".into());
        items[1].sop_instance = Some("9.9".into());
        let p = plan(&items, &opts()).unwrap();
        assert_eq!(split_of(&p, "a.dcm"), split_of(&p, "b.dcm"));
    }

    #[test]
    fn group_by_study_ignores_patient() {
        let mut items = cohort(40, 1);
        for (i, it) in items.iter_mut().enumerate() {
            it.patient = Some("same".into());
            it.study = Some(format!("1.{i}"));
        }
        let by_patient = plan(&items, &opts()).unwrap();
        assert_eq!(by_patient.counts.iter().filter(|&&c| c > 0).count(), 1);
        let mut o = opts();
        o.group_by = GroupBy::Study;
        let by_study = plan(&items, &o).unwrap();
        assert!(by_study.counts.iter().all(|&c| c > 0));
        assert_eq!(by_study.ungrouped, 0);
    }

    #[test]
    fn files_without_patient_are_separate_groups() {
        let items: Vec<Item> = (0..20).map(|i| item(&format!("{i}.dcm"), None)).collect();
        let p = plan(&items, &opts()).unwrap();
        assert_eq!(p.ungrouped, 20);
        assert!(p.counts.iter().all(|&c| c > 0));
        assert!(p.warnings.is_empty());
    }

    #[test]
    fn same_seed_same_output_and_order_independent() {
        let items = cohort(25, 2);
        let a = plan(&items, &opts()).unwrap();
        let mut rev = items.clone();
        rev.reverse();
        assert_eq!(a, plan(&rev, &opts()).unwrap());
        assert_eq!(a, plan(&items, &opts()).unwrap());
    }

    #[test]
    fn seed_changes_the_assignment() {
        let items = cohort(25, 2);
        let a = plan(&items, &opts()).unwrap();
        let mut o = opts();
        o.seed = 1;
        assert_ne!(a.assignment, plan(&items, &o).unwrap().assignment);
    }

    #[test]
    fn oversized_group_warns_without_raw_id() {
        let mut items = cohort(10, 1);
        items.extend((0..60).map(|i| item(&format!("big/{i}.dcm"), Some("secret-id"))));
        let mut o = opts();
        o.ratios = vec![0.2, 0.4, 0.4];
        let p = plan(&items, &o).unwrap();
        assert_eq!(p.warnings.len(), 1, "{:?}", p.warnings);
        assert!(p.warnings[0].contains("60 files"));
        assert!(!p.warnings[0].contains("secret-id"));
        let s = split_of(&p, "big/0.dcm");
        assert!((0..60).all(|i| split_of(&p, &format!("big/{i}.dcm")) == s));
    }

    #[test]
    fn zero_ratio_split_stays_empty() {
        let mut o = opts();
        o.ratios = vec![0.5, 0.5, 0.0];
        let p = plan(&cohort(20, 2), &o).unwrap();
        assert_eq!(p.counts[2], 0);
    }

    #[test]
    fn invalid_options_are_rejected() {
        let items = cohort(2, 1);
        for (names, ratios) in [
            (vec!["a", "b"], vec![1.0]),
            (vec!["a"], vec![1.0]),
            (vec!["a", "a"], vec![1.0, 1.0]),
            (vec!["a", "b"], vec![0.0, 0.0]),
            (vec!["a", "b"], vec![-1.0, 2.0]),
            (vec!["a", ""], vec![1.0, 1.0]),
        ] {
            let o = Options {
                names: names.into_iter().map(String::from).collect(),
                ratios,
                ..opts()
            };
            assert!(plan(&items, &o).is_err());
        }
    }

    #[test]
    fn empty_input_gives_empty_plan() {
        let p = plan(&[], &opts()).unwrap();
        assert!(p.assignment.is_empty());
    }
}
