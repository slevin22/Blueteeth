//! The time reports take (`--stats`, M3b), and looking for why input
//! stuttered.

use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use blueteeth::latency::{ClockSync, LatencyStats, Summary};
use blueteeth::stall::{self, Cause};
use blueteeth::web::Shared;
use blueteeth::wifi_scan::ScanSource;
use log::info;

/// How often `--stats` prints.
pub(crate) const STATS_INTERVAL: Duration = Duration::from_secs(10);

/// How often the nodes' stutters are checked for ending or needing a look
/// into their cause.
const STALL_CHECK: Duration = Duration::from_secs(1);

/// Latencies of one device: Bluetooth → service, and → USB/IP client.
#[derive(Default)]
pub(crate) struct DeviceLatency {
    pub(crate) tunnel: LatencyStats,
    pub(crate) delivered: LatencyStats,
}

/// Microseconds on the host's monotonic clock, since the service started.
#[allow(clippy::cast_possible_truncation)] // u64 µs lasts 584 000 years
pub(crate) fn host_us() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_micros() as u64
}

pub(crate) fn lock_sync(sync: &Mutex<ClockSync>) -> std::sync::MutexGuard<'_, ClockSync> {
    // A panic elsewhere can't leave ClockSync inconsistent; keep going.
    sync.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) fn show_summary(node: &str, dev: u8, what: &str, summary: Option<Summary>) {
    if let Some(s) = summary {
        info!(
            "node {node} dev {dev}: {what}: {} reports, median {} us, p95 {} us, p99 {} us, min {} us, max {} us",
            s.count, s.median, s.p95, s.p99, s.min, s.max
        );
    }
}

/// Finds out, once per stutter of a Wi-Fi node's input, whether this PC's
/// own Wi-Fi was scanning, and logs one line per stutter. Runs for the life
/// of the service, off every node's thread: asking can take a few seconds.
pub(crate) fn watch_stutters(shared: &Shared, source: &dyn ScanSource) {
    loop {
        thread::sleep(STALL_CHECK);
        let due = shared.model().stall_poll(Instant::now());
        for (node, poll) in due {
            let mut report = poll.report;
            if let Some(request) = poll.lookup {
                let result = stall::resolve(source, &request, request.made.elapsed());
                report = shared.model().stall_answer(&node, &request, result);
            }
            if let Some(report) = report {
                info!(
                    "node {node}: input stuttered for {:.1} s ({} stalls, worst hold-up {} ms); cause: {}",
                    report.length.as_secs_f64(),
                    report.stalls,
                    report.worst_us / 1000,
                    match report.cause {
                        Cause::WifiScan => "this PC's Wi-Fi was scanning",
                        Cause::Unknown => "not known",
                    }
                );
            }
        }
    }
}
