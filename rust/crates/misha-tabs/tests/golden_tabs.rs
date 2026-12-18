use misha_tabs::{
    MruTabModel, NANOS_PER_SECOND, TabLifecycleAction, TabLifecycleDecision, TabLifecycleMode,
    TabLifecycleSnapshot, plan_sweep, plan_sweep_into, resolve_ultra_resident_core_budget,
};
use serde::Deserialize;
use std::fs;
use std::path::Path;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TabsLayoutFixture {
    snapshots: Vec<FixtureSnapshot>,
    sweep_scenarios: Vec<FixtureSweepScenario>,
    mru_sequence: FixtureMruSequence,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FixtureSnapshot {
    id: i32,
    last_active_utc: String,
    is_active: bool,
    is_closed: bool,
    is_loading: bool,
    is_initializing: bool,
    is_audible: bool,
    has_active_download: bool,
    has_core: bool,
    is_suspended: bool,
    keep_awake: bool,
    protected_resident_rank: i32,
    is_visible_in_pane: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FixtureSweepScenario {
    name: String,
    mode: TabLifecycleMode,
    memory_load_percent: u32,
    total_physical_bytes: u64,
    logical_cores: u32,
    resident_core_budget: usize,
    decisions: Vec<FixtureDecision>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FixtureDecision {
    id: i32,
    action: TabLifecycleAction,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FixtureMruSequence {
    step1: i32,
    step2: i32,
    order_after_commit: Vec<i32>,
    order_after_cancel: Vec<i32>,
}

fn parse_rfc3339_utc_ns(iso: &str) -> i64 {
    let date_time = iso
        .strip_suffix('Z')
        .expect("fixture timestamp must end with Z");
    let (date_str, time_str) = date_time
        .split_once('T')
        .expect("fixture timestamp must have T");
    let mut date_parts = date_str.split('-');
    let year: i64 = date_parts.next().unwrap().parse().unwrap();
    let month: i64 = date_parts.next().unwrap().parse().unwrap();
    let day: i64 = date_parts.next().unwrap().parse().unwrap();

    let mut time_parts = time_str.split(':');
    let hour: i64 = time_parts.next().unwrap().parse().unwrap();
    let minute: i64 = time_parts.next().unwrap().parse().unwrap();
    let second: i64 = time_parts.next().unwrap().parse().unwrap();

    // Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;

    let total_seconds = days * 86_400 + hour * 3_600 + minute * 60 + second;
    total_seconds * NANOS_PER_SECOND
}

fn load_fixture() -> TabsLayoutFixture {
    let fixture_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/golden/tabs_layout.json");
    let json = fs::read_to_string(&fixture_path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", fixture_path.display()));
    serde_json::from_str(&json).expect("valid tabs_layout.json")
}

#[test]
fn golden_sweep_scenarios_match_100_percent() {
    let fixture = load_fixture();
    let fixed_utc_ns = parse_rfc3339_utc_ns("2026-12-01T12:00:00Z");

    let snapshots: Vec<TabLifecycleSnapshot> = fixture
        .snapshots
        .iter()
        .map(|s| TabLifecycleSnapshot {
            id: s.id,
            last_active_utc_ns: Some(parse_rfc3339_utc_ns(&s.last_active_utc)),
            is_active: s.is_active,
            is_closed: s.is_closed,
            is_loading: s.is_loading,
            is_initializing: s.is_initializing,
            is_audible: s.is_audible,
            has_active_download: s.has_active_download,
            has_core: s.has_core,
            is_suspended: s.is_suspended,
            keep_awake: s.keep_awake,
            protected_resident_rank: s.protected_resident_rank,
            is_visible_in_pane: s.is_visible_in_pane,
        })
        .collect();

    assert_eq!(snapshots.len(), 10);

    let mut reusable_out = Vec::with_capacity(snapshots.len());
    for scenario in &fixture.sweep_scenarios {
        let budget = resolve_ultra_resident_core_budget(
            scenario.total_physical_bytes,
            scenario.logical_cores,
        );
        assert_eq!(
            budget, scenario.resident_core_budget,
            "residentCoreBudget mismatch for scenario {}",
            scenario.name
        );

        let expected: Vec<TabLifecycleDecision> = scenario
            .decisions
            .iter()
            .map(|d| TabLifecycleDecision {
                id: d.id,
                action: d.action,
            })
            .collect();

        let actual = plan_sweep(
            &snapshots,
            scenario.mode,
            fixed_utc_ns,
            scenario.memory_load_percent,
            true,
            scenario.total_physical_bytes,
            scenario.logical_cores,
            10,
        );
        assert_eq!(
            actual, expected,
            "plan_sweep mismatch for scenario {}",
            scenario.name
        );

        plan_sweep_into(
            &snapshots,
            scenario.mode,
            fixed_utc_ns,
            scenario.memory_load_percent,
            true,
            scenario.total_physical_bytes,
            scenario.logical_cores,
            10,
            &mut reusable_out,
        );
        assert_eq!(
            reusable_out, expected,
            "plan_sweep_into mismatch for scenario {}",
            scenario.name
        );
    }
}

#[test]
fn golden_mru_sequence_matches_100_percent() {
    let fixture = load_fixture();
    let expected = &fixture.mru_sequence;

    let mut mru = MruTabModel::new();
    mru.reset([10, 20, 30, 40]);
    mru.observe_activation(30);

    let mut snap = mru.begin_snapshot(30);
    let step1 = *snap.move_selection(1).expect("step1 item");
    let step2 = *snap.move_selection(1).expect("step2 item");
    assert_eq!(step1, expected.step1);
    assert_eq!(step2, expected.step2);

    mru.commit(&snap);
    assert_eq!(mru.order(), expected.order_after_commit.as_slice());

    let mut snap_cancel = mru.begin_snapshot(step2);
    let _ = snap_cancel.move_selection(1);
    mru.cancel(&snap_cancel);
    assert_eq!(mru.order(), expected.order_after_cancel.as_slice());
}
