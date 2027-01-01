//! Local counts of what the preparation barrier does: sheets seen by the build gate, starts it
//! refused, forced decisions, time to unblock, and how builds that started forced or ready ended.
//!
//! The counts stay in one JSON file in the workspace folder (`readiness-stats.json`); nothing is
//! sent anywhere. A write that fails is logged and never blocks a build.

use crate::project::write_atomic;
use crate::readiness::ReadinessState;
use craft_anything_platform::sync::Mutex;
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const STATS_FILE: &str = "readiness-stats.json";
pub const STATS_VERSION: u32 = 1;

/// Sheets seen by the build gate, by state. `forced` counts the blocked sheets whose build was
/// allowed by a person's forced decision.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SheetCounts {
    pub ready: u64,
    pub ready_with_assumptions: u64,
    pub blocked: u64,
    pub forced: u64,
}

/// Builds of one class: started, succeeded, failed. Paused builds count as started only.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildCounts {
    pub started: u64,
    pub succeeded: u64,
    pub failed: u64,
}

/// Time from the first refused start to the next allowed start.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnblockCounts {
    pub times: u64,
    pub total_ms: u64,
    pub last_ms: u64,
}

impl UnblockCounts {
    /// Average seconds to unblock, when a start was unblocked at least once.
    pub fn average_seconds(&self) -> Option<f64> {
        (self.times > 0).then_some(self.total_ms as f64 / self.times as f64 / 1000.0)
    }
}

/// The local barrier counts of one workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BarrierStats {
    pub version: u32,
    pub sheets: SheetCounts,
    /// Starts refused because the sheet was blocked and not forced.
    pub refused_starts: u64,
    /// Forced decisions a person recorded.
    pub forced_decisions: u64,
    /// Builds that started with a passing forced decision.
    pub builds_forced: BuildCounts,
    /// Builds that started with a ready or ready-with-assumptions sheet.
    pub builds_ready: BuildCounts,
    pub unblock: UnblockCounts,
    /// The first refused start since the last allowed start, in Unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_since_ms: Option<u64>,
}

impl Default for BarrierStats {
    fn default() -> Self {
        BarrierStats {
            version: STATS_VERSION,
            sheets: SheetCounts::default(),
            refused_starts: 0,
            forced_decisions: 0,
            builds_forced: BuildCounts::default(),
            builds_ready: BuildCounts::default(),
            unblock: UnblockCounts::default(),
            blocked_since_ms: None,
        }
    }
}

/// One read-modify-write at a time, so two runs can't lose each other's count.
static STATS_LOCK: Mutex<()> = Mutex::new(());

/// The workspace's barrier counts (empty when no start was seen yet).
pub fn load(root: &Path) -> BarrierStats {
    let _held = STATS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    load_unlocked(root)
}

fn load_unlocked(root: &Path) -> BarrierStats {
    std::fs::read(root.join(STATS_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice::<BarrierStats>(&b).ok())
        .map(|mut s| {
            s.version = STATS_VERSION;
            s
        })
        .unwrap_or_default()
}

fn save(root: &Path, stats: &BarrierStats) {
    let path = root.join(STATS_FILE);
    let text = match serde_json::to_string_pretty(stats) {
        Ok(mut t) => {
            t.push('\n');
            t
        }
        Err(e) => {
            log::warn!("Couldn't write the readiness counts: {e}");
            return;
        }
    };
    if let Err(e) = write_atomic(&path, text.as_bytes()) {
        log::warn!("Couldn't save the readiness counts ({}): {}", path.display(), e.message);
    }
}

fn update(root: &Path, f: impl FnOnce(&mut BarrierStats)) {
    let _held = STATS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut stats = load_unlocked(root);
    f(&mut stats);
    save(root, &stats);
}

/// Count one check of the build gate: the sheet's state, whether a forced decision opened it, and
/// whether the start was allowed. A refused start opens an unblock wait; the next allowed start
/// closes it.
pub fn record_gate(root: &Path, state: ReadinessState, forced: bool, allowed: bool) {
    let now = crate::inbox::now_ms();
    update(root, |s| {
        match state {
            ReadinessState::Ready => s.sheets.ready = s.sheets.ready.saturating_add(1),
            ReadinessState::ReadyWithAssumptions => s.sheets.ready_with_assumptions = s.sheets.ready_with_assumptions.saturating_add(1),
            ReadinessState::Blocked => s.sheets.blocked = s.sheets.blocked.saturating_add(1),
        }
        if forced {
            s.sheets.forced = s.sheets.forced.saturating_add(1);
        }
        if allowed {
            if let Some(since) = s.blocked_since_ms.take() {
                let waited = now.saturating_sub(since);
                s.unblock.times = s.unblock.times.saturating_add(1);
                s.unblock.total_ms = s.unblock.total_ms.saturating_add(waited);
                s.unblock.last_ms = waited;
            }
        } else {
            s.refused_starts = s.refused_starts.saturating_add(1);
            s.blocked_since_ms.get_or_insert(now);
        }
    });
}

/// Count a forced decision a person recorded.
pub fn record_force(root: &Path) {
    update(root, |s| s.forced_decisions = s.forced_decisions.saturating_add(1));
}

/// Count a build that starts, by whether a forced decision opened its gate.
pub fn record_build_start(root: &Path, forced: bool) {
    update(root, |s| {
        let class = if forced { &mut s.builds_forced } else { &mut s.builds_ready };
        class.started = class.started.saturating_add(1);
    });
}

/// Count how a build ended. A paused build is not a success or a failure.
pub fn record_build_end(root: &Path, forced: bool, ok: bool, paused: bool) {
    if paused {
        return;
    }
    update(root, |s| {
        let class = if forced { &mut s.builds_forced } else { &mut s.builds_ready };
        if ok {
            class.succeeded = class.succeeded.saturating_add(1);
        } else {
            class.failed = class.failed.saturating_add(1);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_refused_forced_and_ready_builds_locally() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(load(root), BarrierStats::default(), "no start yet");
        assert!(!root.join(STATS_FILE).exists(), "reading writes nothing");

        // Two refused starts, then a person's forced decision opens the gate.
        record_gate(root, ReadinessState::Blocked, false, false);
        record_gate(root, ReadinessState::Blocked, false, false);
        let refused = load(root);
        assert_eq!(refused.sheets.blocked, 2);
        assert_eq!(refused.refused_starts, 2);
        assert_eq!(refused.unblock.times, 0);
        assert!(refused.blocked_since_ms.is_some(), "the wait is open");

        record_force(root);
        record_gate(root, ReadinessState::Blocked, true, true);
        record_build_start(root, true);
        record_build_end(root, true, true, false);

        // A ready sheet and a ready-with-assumptions sheet start builds; one fails, one is paused.
        record_gate(root, ReadinessState::Ready, false, true);
        record_build_start(root, false);
        record_build_end(root, false, false, false);
        record_gate(root, ReadinessState::ReadyWithAssumptions, false, true);
        record_build_start(root, false);
        record_build_end(root, false, false, true);

        let s = load(root);
        assert_eq!(s.version, STATS_VERSION);
        assert_eq!(s.sheets, SheetCounts { ready: 1, ready_with_assumptions: 1, blocked: 3, forced: 1 });
        assert_eq!(s.refused_starts, 2);
        assert_eq!(s.forced_decisions, 1);
        assert_eq!(s.builds_forced, BuildCounts { started: 1, succeeded: 1, failed: 0 });
        assert_eq!(s.builds_ready, BuildCounts { started: 2, succeeded: 0, failed: 1 }, "a paused build is not a failure");
        assert_eq!(s.unblock.times, 1);
        assert!(s.unblock.last_ms <= s.unblock.total_ms);
        assert!(s.unblock.average_seconds().is_some());
        assert_eq!(s.blocked_since_ms, None, "the wait was closed");
        assert!(root.join(STATS_FILE).is_file());
        // The counts survive a reload from the file.
        let saved: BarrierStats = serde_json::from_slice(&std::fs::read(root.join(STATS_FILE)).unwrap()).unwrap();
        assert_eq!(saved, s);
    }

    #[test]
    fn a_failing_write_does_not_stop_the_caller() {
        let dir = tempfile::tempdir().unwrap();
        // A folder in the stats file's place makes the write fail; the calls still return.
        std::fs::create_dir(dir.path().join(STATS_FILE)).unwrap();
        record_gate(dir.path(), ReadinessState::Blocked, false, false);
        record_force(dir.path());
        record_build_start(dir.path(), true);
        record_build_end(dir.path(), true, true, false);
        assert_eq!(load(dir.path()).refused_starts, 0, "nothing was saved, and nothing panicked");
    }
}
