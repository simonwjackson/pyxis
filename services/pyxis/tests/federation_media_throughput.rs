//! Throughput of a first sync between two real cores: how fast the mirror copies files and
//! how many bytes the receiving process writes per byte it copies. Ignored by default; run
//! with `cargo test --release --test federation_media_throughput -- --ignored --nocapture`.
//!
//! `PYXIS_THROUGHPUT_FILES` files of `PYXIS_THROUGHPUT_MIB` MiB are measured. They are
//! imported first, so the mirror wants them first; `PYXIS_THROUGHPUT_FILLER` small files
//! imported after them make the library as large as a real one without copying much.
//! `PYXIS_THROUGHPUT_STALE` measured tracks also get an older lossy version, as a fidelity
//! upgrade leaves: the plan then has stale offers, and placement asks for live evidence.
mod federation_support;
mod media_mirror_support;

use std::time::{Duration, Instant};

use federation_support::*;
use media_mirror_support::*;

fn write_bytes(pid: u32) -> u64 {
    let io = std::fs::read_to_string(format!("/proc/{pid}/io")).unwrap();
    io.lines()
        .find_map(|l| l.strip_prefix("write_bytes: "))
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

/// User plus system CPU seconds of a process so far.
fn cpu_seconds(pid: u32) -> f64 {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let fields: Vec<&str> = stat.rsplit_once(") ").unwrap().1.split(' ').collect();
    let ticks: u64 = fields[11].parse::<u64>().unwrap() + fields[12].parse::<u64>().unwrap();
    ticks as f64 / 100.0
}

fn knob(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "measurement, not a check"]
async fn first_sync_throughput() {
    let files = knob("PYXIS_THROUGHPUT_FILES", 8);
    let mib = knob("PYXIS_THROUGHPUT_MIB", 32);
    let filler = knob("PYXIS_THROUGHPUT_FILLER", 0);
    let stale = knob("PYXIS_THROUGHPUT_STALE", 0).min(files);
    let interval = std::env::var("PYXIS_THROUGHPUT_INTERVAL_MS").unwrap_or("2000".into());
    let env = [("PYXIS_FEDERATION_INTERVAL_MS", interval.as_str())];
    let (mut a, mut b) = (Core::with_env("a", &env), Core::with_env("b", &env));
    let names: Vec<String> = (0..files + filler).map(|i| format!("t{i}")).collect();
    let tracks: Vec<&str> = names.iter().map(String::as_str).collect();
    let bodies: Vec<Vec<u8>> = (0..files + filler)
        .map(|i| {
            let len = if i < files { mib << 20 } else { 4096 };
            let mut body = audio(len, i as u8);
            body[..8].copy_from_slice(&(i as u64).to_be_bytes());
            body
        })
        .collect();
    let older: Vec<Vec<u8>> = (0..stale).map(|i| audio(4096, 200 + i as u8)).collect();
    let mut seeds: Vec<Seed> = Vec::new();
    for (t, body) in tracks[..stale].iter().zip(&older) {
        seeds.push(Seed {
            format: "mp3",
            lossless: false,
            ..Seed::own(t, body)
        });
    }
    seeds.extend(
        tracks
            .iter()
            .zip(&bodies)
            .map(|(t, body)| Seed::own(t, body)),
    );
    // Albums of a real size: an album record has a track limit.
    for (i, album) in tracks.chunks(20).enumerate() {
        seed_album(&a, ACCOUNT, &format!("Album {i}"), album, &[]);
    }
    seed_album(&a, ACCOUNT, "", &[], &seeds);
    drop(seeds);
    drop(bodies);
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    println!("PIDS a={} b={}", a.pid(), b.pid());
    let before = write_bytes(b.pid());
    let cpu = (cpu_seconds(a.pid()), cpu_seconds(b.pid()));
    let started = Instant::now();
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    let measured: Vec<&str> = tracks[..files].to_vec();
    let deadline = started + Duration::from_secs(3600);
    loop {
        let held = copies(&b, ACCOUNT).await;
        let done = held
            .iter()
            .filter(|f| measured.iter().any(|t| f["track"] == *t))
            .count();
        if done == files {
            break;
        }
        assert!(Instant::now() < deadline, "copy did not finish");
        // A `media` status read costs a plan; reading it rarely keeps the measurement honest.
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let elapsed = started.elapsed().as_secs_f64();
    let written = write_bytes(b.pid()) - before;
    let cpu = (cpu_seconds(a.pid()) - cpu.0, cpu_seconds(b.pid()) - cpu.1);
    let total = (files * (mib << 20)) as f64;
    println!(
        "THROUGHPUT files={files} mib={mib} filler={filler} stale={stale} seconds={elapsed:.2} \
         mb_per_s={:.2} written={written} write_per_byte={:.3} cpu_a={:.1} cpu_b={:.1}",
        total / elapsed / 1e6,
        written as f64 / total,
        cpu.0,
        cpu.1
    );
    // Idle: nothing left to copy that is measured; what does b keep writing?
    let (idle_w, idle_a, idle_b) = (
        write_bytes(b.pid()),
        cpu_seconds(a.pid()),
        cpu_seconds(b.pid()),
    );
    tokio::time::sleep(Duration::from_secs(20)).await;
    println!(
        "IDLE20S written={} cpu_a={:.1} cpu_b={:.1}",
        write_bytes(b.pid()) - idle_w,
        cpu_seconds(a.pid()) - idle_a,
        cpu_seconds(b.pid()) - idle_b
    );
}
