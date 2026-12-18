use criterion::{Criterion, criterion_group, criterion_main};
use misha_tabs::{
    NANOS_PER_SECOND, TabLifecycleDecision, TabLifecycleMode, TabLifecycleSnapshot, plan_sweep,
    plan_sweep_into,
};
use std::hint::black_box;

const BENCHMARK_NOW_UTC_NS: i64 = 1_783_857_600 * NANOS_PER_SECOND; // 2026-07-12T12:00:00Z
const EIGHT_GIBIBYTES: u64 = 8 * 1024 * 1024 * 1024;

fn build_benchmark_snapshots() -> Vec<TabLifecycleSnapshot> {
    (0..32)
        .map(|index| TabLifecycleSnapshot {
            id: index,
            last_active_utc_ns: Some(
                BENCHMARK_NOW_UTC_NS - (180 - i64::from(index)) * NANOS_PER_SECOND,
            ),
            is_active: index == 31,
            is_closed: false,
            is_loading: index == 3 || index == 11,
            is_initializing: false,
            is_audible: index == 29,
            has_active_download: index == 28,
            has_core: true,
            is_suspended: index % 2 == 0,
            keep_awake: index == 30,
            protected_resident_rank: -1,
            is_visible_in_pane: false,
        })
        .collect()
}

fn bench_plan_sweep(c: &mut Criterion) {
    let snapshots = build_benchmark_snapshots();
    let mut reusable_out: Vec<TabLifecycleDecision> = Vec::with_capacity(8);

    c.bench_function("plan_sweep_32_ultra_82pct_8gib_4cores_max8", |b| {
        b.iter(|| {
            let decisions = plan_sweep(
                black_box(&snapshots),
                TabLifecycleMode::Ultra,
                BENCHMARK_NOW_UTC_NS,
                82,
                true,
                EIGHT_GIBIBYTES,
                4,
                8,
            );
            black_box(decisions.len())
        });
    });

    c.bench_function("plan_sweep_into_32_ultra_82pct_8gib_4cores_max8", |b| {
        b.iter(|| {
            plan_sweep_into(
                black_box(&snapshots),
                TabLifecycleMode::Ultra,
                BENCHMARK_NOW_UTC_NS,
                82,
                true,
                EIGHT_GIBIBYTES,
                4,
                8,
                &mut reusable_out,
            );
            black_box(reusable_out.len())
        });
    });
}

criterion_group!(benches, bench_plan_sweep);
criterion_main!(benches);
