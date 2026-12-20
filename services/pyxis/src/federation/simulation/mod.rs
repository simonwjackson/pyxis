//! The federation fault campaign: a deterministic simulation that drives the shipping
//! code (D97).
//!
//! Each seed builds 3 to 5 real cores (`AppState` and `Engine` on real state
//! directories), two accounts with overlapping local names and ids, and clients that
//! pair as devices. Only time, randomness, transport and process lifecycle are replaced,
//! at the seams D95 and D96 added: a seeded ambient per core (`ambient`), an in-memory
//! network with seeded frame faults (`net`), and opening, crashing, restoring and
//! switching off cores (`core`, `step`). The generator (`gen`) draws operations and
//! faults; the oracle (`oracle`, `ready`, `converge`, `media_check`) checks safety after
//! every step and convergence after the final heal (`heal`); `run::shrink` minimizes a
//! failing seed.
//!
//! Entry points (see `just fedsim`, `just fedsim-replay`):
//! - `regression_seeds` runs the fixed regression set in `just verify`.
//! - `campaign` (ignored) runs `PYXIS_FEDSIM_FROM`..+`PYXIS_FEDSIM_COUNT` seeds on
//!   `PYXIS_FEDSIM_JOBS` threads and writes a JSON report to `PYXIS_FEDSIM_REPORT`.
//! - `replay` (ignored) runs `PYXIS_FEDSIM_SEED` (with `PYXIS_FEDSIM_GENERATOR` checked
//!   against [`gen::GENERATOR`]), prints its outcome and, on failure, the shrunk plan.

mod admin;
mod ambient;
mod converge;
mod core;
mod cut;
mod gen;
mod heal;
mod media_check;
mod net;
mod ops;
mod oracle;
mod ready;
mod regressions;
mod run;
mod sessions;
mod step;
mod world;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use run::Outcome;

/// Fixed seeds in `just verify`: small, quick, and covering every step kind between
/// them. Seeds that once failed join this list with the defect they found.
const REGRESSION: &[u64] = &[2, 3, 5, 8, 13, 21, 34, 55];

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn describe(outcome: &Outcome) -> String {
    serde_json::to_string_pretty(outcome).unwrap_or_default()
}

#[test]
fn regression_seeds() {
    for &seed in REGRESSION {
        let plan = gen::plan(seed);
        let outcome = run::run(&plan, false);
        assert!(
            !outcome.failed(),
            "seed {seed} ({}) failed:\n{}",
            gen::GENERATOR,
            describe(&outcome)
        );
    }
}

/// The minimal reproducers of every defect the campaign found (see `regressions`).
#[test]
fn found_defects_stay_fixed() {
    for (name, plan) in regressions::all() {
        let outcome = run::run(&plan, false);
        assert!(
            !outcome.failed(),
            "{name} failed again:\n{}",
            describe(&outcome)
        );
        // A documented limit's plan must show exactly that outcome, counted.
        if name.starts_with("G:") {
            assert!(
                outcome.limits.contains_key("G.restoredDiskForkedItsLog"),
                "{name}: {}",
                describe(&outcome)
            );
        }
        if name.starts_with("B:") {
            assert!(
                outcome
                    .limits
                    .contains_key("B.removalCutAWriteAnotherMemberHeld"),
                "{name}: {}",
                describe(&outcome)
            );
        }
    }
}

/// One plan replays to the same trace: the simulation is deterministic.
#[test]
fn a_seed_replays_exactly() {
    let plan = gen::plan(7);
    let first = run::run(&plan, false);
    let second = run::run(&plan, false);
    assert_eq!(first.trace, second.trace, "seed 7 did not replay exactly");
    assert_eq!(first.violations.len(), second.violations.len());
}

#[test]
#[ignore = "the campaign: run with `just fedsim`"]
fn campaign() {
    let from = env_u64("PYXIS_FEDSIM_FROM", 0);
    // `PYXIS_FEDSIM_SEEDS` (space-separated) runs exactly those seeds instead of a range.
    let listed: Vec<u64> = std::env::var("PYXIS_FEDSIM_SEEDS")
        .unwrap_or_default()
        .split_whitespace()
        .filter_map(|s| s.parse().ok())
        .collect();
    let count = if listed.is_empty() {
        env_u64("PYXIS_FEDSIM_COUNT", 100)
    } else {
        listed.len() as u64
    };
    let listed = Arc::new(listed);
    let jobs = env_u64("PYXIS_FEDSIM_JOBS", 4).max(1);
    let report =
        std::env::var("PYXIS_FEDSIM_REPORT").unwrap_or_else(|_| "fedsim-report.json".into());
    let started = std::time::Instant::now();
    let next = Arc::new(AtomicU64::new(from));
    let outcomes: Arc<Mutex<Vec<Outcome>>> = Arc::default();
    let workers: Vec<_> = (0..jobs)
        .map(|_| {
            let (next, outcomes, listed) = (next.clone(), outcomes.clone(), listed.clone());
            std::thread::spawn(move || loop {
                let index = next.fetch_add(1, Ordering::SeqCst);
                if index >= from + count {
                    return;
                }
                let seed = if listed.is_empty() {
                    index
                } else {
                    listed[(index - from) as usize]
                };
                let plan = gen::plan(seed);
                let mut outcome = run::run(&plan, false);
                if !outcome.violations.is_empty() && env_u64("PYXIS_FEDSIM_SHRINK", 1) == 1 {
                    let (shrunk, _) = run::shrink(&plan, 200);
                    outcome.notes.push(format!(
                        "shrunk to {} steps: {}",
                        shrunk.steps.len(),
                        serde_json::to_string(&shrunk).unwrap_or_default()
                    ));
                }
                let done = outcomes.lock().expect("outcomes");
                eprintln!(
                    "seed {seed}: {} in {} ms",
                    if outcome.failed() { "FAILED" } else { "ok" },
                    outcome.millis
                );
                drop(done);
                outcomes.lock().expect("outcomes").push(outcome);
            })
        })
        .collect();
    for worker in workers {
        worker.join().expect("campaign worker");
    }
    let mut outcomes = std::mem::take(&mut *outcomes.lock().expect("outcomes"));
    outcomes.sort_by_key(|o| o.seed);
    let summary = summarize(
        &outcomes,
        from,
        count,
        jobs,
        started.elapsed().as_secs_f64(),
    );
    std::fs::write(&report, serde_json::to_vec_pretty(&summary).unwrap()).expect("write report");
    let failed: Vec<u64> = outcomes
        .iter()
        .filter(|o| o.failed())
        .map(|o| o.seed)
        .collect();
    assert!(
        failed.is_empty(),
        "{} of {count} seeds failed: {failed:?}; report in {report}",
        failed.len()
    );
}

fn summarize(outcomes: &[Outcome], from: u64, count: u64, jobs: u64, seconds: f64) -> Value {
    let mut kinds: BTreeMap<String, u64> = BTreeMap::new();
    let mut limits: BTreeMap<String, u64> = BTreeMap::new();
    let mut checked: BTreeMap<String, u64> = BTreeMap::new();
    let mut wire: BTreeMap<String, u64> = BTreeMap::new();
    let mut seeds_per_kind: BTreeMap<String, u64> = BTreeMap::new();
    let mut cores: BTreeMap<u8, u64> = BTreeMap::new();
    for outcome in outcomes {
        *cores.entry(outcome.cores).or_default() += 1;
        for (k, v) in &outcome.kinds {
            *kinds.entry(k.clone()).or_default() += v;
            *seeds_per_kind.entry(k.clone()).or_default() += 1;
        }
        for (map, from) in [
            (&mut limits, &outcome.limits),
            (&mut checked, &outcome.checked),
            (&mut wire, &outcome.wire),
        ] {
            for (k, v) in from {
                *map.entry(k.clone()).or_default() += v;
            }
        }
    }
    let failures: Vec<Value> = outcomes
        .iter()
        .filter(|o| o.failed())
        .map(|o| json!({ "seed": o.seed, "violations": o.violations, "setupError": o.setup_error, "notes": o.notes }))
        .collect();
    json!({
        "generator": gen::GENERATOR,
        "seeds": { "from": from, "count": count, "to": from + count - 1 },
        "jobs": jobs,
        "wallSeconds": seconds,
        "failed": failures.len(),
        "coresPerSeed": cores,
        "stepsByKind": kinds,
        "seedsByKind": seeds_per_kind,
        "limits": limits,
        "checks": checked,
        "wire": wire,
        "failures": failures,
    })
}

#[test]
#[ignore = "replay one seed: `just fedsim-replay <seed>`"]
fn replay() {
    let seed = env_u64("PYXIS_FEDSIM_SEED", 0);
    if let Ok(generator) = std::env::var("PYXIS_FEDSIM_GENERATOR") {
        assert_eq!(
            generator,
            gen::GENERATOR,
            "this tree has another generator version"
        );
    }
    let plan = match std::env::var("PYXIS_FEDSIM_PLAN") {
        Ok(path) => {
            serde_json::from_slice(&std::fs::read(path).expect("plan file")).expect("plan json")
        }
        Err(_) => gen::plan(seed),
    };
    let outcome = run::run(&plan, false);
    eprintln!("{}", describe(&outcome));
    if outcome.failed() {
        let (shrunk, small) = run::shrink(&plan, 400);
        eprintln!(
            "minimal plan ({} steps):\n{}",
            shrunk.steps.len(),
            serde_json::to_string_pretty(&shrunk).unwrap()
        );
        eprintln!("its outcome:\n{}", describe(&small));
        panic!("seed {seed} fails");
    }
}
