//! Running one plan to its verdict, and shrinking a failing plan.

use std::collections::BTreeMap;
use std::time::Instant;

use serde::Serialize;

use super::gen::Plan;
use super::oracle::Violation;
use super::world::World;

#[derive(Clone, Debug, Default, Serialize)]
pub(crate) struct Outcome {
    pub seed: u64,
    pub generator: String,
    pub cores: u8,
    pub steps: usize,
    pub violations: Vec<Violation>,
    /// Documented weaker outcomes accepted, by limit.
    pub limits: BTreeMap<String, u64>,
    /// Checks performed, by name.
    pub checked: BTreeMap<String, u64>,
    /// Steps run, by kind (operations, scheduling, faults).
    pub kinds: BTreeMap<String, u64>,
    /// Frames and faults on the wire.
    pub wire: BTreeMap<String, u64>,
    pub setup_error: Option<String>,
    /// blake3 of the per-step state fingerprints: equal for one plan on every run.
    pub trace: String,
    pub millis: u128,
    pub notes: Vec<String>,
}

impl Outcome {
    pub(crate) fn failed(&self) -> bool {
        !self.violations.is_empty() || self.setup_error.is_some()
    }

    /// The first failed check, for shrinking to the same failure.
    pub(crate) fn first_check(&self) -> Option<&'static str> {
        self.violations.first().map(|v| v.check)
    }
}

/// Run one plan in its own current-thread runtime. `stop_early` ends at the first
/// violation (shrinking); otherwise every step and the convergence checks run.
pub(crate) fn run(plan: &Plan, stop_early: bool) -> Outcome {
    let started = Instant::now();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(4)
        .build()
        .expect("runtime");
    let mut outcome = runtime.block_on(drive(plan, stop_early));
    runtime.shutdown_background();
    outcome.millis = started.elapsed().as_millis();
    outcome
}

async fn drive(plan: &Plan, stop_early: bool) -> Outcome {
    let mut outcome = Outcome {
        seed: plan.seed,
        generator: plan.generator.clone(),
        cores: plan.cores,
        ..Outcome::default()
    };
    let mut world = World::new(plan.seed, plan.cores);
    let wire = super::oracle::watch(world.oracle.wire.clone());
    world.net.set_watch(wire);
    if let Err(error) = world.setup().await {
        outcome.setup_error = Some(error);
        return outcome;
    }
    world.refresh_wire();
    let mut trace = blake3::Hasher::new();
    for (index, step) in plan.steps.iter().enumerate() {
        world.step = index + 1;
        world.clock.advance(1_000);
        world.run_step(step).await;
        world.check_safety().await;
        *outcome.kinds.entry(step.kind().to_string()).or_default() += 1;
        trace.update(world.trace_point().as_bytes());
        outcome.steps = index + 1;
        if stop_early && !world.oracle.violations.is_empty() {
            break;
        }
    }
    if !(stop_early && !world.oracle.violations.is_empty()) {
        world.step = plan.steps.len() + 1;
        world.heal().await;
        world.check_convergence().await;
        trace.update(world.trace_point().as_bytes());
    }
    outcome.trace = trace.finalize().to_hex()[..16].to_string();
    finish(&mut outcome, world);
    outcome
}

fn finish(outcome: &mut Outcome, world: World) {
    outcome.violations = world.oracle.violations.clone();
    outcome.limits = world
        .oracle
        .limits
        .iter()
        .map(|(k, v)| (k.to_string(), *v))
        .collect();
    let stale = world.oracle.wire.lock().expect("wire").stale_sends;
    if stale > 0 {
        outcome
            .limits
            .insert("B.staleSenderServedRemovedPeer".into(), stale);
    }
    outcome.checked = world
        .oracle
        .checked
        .iter()
        .map(|(k, v)| (k.to_string(), *v))
        .collect();
    world.net.counters(|c| {
        for (name, n) in [
            ("units", c.units),
            ("cut", c.cut),
            ("dropped", c.dropped),
            ("duplicated", c.duplicated),
            ("swapped", c.swapped),
            ("corrupted", c.corrupted),
            ("refusedDials", c.refused_dials),
        ] {
            outcome.wire.insert(name.into(), n);
        }
    });
    let writes: i64 = world
        .cores
        .iter()
        .map(|c| c.ambient.writes.load(std::sync::atomic::Ordering::Relaxed))
        .sum();
    outcome.wire.insert("durableWrites".into(), writes as u64);
    outcome.notes = world.notes.clone();
}

impl World {
    /// What a replay must reproduce after each step: who is up, records and conflicts held.
    pub(super) fn trace_point(&self) -> String {
        let mut out = String::new();
        for core in &self.cores {
            let held = core
                .observe(|_, e| {
                    e.read(|s| {
                        s.bindings
                            .iter()
                            .map(|b| format!("{}:{}", b.log.len(), b.roster.members().len()))
                            .collect::<Vec<_>>()
                            .join("/")
                    })
                })
                .unwrap_or_else(|| "down".into());
            out.push_str(&held);
            out.push('|');
        }
        out.push_str(&self.oracle.violations.len().to_string());
        out
    }
}

/// Shrink a failing plan to a minimal one that fails the same check: delete chunks of
/// steps, from halves down to single steps, keeping every deletion that still fails.
pub(crate) fn shrink(plan: &Plan, budget: usize) -> (Plan, Outcome) {
    let first = run(plan, true);
    let Some(check) = first.first_check() else {
        return (plan.clone(), first);
    };
    let mut best = plan.clone();
    let mut best_outcome = first;
    let mut tries = 0;
    let mut chunk = best.steps.len().div_ceil(2).max(1);
    while chunk >= 1 && tries < budget {
        let mut start = 0;
        let mut progressed = false;
        while start < best.steps.len() && tries < budget {
            let mut candidate = best.clone();
            let end = (start + chunk).min(candidate.steps.len());
            candidate.steps.drain(start..end);
            tries += 1;
            let outcome = run(&candidate, true);
            if outcome.first_check() == Some(check) {
                best = candidate;
                best_outcome = outcome;
                progressed = true;
            } else {
                start += chunk;
            }
        }
        if !progressed {
            if chunk == 1 {
                break;
            }
            chunk = chunk.div_ceil(2);
        }
    }
    (best, best_outcome)
}
