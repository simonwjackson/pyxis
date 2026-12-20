# Pyxis development tasks.
# Everything assumes the direnv-loaded flake shell, not globally installed binaries.

default:
    @just --list

# The single gate. Every implementation unit must leave this passing.
verify: fmt-check lint lint-shell test-rust contract-check typecheck lint-ts test-ts

# Regenerate the TypeScript types and JSON Schema from the Rust contract.
contracts:
    services/pyxis/generate-contracts.sh

# Fail when committed contract artifacts have drifted from the Rust source.
contract-check:
    services/pyxis/generate-contracts.sh --check

# Format owned Rust and TypeScript sources in place. Generated contracts are excluded.
format:
    cargo fmt --all
    biome check --write .

fmt-check:
    cargo fmt --all -- --check

lint:
    cargo clippy --all-targets --all-features -- -D warnings

lint-shell:
    shellcheck tools/dev tools/link-proseql tools/test-pandora-fixtures tools/verify-api-example tools/verify-api-example-local tools/federation-matrix/run tools/federation-matrix/trial tools/federation-matrix/relay

test-rust:
    cargo test --all

# The @proseql browser packages come from Nix rather than the lockfile, and `bun install`
# removes them. Every recipe that resolves TypeScript imports relinks them first.
link-proseql:
    tools/link-proseql

typecheck: link-proseql
    bun run typecheck

lint-ts:
    biome check .

test-ts: link-proseql
    bun run test

# Select related app tests; paths are relative to clients/app. Not a full gate.
test-app-related +FILES: link-proseql
    bun run --cwd clients/app vitest related --run --passWithNoTests=false {{FILES}}

test-pandora-fixtures:
    tools/test-pandora-fixtures

# Start the core with the YouTube Music plugin.
dev:
    tools/dev

# Run only the core service from source.
dev-core *ARGS:
    cargo run --bin pyxis -- {{ARGS}}

build:
    cargo build --release

# Regenerate the deterministic Bun dependency closure after bun.lock changes.
nix-lock:
    bun2nix --lock-file bun.lock --output-file bun.nix

# Repoint the proseql input at GitHub main. Push proseql first; builders fetch from GitHub.
proseql-pin:
    #!/usr/bin/env bash
    set -euo pipefail
    rev=$(git ls-remote https://github.com/simonwjackson/proseql.git refs/heads/main | cut -f1)
    sed -i -E "s|(github:simonwjackson/proseql/)[0-9a-f]{40}|\1$rev|" flake.nix
    nix flake update proseql
    # The dev shell links the new proseql crates; resolve them into Cargo.lock now, because
    # the Nix build runs cargo --offline against the committed lock.
    nix develop --command cargo metadata --format-version 1 > /dev/null
    nix develop --command cargo metadata --format-version 1 --locked > /dev/null
    echo "proseql pinned to $rev; commit flake.nix, flake.lock and Cargo.lock together"

# Real-process federation matrix: three cores in their own network namespaces, two accounts,
# each core absent in turn, kill -9 scenarios, clients (Linux with unprivileged user
# namespaces; aka). LEGACY is a 484fac2 checkout with `bun install` done, or empty to skip.
federation-matrix out="target/federation-matrix/evidence.json" legacy="":
    cargo build --release --bin pyxis
    rm -rf target/federation-matrix/lab
    tools/federation-matrix/run target/release/pyxis target/federation-matrix/lab {{out}} {{ if legacy == "" { "" } else { "--legacy-root " + legacy } }}

# One pairing and sync pass in the default n0 relay mode, no direct path (needs internet).
federation-relay out="target/federation-matrix/relay.json":
    cargo build --release --bin pyxis
    rm -rf target/federation-matrix/relay
    tools/federation-matrix/relay target/release/pyxis target/federation-matrix/relay {{out}}

# Migration and rollback trials on reflinked copies of a real v2 snapshot (never modified).
federation-trial snapshot deployed work out:
    cargo build --release --bin pyxis
    tools/federation-matrix/trial {{snapshot}} {{deployed}} target/release/pyxis {{work}} {{out}}

# The minimal reproducer of each partition limit (docs/architecture/federation-authority.md).
federation-limits:
    cargo test --release -p pyxis --test federation_sessions -- --exact a_takeover_from_an_unreachable_host_waits_while_both_cores_keep_working
    cargo test --release -p pyxis --test federation_revocation -- --exact a_stale_member_keeps_a_removed_peers_write_that_the_remover_rejects an_admission_by_a_removed_member_is_never_accepted a_write_on_a_destroyed_disk_is_lost_and_readiness_said_so
    cargo test --release -p pyxis --test federation_sync -- --exact a_conflicting_listen_is_listed_on_both_cores_and_counted_once
    cargo test --release -p pyxis --lib -- one_speaker_has_one_host_core_and_two_are_listed_not_settled_silently
    cargo test --release -p pyxis --test federation_devices -- --exact two_partitioned_survivors_both_continue_a_device_and_list_it
    cargo test --release -p pyxis --test federation_media_revocation -- --exact a_holder_that_has_not_heard_a_removal_still_serves_the_removed_peer a_removed_peer_gets_no_bytes_on_a_live_or_a_fresh_connection an_origin_is_not_ready_while_its_only_other_copy_is_released_or_partial
    cargo test --release -p pyxis --test federation_media -- --exact only_permitted_files_are_announced_and_readiness_counts_what_no_peer_holds
# Federation fault campaign (D97): seeds FROM..FROM+COUNT-1 on JOBS threads, each a
# deterministic simulation of real cores. Writes a JSON report with coverage per step kind,
# limits and checks. A failing seed is shrunk and its minimal plan is in the report.
# The fixed regression seeds run in `test-rust` (federation::simulation::regression_seeds).
fedsim from="0" count="10000" jobs="6" report="fedsim-report.json":
    PYXIS_FEDSIM_FROM={{from}} PYXIS_FEDSIM_COUNT={{count}} PYXIS_FEDSIM_JOBS={{jobs}} PYXIS_FEDSIM_REPORT={{justfile_directory()}}/{{report}} cargo test --release -p pyxis --lib federation::simulation::campaign -- --ignored --nocapture

# Replay one campaign seed and shrink it when it fails; the generator version must match.
fedsim-replay seed generator="pyxis-fedsim-gen-2":
    PYXIS_FEDSIM_SEED={{seed}} PYXIS_FEDSIM_GENERATOR={{generator}} PYXIS_FEDSIM_DEBUG=1 cargo test --release -p pyxis --lib federation::simulation::replay -- --ignored --nocapture
