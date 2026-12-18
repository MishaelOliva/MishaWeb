use std::fs;
use std::hint::black_box;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use criterion::{Criterion, criterion_group, criterion_main};
use misha_adblock::{
    AdBlockEngine, AdBlockResourceType, COMPILED_SNAPSHOT_FILE_NAME, CompiledSnapshot,
};

const BENCHMARK_RULES: &[&str] = &[
    "||ads.benchmark.invalid^$third-party",
    "@@||ads.benchmark.invalid/allowed.js$script",
    "tracker-pixel$third-party,image",
    "||api.benchmark.invalid/sponsor^$xhr",
    "||important.benchmark.invalid^$script,important",
    "@@||important.benchmark.invalid/allowed.js$script,important",
];

fn build_benchmark_engine() -> AdBlockEngine {
    AdBlockEngine::with_initial_rules(BENCHMARK_RULES.iter().copied())
}

fn bench_adblock(c: &mut Criterion) {
    let engine = build_benchmark_engine();

    let eight_requests: [(&str, &str, AdBlockResourceType, bool); 8] = [
        (
            "https://ads.benchmark.invalid/banner.js",
            "https://publisher.example/article",
            AdBlockResourceType::Script,
            true,
        ),
        (
            "https://ads.benchmark.invalid/allowed.js",
            "https://publisher.example/article",
            AdBlockResourceType::Script,
            false,
        ),
        (
            "https://ads.benchmark.invalid/first-party.js",
            "https://ads.benchmark.invalid/home",
            AdBlockResourceType::Script,
            false,
        ),
        (
            "https://cdn.example/assets/tracker-pixel.png",
            "https://publisher.example/article",
            AdBlockResourceType::Image,
            true,
        ),
        (
            "https://api.benchmark.invalid/sponsor?id=7",
            "https://publisher.example/article",
            AdBlockResourceType::Fetch,
            true,
        ),
        (
            "https://api.benchmark.invalid/content?id=7",
            "https://publisher.example/article",
            AdBlockResourceType::Fetch,
            false,
        ),
        (
            "https://important.benchmark.invalid/allowed.js",
            "https://publisher.example/article",
            AdBlockResourceType::Script,
            false,
        ),
        (
            "https://important.benchmark.invalid/blocked.js",
            "https://publisher.example/article",
            AdBlockResourceType::Script,
            true,
        ),
    ];

    for &(url, src, rt, expected) in &eight_requests {
        assert_eq!(
            engine.should_block(url, Some(src), rt),
            expected,
            "benchmark-adblock fixture mismatch for {url}"
        );
    }

    c.bench_function("benchmark_adblock_8_requests", |b| {
        b.iter(|| {
            let mut checksum = 0usize;
            for &(url, src, rt, _) in &eight_requests {
                let blocked = engine.should_block(black_box(url), Some(black_box(src)), rt);
                checksum = checksum.wrapping_mul(31).wrapping_add(usize::from(blocked));
            }
            black_box(checksum)
        });
    });

    // Mirror C# `--benchmark-adblock-mixed` (4,096 unique URLs)
    const MIXED_SOURCE: &str = "https://publisher.example/article";
    let mixed_requests: Vec<(String, AdBlockResourceType, bool)> = (0..4_096usize)
        .map(|index| match index % 8 {
            0 => (
                format!("https://ads.benchmark.invalid/banner.js?request={index}"),
                AdBlockResourceType::Script,
                true,
            ),
            1 => (
                format!("https://ads.benchmark.invalid/allowed.js?request={index}"),
                AdBlockResourceType::Script,
                false,
            ),
            2 => (
                format!("https://cdn-{index}.example/assets/tracker-pixel.png"),
                AdBlockResourceType::Image,
                true,
            ),
            3 => (
                format!("https://api.benchmark.invalid/sponsor?id={index}"),
                AdBlockResourceType::Fetch,
                true,
            ),
            4 => (
                format!("https://api.benchmark.invalid/content?id={index}"),
                AdBlockResourceType::Fetch,
                false,
            ),
            5 => (
                format!("https://important.benchmark.invalid/allowed.js?request={index}"),
                AdBlockResourceType::Script,
                false,
            ),
            6 => (
                format!("https://important.benchmark.invalid/blocked.js?request={index}"),
                AdBlockResourceType::Script,
                true,
            ),
            _ => (
                format!("https://static-{index}.example/content.js"),
                AdBlockResourceType::Script,
                false,
            ),
        })
        .collect();

    for (url, rt, expected) in &mixed_requests {
        assert_eq!(
            engine.should_block(url, Some(MIXED_SOURCE), *rt),
            *expected,
            "mixed adblock fixture mismatch for {url}"
        );
    }

    c.bench_function("benchmark_adblock_mixed_4096_urls", |b| {
        b.iter(|| {
            let mut checksum = 0usize;
            for (url, rt, _) in &mixed_requests {
                let blocked = engine.should_block(
                    black_box(url.as_str()),
                    Some(black_box(MIXED_SOURCE)),
                    *rt,
                );
                checksum = checksum.wrapping_mul(31).wrapping_add(usize::from(blocked));
            }
            black_box(checksum)
        });
    });

    // Benchmark rkyv mmap cold-start load + zero-copy evaluation
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let temp_dir: PathBuf = std::env::temp_dir().join(format!(
        "misha_adblock_bench_{}_{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&temp_dir).expect("create temp bench dir");
    let fingerprint = 0x1234_5678_9ABC_DEF0u64;
    engine
        .save_snapshot_to_dir(&temp_dir, fingerprint)
        .expect("save bench snapshot");
    let snapshot_path = temp_dir.join(COMPILED_SNAPSHOT_FILE_NAME);

    c.bench_function("rkyv_mmap_cold_start_load", |b| {
        b.iter(|| {
            let snap = CompiledSnapshot::open(black_box(&snapshot_path), Some(fingerprint))
                .expect("open snapshot");
            let mapped = snap.rule_set().expect("rule_set");
            black_box(mapped.diagnostics().network_rules)
        });
    });

    let snap = CompiledSnapshot::open(&snapshot_path, Some(fingerprint)).expect("open snapshot");
    let mapped = snap.rule_set().expect("rule_set");
    c.bench_function("rkyv_mmap_zero_copy_8_requests", |b| {
        b.iter(|| {
            let mut checksum = 0usize;
            for &(url, src, rt, _) in &eight_requests {
                let blocked = mapped.should_block(black_box(url), Some(black_box(src)), rt);
                checksum = checksum.wrapping_mul(31).wrapping_add(usize::from(blocked));
            }
            black_box(checksum)
        });
    });

    drop(mapped);
    drop(snap);
    let _ = fs::remove_dir_all(&temp_dir);
}

criterion_group!(benches, bench_adblock);
criterion_main!(benches);
