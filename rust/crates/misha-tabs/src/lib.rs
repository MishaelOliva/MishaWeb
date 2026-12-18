//! Pure-Rust 3-tier tab lifecycle policy and runtime MRU tab switcher model.
#![forbid(unsafe_code)]

pub mod lifecycle;
pub mod mru;

pub use lifecycle::{
    NANOS_PER_MINUTE, NANOS_PER_SECOND, PROTECTED_RESIDENT_TAB_COUNT,
    SUSPEND_FAILURE_FALLBACK_THRESHOLD, TabLifecycleAction, TabLifecycleDecision, TabLifecycleMode,
    TabLifecycleSnapshot, is_protected_resident, plan_sweep, plan_sweep_into, resolve_mode,
    resolve_ultra_resident_core_budget, should_discard_after_failed_suspend,
    should_use_low_memory_target,
};
pub use mru::{MruSwitcherSnapshot, MruTabModel};
