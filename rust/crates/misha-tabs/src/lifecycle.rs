use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

/// Number of MRU resident tabs (active + two most recent ordinary tabs) kept out of automatic discard.
pub const PROTECTED_RESIDENT_TAB_COUNT: i32 = 3;

/// Consecutive suspend failures required before falling back to low-memory target or discard.
pub const SUSPEND_FAILURE_FALLBACK_THRESHOLD: u32 = 3;

/// Nanoseconds in one second.
pub const NANOS_PER_SECOND: i64 = 1_000_000_000;

/// Nanoseconds in one minute.
pub const NANOS_PER_MINUTE: i64 = 60 * NANOS_PER_SECOND;

const MAXIMUM_STACK_ALLOCATED_SNAPSHOTS: usize = 256;
const STANDARD_PRESSURE_DISCARD_DELAY_NS: i128 = 2 * NANOS_PER_MINUTE as i128;
const STANDARD_DISCARD_DELAY_NS: i128 = 15 * NANOS_PER_MINUTE as i128;
const STANDARD_PRESSURE_STALLED_WORK_DISCARD_DELAY_NS: i128 = 5 * NANOS_PER_MINUTE as i128;
const STANDARD_STALLED_WORK_DISCARD_DELAY_NS: i128 = 30 * NANOS_PER_MINUTE as i128;
const ULTRA_SUSPEND_DELAY_NS: i128 = 5 * NANOS_PER_SECOND as i128;
const RESIDENT_BUDGET_DISCARD_DELAY_NS: i128 = 5 * NANOS_PER_SECOND as i128;
const FAILED_SUSPEND_URGENT_DISCARD_DELAY_NS: i128 = 15 * NANOS_PER_SECOND as i128;
const FAILED_SUSPEND_DISCARD_DELAY_NS: i128 = 30 * NANOS_PER_SECOND as i128;
const PRESSURE_DISCARD_DELAY_NS: i128 = 15 * NANOS_PER_SECOND as i128;
const SMALL_MACHINE_DISCARD_DELAY_NS: i128 = 30 * NANOS_PER_SECOND as i128;
const UNCONDITIONAL_DISCARD_DELAY_NS: i128 = 2 * NANOS_PER_MINUTE as i128;
const STALLED_LOAD_DISCARD_DELAY_NS: i128 = 2 * NANOS_PER_MINUTE as i128;
const MEMORY_PRESSURE_THRESHOLD_PERCENT: u32 = 75;
const FOUR_GIBIBYTES: u64 = 4 * 1024 * 1024 * 1024;
const EIGHT_GIBIBYTES: u64 = 8 * 1024 * 1024 * 1024;

/// Tab resource-saving policy mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TabLifecycleMode {
    Off,
    Standard,
    Ultra,
}

/// Lifecycle action emitted by a sweep.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TabLifecycleAction {
    Suspend,
    Discard,
}

/// Immutable point-in-time snapshot of a tab's lifecycle-relevant state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabLifecycleSnapshot {
    pub id: i32,
    /// UTC timestamp (nanoseconds since Unix epoch) when the tab was last active.
    /// `None` represents an unset/invalid/non-UTC timestamp.
    pub last_active_utc_ns: Option<i64>,
    pub is_active: bool,
    pub is_closed: bool,
    pub is_loading: bool,
    pub is_initializing: bool,
    pub is_audible: bool,
    pub has_active_download: bool,
    pub has_core: bool,
    pub is_suspended: bool,
    pub keep_awake: bool,
    pub protected_resident_rank: i32,
    pub is_visible_in_pane: bool,
}

impl Default for TabLifecycleSnapshot {
    fn default() -> Self {
        Self {
            id: 0,
            last_active_utc_ns: None,
            is_active: false,
            is_closed: false,
            is_loading: false,
            is_initializing: false,
            is_audible: false,
            has_active_download: false,
            has_core: false,
            is_suspended: false,
            keep_awake: false,
            protected_resident_rank: -1,
            is_visible_in_pane: false,
        }
    }
}

/// Planned lifecycle action for a specific tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TabLifecycleDecision {
    pub id: i32,
    pub action: TabLifecycleAction,
}

#[derive(Debug, Clone, Copy)]
struct PlannedDecision {
    id: i32,
    action: TabLifecycleAction,
    last_active_utc_ns: i64,
    snapshot_index: usize,
}

impl PlannedDecision {
    const EMPTY: Self = Self {
        id: 0,
        action: TabLifecycleAction::Suspend,
        last_active_utc_ns: 0,
        snapshot_index: 0,
    };
}

/// Resolves the active [`TabLifecycleMode`] from user settings (`Ultra` takes precedence).
#[must_use]
pub const fn resolve_mode(
    memory_saver_enabled: bool,
    ultra_light_enabled: bool,
) -> TabLifecycleMode {
    if ultra_light_enabled {
        TabLifecycleMode::Ultra
    } else if memory_saver_enabled {
        TabLifecycleMode::Standard
    } else {
        TabLifecycleMode::Off
    }
}

/// Returns whether a background tab should use the low-memory target instead of normal target.
#[must_use]
pub const fn should_use_low_memory_target(
    mode: TabLifecycleMode,
    is_foreground: bool,
    requires_background_execution: bool,
    consecutive_suspend_failures: u32,
) -> bool {
    if is_foreground || matches!(mode, TabLifecycleMode::Off) {
        return false;
    }

    matches!(mode, TabLifecycleMode::Standard)
        || (matches!(mode, TabLifecycleMode::Ultra)
            && (requires_background_execution
                || consecutive_suspend_failures >= SUSPEND_FAILURE_FALLBACK_THRESHOLD))
}

/// Computes the Ultra-mode resident core budget based on physical RAM and logical CPU count.
#[must_use]
pub const fn resolve_ultra_resident_core_budget(
    total_physical_bytes: u64,
    logical_processor_count: u32,
) -> usize {
    if is_known_small_machine(total_physical_bytes, logical_processor_count) {
        return 1;
    }

    if (total_physical_bytes > 0 && total_physical_bytes <= EIGHT_GIBIBYTES)
        || (logical_processor_count > 0 && logical_processor_count <= 4)
    {
        return 2;
    }

    3
}

/// Returns `true` if the snapshot holds one of the protected MRU resident ranks (`0..3`).
#[must_use]
pub const fn is_protected_resident(snapshot: &TabLifecycleSnapshot) -> bool {
    snapshot.protected_resident_rank >= 0
        && snapshot.protected_resident_rank < PROTECTED_RESIDENT_TAB_COUNT
}

/// Determines whether a tab should be discarded after repeated suspension failures.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn should_discard_after_failed_suspend(
    snapshot: &TabLifecycleSnapshot,
    mode: TabLifecycleMode,
    now_utc_ns: i64,
    memory_load_percent: u32,
    memory_snapshot_is_valid: bool,
    total_physical_bytes: u64,
    logical_processor_count: u32,
    resident_core_count: usize,
    consecutive_failures: u32,
) -> bool {
    if mode != TabLifecycleMode::Ultra
        || consecutive_failures < SUSPEND_FAILURE_FALLBACK_THRESHOLD
        || snapshot.is_suspended
        || is_protected_resident(snapshot)
        || !is_eligible(snapshot, now_utc_ns)
    {
        return false;
    }

    let Some(inactive_for) = inactive_duration_ns(snapshot, now_utc_ns) else {
        return false;
    };

    let under_memory_pressure =
        is_under_memory_pressure(memory_load_percent, memory_snapshot_is_valid);
    let small_machine = is_known_small_machine(total_physical_bytes, logical_processor_count);
    let over_resident_budget = resident_core_count
        > resolve_ultra_resident_core_budget(total_physical_bytes, logical_processor_count);
    let delay = if under_memory_pressure || small_machine || over_resident_budget {
        FAILED_SUSPEND_URGENT_DISCARD_DELAY_NS
    } else {
        FAILED_SUSPEND_DISCARD_DELAY_NS
    };
    inactive_for >= delay
}

/// Plans up to `max_actions` ordered lifecycle decisions for the given tab snapshots.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn plan_sweep(
    snapshots: &[TabLifecycleSnapshot],
    mode: TabLifecycleMode,
    now_utc_ns: i64,
    memory_load_percent: u32,
    memory_snapshot_is_valid: bool,
    total_physical_bytes: u64,
    logical_processor_count: u32,
    max_actions: usize,
) -> Vec<TabLifecycleDecision> {
    let mut decisions = Vec::new();
    plan_sweep_into(
        snapshots,
        mode,
        now_utc_ns,
        memory_load_percent,
        memory_snapshot_is_valid,
        total_physical_bytes,
        logical_processor_count,
        max_actions,
        &mut decisions,
    );
    decisions
}

/// Plans up to `max_actions` ordered lifecycle decisions into a caller-owned buffer.
///
/// Reuses stack storage for up to 256 snapshots and decisions, avoiding heap allocations
/// when `out` already has sufficient capacity.
#[allow(clippy::too_many_arguments)]
pub fn plan_sweep_into(
    snapshots: &[TabLifecycleSnapshot],
    mode: TabLifecycleMode,
    now_utc_ns: i64,
    memory_load_percent: u32,
    memory_snapshot_is_valid: bool,
    total_physical_bytes: u64,
    logical_processor_count: u32,
    max_actions: usize,
    out: &mut Vec<TabLifecycleDecision>,
) {
    out.clear();
    if max_actions == 0
        || !matches!(mode, TabLifecycleMode::Standard | TabLifecycleMode::Ultra)
        || snapshots.is_empty()
    {
        return;
    }

    let mut stack_discards = [false; MAXIMUM_STACK_ALLOCATED_SNAPSHOTS];
    let mut heap_discards = Vec::new();
    let discard_for_resident_budget: &mut [bool] =
        if snapshots.len() <= MAXIMUM_STACK_ALLOCATED_SNAPSHOTS {
            &mut stack_discards[..snapshots.len()]
        } else {
            heap_discards.resize(snapshots.len(), false);
            &mut heap_discards
        };

    mark_resident_budget_discards(
        snapshots,
        mode,
        now_utc_ns,
        total_physical_bytes,
        logical_processor_count,
        discard_for_resident_budget,
    );

    let decision_capacity = max_actions.min(snapshots.len());
    let mut stack_planned = [PlannedDecision::EMPTY; MAXIMUM_STACK_ALLOCATED_SNAPSHOTS];
    let mut heap_planned = Vec::new();
    let planned_decisions: &mut [PlannedDecision] =
        if decision_capacity <= MAXIMUM_STACK_ALLOCATED_SNAPSHOTS {
            &mut stack_planned[..decision_capacity]
        } else {
            heap_planned.resize(decision_capacity, PlannedDecision::EMPTY);
            &mut heap_planned
        };

    let under_memory_pressure =
        is_under_memory_pressure(memory_load_percent, memory_snapshot_is_valid);
    let small_machine = is_known_small_machine(total_physical_bytes, logical_processor_count);
    let mut planned_count = 0usize;

    for (index, snapshot) in snapshots.iter().enumerate() {
        let Some(action) = decide_action(
            snapshot,
            mode,
            now_utc_ns,
            under_memory_pressure,
            small_machine,
            discard_for_resident_budget[index],
        ) else {
            continue;
        };
        let Some(last_active_utc_ns) = snapshot.last_active_utc_ns else {
            continue;
        };

        insert_planned_decision(
            planned_decisions,
            &mut planned_count,
            PlannedDecision {
                id: snapshot.id,
                action,
                last_active_utc_ns,
                snapshot_index: index,
            },
        );
    }

    if planned_count == 0 {
        return;
    }

    out.reserve(planned_count);
    for planned in &planned_decisions[..planned_count] {
        out.push(TabLifecycleDecision {
            id: planned.id,
            action: planned.action,
        });
    }
}

const fn is_under_memory_pressure(
    memory_load_percent: u32,
    memory_snapshot_is_valid: bool,
) -> bool {
    memory_snapshot_is_valid
        && memory_load_percent <= 100
        && memory_load_percent >= MEMORY_PRESSURE_THRESHOLD_PERCENT
}

const fn is_known_small_machine(total_physical_bytes: u64, logical_processor_count: u32) -> bool {
    (total_physical_bytes > 0 && total_physical_bytes <= FOUR_GIBIBYTES)
        || (logical_processor_count > 0 && logical_processor_count <= 2)
}

fn mark_resident_budget_discards(
    snapshots: &[TabLifecycleSnapshot],
    mode: TabLifecycleMode,
    now_utc_ns: i64,
    total_physical_bytes: u64,
    logical_processor_count: u32,
    discard_for_resident_budget: &mut [bool],
) {
    if mode != TabLifecycleMode::Ultra {
        return;
    }

    let mut resident_core_count = 0usize;
    let mut visible_pane_count = 0usize;
    for snapshot in snapshots {
        if snapshot.is_closed {
            continue;
        }
        if snapshot.has_core {
            resident_core_count += 1;
        }
        if snapshot.is_active || snapshot.is_visible_in_pane {
            visible_pane_count += 1;
        }
    }

    let resident_core_budget =
        resolve_ultra_resident_core_budget(total_physical_bytes, logical_processor_count)
            .max(visible_pane_count);
    let excess_resident_cores = resident_core_count.saturating_sub(resident_core_budget);
    if excess_resident_cores == 0 {
        return;
    }

    let mut stack_eligible = [0usize; MAXIMUM_STACK_ALLOCATED_SNAPSHOTS];
    let mut heap_eligible = Vec::new();
    let eligible_indexes: &mut [usize] = if snapshots.len() <= MAXIMUM_STACK_ALLOCATED_SNAPSHOTS {
        &mut stack_eligible[..snapshots.len()]
    } else {
        heap_eligible.resize(snapshots.len(), 0);
        &mut heap_eligible
    };

    let mut eligible_count = 0usize;
    for (index, snapshot) in snapshots.iter().enumerate() {
        if !is_eligible_for_resident_budget_discard(snapshot, now_utc_ns) {
            continue;
        }

        let mut insertion_index = eligible_count;
        while insertion_index > 0
            && is_snapshot_older(snapshots, index, eligible_indexes[insertion_index - 1])
        {
            eligible_indexes[insertion_index] = eligible_indexes[insertion_index - 1];
            insertion_index -= 1;
        }
        eligible_indexes[insertion_index] = index;
        eligible_count += 1;
    }

    let discard_count = excess_resident_cores.min(eligible_count);
    for &index in &eligible_indexes[..discard_count] {
        discard_for_resident_budget[index] = true;
    }
}

fn is_snapshot_older(
    snapshots: &[TabLifecycleSnapshot],
    candidate_index: usize,
    existing_index: usize,
) -> bool {
    let candidate_ts = snapshots[candidate_index].last_active_utc_ns;
    let existing_ts = snapshots[existing_index].last_active_utc_ns;
    match candidate_ts.cmp(&existing_ts) {
        Ordering::Less => true,
        Ordering::Equal => candidate_index < existing_index,
        Ordering::Greater => false,
    }
}

fn insert_planned_decision(
    planned_decisions: &mut [PlannedDecision],
    planned_count: &mut usize,
    candidate: PlannedDecision,
) {
    let count = *planned_count;
    if count == planned_decisions.len()
        && compare_planned(candidate, planned_decisions[count - 1]) != Ordering::Less
    {
        return;
    }

    let mut insertion_index = count;
    while insertion_index > 0
        && compare_planned(candidate, planned_decisions[insertion_index - 1]) == Ordering::Less
    {
        insertion_index -= 1;
    }

    if count < planned_decisions.len() {
        planned_decisions.copy_within(insertion_index..count, insertion_index + 1);
        planned_decisions[insertion_index] = candidate;
        *planned_count = count + 1;
        return;
    }

    let last = planned_decisions.len() - 1;
    if insertion_index <= last {
        planned_decisions.copy_within(insertion_index..last, insertion_index + 1);
        planned_decisions[insertion_index] = candidate;
    }
}

fn compare_planned(left: PlannedDecision, right: PlannedDecision) -> Ordering {
    if left.action != right.action {
        return if left.action == TabLifecycleAction::Discard {
            Ordering::Less
        } else {
            Ordering::Greater
        };
    }

    left.last_active_utc_ns
        .cmp(&right.last_active_utc_ns)
        .then_with(|| left.snapshot_index.cmp(&right.snapshot_index))
}

fn is_eligible_for_resident_budget_discard(
    snapshot: &TabLifecycleSnapshot,
    now_utc_ns: i64,
) -> bool {
    let Some(inactive_for) = inactive_duration_ns(snapshot, now_utc_ns) else {
        return false;
    };
    has_valid_inactive_state(snapshot, now_utc_ns)
        && !is_protected_resident(snapshot)
        && snapshot.has_core
        && (snapshot.is_suspended || (snapshot.is_loading && !snapshot.is_initializing))
        && inactive_for >= RESIDENT_BUDGET_DISCARD_DELAY_NS
}

fn decide_action(
    snapshot: &TabLifecycleSnapshot,
    mode: TabLifecycleMode,
    now_utc_ns: i64,
    under_memory_pressure: bool,
    small_machine: bool,
    discard_for_resident_budget: bool,
) -> Option<TabLifecycleAction> {
    let protected_resident = is_protected_resident(snapshot);
    if !protected_resident
        && should_discard_stalled_work(
            snapshot,
            mode,
            now_utc_ns,
            under_memory_pressure,
            small_machine,
            discard_for_resident_budget,
        )
    {
        return Some(TabLifecycleAction::Discard);
    }

    if !is_eligible(snapshot, now_utc_ns) {
        return None;
    }

    let inactive_for = inactive_duration_ns(snapshot, now_utc_ns)?;
    if mode == TabLifecycleMode::Standard {
        if protected_resident {
            return None;
        }
        let discard_delay = if under_memory_pressure {
            STANDARD_PRESSURE_DISCARD_DELAY_NS
        } else {
            STANDARD_DISCARD_DELAY_NS
        };
        return (inactive_for >= discard_delay).then_some(TabLifecycleAction::Discard);
    }

    if mode != TabLifecycleMode::Ultra {
        return None;
    }

    if !snapshot.is_suspended {
        return (inactive_for >= ULTRA_SUSPEND_DELAY_NS).then_some(TabLifecycleAction::Suspend);
    }

    if protected_resident {
        return None;
    }
    if discard_for_resident_budget {
        return Some(TabLifecycleAction::Discard);
    }
    if under_memory_pressure && inactive_for >= PRESSURE_DISCARD_DELAY_NS {
        return Some(TabLifecycleAction::Discard);
    }
    if small_machine && inactive_for >= SMALL_MACHINE_DISCARD_DELAY_NS {
        return Some(TabLifecycleAction::Discard);
    }
    if inactive_for >= UNCONDITIONAL_DISCARD_DELAY_NS {
        return Some(TabLifecycleAction::Discard);
    }
    None
}

fn should_discard_stalled_work(
    snapshot: &TabLifecycleSnapshot,
    mode: TabLifecycleMode,
    now_utc_ns: i64,
    under_memory_pressure: bool,
    small_machine: bool,
    discard_for_resident_budget: bool,
) -> bool {
    if !matches!(mode, TabLifecycleMode::Standard | TabLifecycleMode::Ultra)
        || (!snapshot.is_loading && !snapshot.is_initializing)
        || (mode == TabLifecycleMode::Ultra && snapshot.is_loading && !snapshot.has_core)
        || !has_valid_inactive_state(snapshot, now_utc_ns)
    {
        return false;
    }

    let Some(inactive_for) = inactive_duration_ns(snapshot, now_utc_ns) else {
        return false;
    };

    if mode == TabLifecycleMode::Standard {
        let standard_delay = if under_memory_pressure {
            STANDARD_PRESSURE_STALLED_WORK_DISCARD_DELAY_NS
        } else {
            STANDARD_STALLED_WORK_DISCARD_DELAY_NS
        };
        return inactive_for >= standard_delay;
    }

    let delay = if discard_for_resident_budget {
        RESIDENT_BUDGET_DISCARD_DELAY_NS
    } else if under_memory_pressure {
        PRESSURE_DISCARD_DELAY_NS
    } else if small_machine {
        SMALL_MACHINE_DISCARD_DELAY_NS
    } else {
        STALLED_LOAD_DISCARD_DELAY_NS
    };
    inactive_for >= delay
}

fn inactive_duration_ns(snapshot: &TabLifecycleSnapshot, now_utc_ns: i64) -> Option<i128> {
    let last_active = snapshot.last_active_utc_ns?;
    if last_active > now_utc_ns {
        return None;
    }
    Some(i128::from(now_utc_ns) - i128::from(last_active))
}

fn has_valid_inactive_state(snapshot: &TabLifecycleSnapshot, now_utc_ns: i64) -> bool {
    snapshot.id >= 0
        && !snapshot.is_active
        && !snapshot.is_visible_in_pane
        && !snapshot.is_closed
        && !snapshot.is_audible
        && !snapshot.has_active_download
        && !snapshot.keep_awake
        && matches!(snapshot.last_active_utc_ns, Some(last) if last <= now_utc_ns)
}

fn is_eligible(snapshot: &TabLifecycleSnapshot, now_utc_ns: i64) -> bool {
    has_valid_inactive_state(snapshot, now_utc_ns)
        && !snapshot.is_loading
        && !snapshot.is_initializing
        && snapshot.has_core
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW_NS: i64 = 1_796_126_400 * NANOS_PER_SECOND;
    const GIB: u64 = 1024 * 1024 * 1024;
    const TICK_NS: i64 = 100;

    fn snapshot(id: i32, age_ns: i64) -> TabLifecycleSnapshot {
        TabLifecycleSnapshot {
            id,
            last_active_utc_ns: Some(NOW_NS - age_ns),
            has_core: true,
            ..Default::default()
        }
    }

    #[test]
    fn resolve_mode_matches_precedence() {
        assert_eq!(resolve_mode(false, false), TabLifecycleMode::Off);
        assert_eq!(resolve_mode(true, false), TabLifecycleMode::Standard);
        assert_eq!(resolve_mode(false, true), TabLifecycleMode::Ultra);
        assert_eq!(resolve_mode(true, true), TabLifecycleMode::Ultra);
    }

    #[test]
    fn low_memory_target_rules() {
        assert!(!should_use_low_memory_target(
            TabLifecycleMode::Off,
            false,
            true,
            3
        ));
        assert!(!should_use_low_memory_target(
            TabLifecycleMode::Ultra,
            true,
            true,
            3
        ));
        assert!(!should_use_low_memory_target(
            TabLifecycleMode::Ultra,
            false,
            false,
            0
        ));
        assert!(should_use_low_memory_target(
            TabLifecycleMode::Standard,
            false,
            false,
            0
        ));
        assert!(should_use_low_memory_target(
            TabLifecycleMode::Ultra,
            false,
            true,
            0
        ));
        assert!(!should_use_low_memory_target(
            TabLifecycleMode::Ultra,
            false,
            false,
            1
        ));
        assert!(should_use_low_memory_target(
            TabLifecycleMode::Ultra,
            false,
            false,
            SUSPEND_FAILURE_FALLBACK_THRESHOLD
        ));
    }

    #[test]
    fn ultra_resident_core_budget_tiers() {
        assert_eq!(resolve_ultra_resident_core_budget(4 * GIB, 8), 1);
        assert_eq!(resolve_ultra_resident_core_budget(4 * GIB + 1, 8), 2);
        assert_eq!(resolve_ultra_resident_core_budget(16 * GIB, 2), 1);
        assert_eq!(resolve_ultra_resident_core_budget(16 * GIB, 3), 2);
        assert_eq!(resolve_ultra_resident_core_budget(8 * GIB, 8), 2);
        assert_eq!(resolve_ultra_resident_core_budget(8 * GIB + 1, 8), 3);
        assert_eq!(resolve_ultra_resident_core_budget(16 * GIB, 4), 2);
        assert_eq!(resolve_ultra_resident_core_budget(16 * GIB, 5), 3);
        assert_eq!(resolve_ultra_resident_core_budget(16 * GIB, 8), 3);
        assert_eq!(resolve_ultra_resident_core_budget(0, 0), 3);
    }

    #[test]
    fn failed_suspend_fallback_rules() {
        let tab = snapshot(90, 15 * NANOS_PER_SECOND);
        assert!(should_discard_after_failed_suspend(
            &tab,
            TabLifecycleMode::Ultra,
            NOW_NS,
            40,
            true,
            8 * GIB,
            4,
            3,
            3
        ));
        assert!(!should_discard_after_failed_suspend(
            &tab,
            TabLifecycleMode::Ultra,
            NOW_NS,
            80,
            true,
            8 * GIB,
            4,
            3,
            2
        ));
        let tab_30s = snapshot(91, 30 * NANOS_PER_SECOND);
        assert!(should_discard_after_failed_suspend(
            &tab_30s,
            TabLifecycleMode::Ultra,
            NOW_NS,
            40,
            true,
            16 * GIB,
            8,
            3,
            3
        ));
        let mut keep_awake = tab;
        keep_awake.keep_awake = true;
        assert!(!should_discard_after_failed_suspend(
            &keep_awake,
            TabLifecycleMode::Ultra,
            NOW_NS,
            100,
            true,
            2 * GIB,
            2,
            20,
            20
        ));
        for rank in 0..PROTECTED_RESIDENT_TAB_COUNT {
            let mut protected = tab;
            protected.protected_resident_rank = rank;
            assert!(!should_discard_after_failed_suspend(
                &protected,
                TabLifecycleMode::Ultra,
                NOW_NS,
                100,
                true,
                2 * GIB,
                2,
                20,
                20
            ));
        }
    }

    #[test]
    fn boundary_and_guard_conditions() {
        let just_before_5s = snapshot(1, 5 * NANOS_PER_SECOND - TICK_NS);
        assert!(
            plan_sweep(
                &[just_before_5s],
                TabLifecycleMode::Ultra,
                NOW_NS,
                50,
                true,
                8 * GIB,
                4,
                10
            )
            .is_empty()
        );

        let at_5s = snapshot(1, 5 * NANOS_PER_SECOND);
        assert_eq!(
            plan_sweep(
                &[at_5s],
                TabLifecycleMode::Ultra,
                NOW_NS,
                50,
                true,
                8 * GIB,
                4,
                10
            ),
            vec![TabLifecycleDecision {
                id: 1,
                action: TabLifecycleAction::Suspend,
            }]
        );

        let mut invalid_ts = snapshot(1, 10 * NANOS_PER_MINUTE);
        invalid_ts.last_active_utc_ns = None;
        let mut future_ts = snapshot(2, 0);
        future_ts.last_active_utc_ns = Some(NOW_NS + TICK_NS);
        let mut negative_id = snapshot(-1, 10 * NANOS_PER_MINUTE);
        negative_id.id = -1;
        assert!(
            plan_sweep(
                &[invalid_ts, future_ts, negative_id],
                TabLifecycleMode::Ultra,
                NOW_NS,
                95,
                true,
                2 * GIB,
                2,
                10
            )
            .is_empty()
        );

        // Invalid memory pressure snapshot does not accelerate discard.
        let mut suspended_15s = snapshot(2, 15 * NANOS_PER_SECOND);
        suspended_15s.is_suspended = true;
        assert!(
            plan_sweep(
                &[suspended_15s],
                TabLifecycleMode::Ultra,
                NOW_NS,
                85,
                false,
                16 * GIB,
                8,
                10
            )
            .is_empty()
        );
        assert!(
            plan_sweep(
                &[suspended_15s],
                TabLifecycleMode::Ultra,
                NOW_NS,
                101,
                true,
                16 * GIB,
                8,
                10
            )
            .is_empty()
        );
    }

    #[test]
    fn priority_stability_and_budget_convergence() {
        let mut suspended_newer = snapshot(41, 15 * NANOS_PER_SECOND);
        suspended_newer.is_suspended = true;
        let older_live = snapshot(40, NANOS_PER_MINUTE);
        let decisions = plan_sweep(
            &[older_live, suspended_newer],
            TabLifecycleMode::Ultra,
            NOW_NS,
            75,
            true,
            16 * GIB,
            8,
            1,
        );
        assert_eq!(
            decisions,
            vec![TabLifecycleDecision {
                id: 41,
                action: TabLifecycleAction::Discard,
            }]
        );

        // Equal timestamps preserve input order.
        let tied = vec![
            snapshot(7, 6 * NANOS_PER_SECOND),
            snapshot(4, 6 * NANOS_PER_SECOND),
            snapshot(9, 6 * NANOS_PER_SECOND),
        ];
        let tied_decisions = plan_sweep(
            &tied,
            TabLifecycleMode::Ultra,
            NOW_NS,
            50,
            true,
            8 * GIB,
            8,
            2,
        );
        assert_eq!(
            tied_decisions,
            vec![
                TabLifecycleDecision {
                    id: 7,
                    action: TabLifecycleAction::Suspend,
                },
                TabLifecycleDecision {
                    id: 4,
                    action: TabLifecycleAction::Suspend,
                },
            ]
        );

        // Convergence over 10 suspended tabs down to 2-core budget in batches of 3.
        let mut many: Vec<TabLifecycleSnapshot> = (0..10)
            .map(|i| {
                let mut s = snapshot(200 + i, (20 - i64::from(i)) * NANOS_PER_SECOND);
                s.is_suspended = true;
                s
            })
            .collect();
        let mut order = Vec::new();
        let mut sweeps = 0;
        while sweeps < 10 {
            let batch = plan_sweep(
                &many,
                TabLifecycleMode::Ultra,
                NOW_NS,
                10,
                true,
                8 * GIB,
                8,
                3,
            );
            if batch.is_empty() {
                break;
            }
            sweeps += 1;
            for d in batch {
                order.push(d.id);
                if let Some(item) = many.iter_mut().find(|s| s.id == d.id) {
                    item.has_core = false;
                    item.is_suspended = false;
                }
            }
        }
        assert_eq!(sweeps, 3);
        assert_eq!(many.iter().filter(|s| s.has_core).count(), 2);
        assert_eq!(order, (200..208).collect::<Vec<_>>());
    }

    #[test]
    fn large_snapshot_list_uses_heap_fallback_cleanly() {
        let many: Vec<TabLifecycleSnapshot> = (0..300)
            .map(|i| snapshot(i, (400 - i64::from(i)) * NANOS_PER_SECOND))
            .collect();
        let decisions = plan_sweep(
            &many,
            TabLifecycleMode::Ultra,
            NOW_NS,
            50,
            true,
            16 * GIB,
            8,
            5,
        );
        assert_eq!(decisions.len(), 5);
        assert_eq!(
            decisions.iter().map(|d| d.id).collect::<Vec<_>>(),
            vec![0, 1, 2, 3, 4]
        );
    }
}
