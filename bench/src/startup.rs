//! Startup measurement, shared by every pair. Timed in-process with
//! `Instant` so no shell forks are counted.
//!
//! Our binary and the floor (`/bin/true`, the smallest program) are run
//! the same way and timed to the same event: spawned with standard output
//! as a pipe, read to its end, and waited for. The runs alternate, floor
//! and ours in one round and ours and floor in the next, so whatever the
//! machine is doing falls on both alike, and the first rounds are thrown
//! away as warm-up. `bench/run.sh` pins this process to one core
//! (`taskset`), which its children inherit: left to the scheduler, each
//! child may be put on a core that was asleep, and waking it costs more
//! than everything being measured.
//!
//! Before 1.1.3 the two were separate commands (`startup`, then
//! `spawn-baseline`), 25 runs each, some ten milliseconds apart, unpinned,
//! and timed to different events: ours to its first byte of output, the
//! floor to its exit. When the scheduler began spreading the children
//! over sleeping cores between the two, the floor read five times its
//! usual figure and the difference came out negative (-0.685 ms in the
//! first 1.1.3 run: ours 0.783, floor 1.468).

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::Instant;

/// Rounds run and discarded before the measured ones: the binaries and
/// the input reach the page cache and the core its working frequency.
const WARM_UP_ROUNDS: usize = 30;

/// Measured rounds, each one run of the floor and one of ours.
const MEASURED_ROUNDS: usize = 400;

/// One run: milliseconds from before the spawn to the first byte of
/// standard output (when there was one) and to the process reaped.
struct Run {
    first_byte_ms: Option<f64>,
    exit_ms: f64,
}

/// Prints `above ours floor first_byte floor_low floor_high`, all in
/// milliseconds: what our conversion of `input` adds above the floor (the
/// difference of the two medians), the median of our spawn-to-exit, the
/// median of the floor's, the median of our spawn-to-first-byte (recorded,
/// not judged), and the floor's 10th and 90th percentiles (far apart when
/// the machine was disturbed).
pub fn measure_startup(binary: &str, input: &str, floor_binary: &str) -> Result<(), String> {
    let ours_arguments = ["-q", "convert", input, "--to", "json"];
    let mut ours_ms: Vec<f64> = Vec::with_capacity(MEASURED_ROUNDS);
    let mut floor_ms: Vec<f64> = Vec::with_capacity(MEASURED_ROUNDS);
    let mut first_byte_ms: Vec<f64> = Vec::with_capacity(MEASURED_ROUNDS);
    for round in 0..WARM_UP_ROUNDS + MEASURED_ROUNDS {
        let floor_first = round % 2 == 0;
        let mut floor = None;
        if floor_first {
            floor = Some(run(floor_binary, &[])?);
        }
        let ours = run(binary, &ours_arguments)?;
        let floor = match floor {
            Some(floor) => floor,
            None => run(floor_binary, &[])?,
        };
        if round < WARM_UP_ROUNDS {
            continue;
        }
        let first_byte = ours
            .first_byte_ms
            .ok_or_else(|| format!("{binary} wrote nothing for {input}"))?;
        ours_ms.push(ours.exit_ms);
        floor_ms.push(floor.exit_ms);
        first_byte_ms.push(first_byte);
    }
    ours_ms.sort_by(|left, right| left.total_cmp(right));
    floor_ms.sort_by(|left, right| left.total_cmp(right));
    first_byte_ms.sort_by(|left, right| left.total_cmp(right));
    let ours = quantile(&ours_ms, 50);
    let floor = quantile(&floor_ms, 50);
    println!(
        "{:.3} {ours:.3} {floor:.3} {:.3} {:.3} {:.3}",
        ours - floor,
        quantile(&first_byte_ms, 50),
        quantile(&floor_ms, 10),
        quantile(&floor_ms, 90),
    );
    Ok(())
}

/// Spawns `binary`, reads its standard output to the end, and waits for
/// it: the same steps for our binary and for the floor.
fn run(binary: &str, arguments: &[&str]) -> Result<Run, String> {
    let started = Instant::now();
    let mut child = Command::new(binary)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("{binary}: {error}"))?;
    let mut stdout = child.stdout.take().ok_or("no stdout")?;
    let mut first_byte = [0u8; 1];
    let read = stdout
        .read(&mut first_byte)
        .map_err(|error| error.to_string())?;
    let first_byte_ms = (read == 1).then(|| started.elapsed().as_secs_f64() * 1000.0);
    let mut rest = Vec::new();
    stdout
        .read_to_end(&mut rest)
        .map_err(|error| error.to_string())?;
    drop(stdout);
    child.wait().map_err(|error| error.to_string())?;
    let exit_ms = started.elapsed().as_secs_f64() * 1000.0;
    Ok(Run {
        first_byte_ms,
        exit_ms,
    })
}

/// The sample `percent` of the way through sorted `samples`.
fn quantile(samples: &[f64], percent: usize) -> f64 {
    samples[(samples.len() - 1) * percent / 100]
}
