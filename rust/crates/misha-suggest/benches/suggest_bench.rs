use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use jiff::{SignedDuration, Timestamp};
use misha_state::{AddressSuggestionUsage, BookmarkEntry, BrowserState, HistoryEntry};
use misha_suggest::{
    DEFAULT_RESULT_LIMIT, SuggestionIndexCache, get_suggestions, get_suggestions_with_index,
};

fn build_benchmark_state() -> BrowserState {
    let benchmark_now: Timestamp = "2026-07-26T12:00:00Z".parse().expect("benchmark timestamp");

    let bookmarks = (0..200)
        .map(|index| {
            BookmarkEntry::new(
                format!("Pink benchmark page {index}"),
                format!("https://bookmark-{index}.benchmark.invalid/pink/{index}"),
            )
        })
        .collect();

    let history = (0..300)
        .map(|index| {
            HistoryEntry::new(
                format!("Pink benchmark history {index}"),
                format!("https://history-{index}.benchmark.invalid/pink/{index}"),
                benchmark_now - SignedDuration::from_mins(i64::from(index)),
            )
        })
        .collect();

    let dismissed_suggestion_urls = (0..24)
        .map(|index| format!("https://history-{index}.benchmark.invalid/pink/{index}"))
        .collect();

    let suggestion_usage = (0..32)
        .map(|index| {
            AddressSuggestionUsage::new(
                format!("https://bookmark-{index}.benchmark.invalid/pink/{index}"),
                index + 1,
                benchmark_now - SignedDuration::from_mins(i64::from(index)),
            )
        })
        .collect();

    BrowserState {
        bookmarks,
        history,
        dismissed_suggestion_urls,
        suggestion_usage,
        ..BrowserState::default()
    }
}

fn bench_suggestions(c: &mut Criterion) {
    let state = build_benchmark_state();
    let cached_index = SuggestionIndexCache::build_with_revision(&state, 1);

    // Warm the thread-local cache once to match the C# `--benchmark-suggestions` hot loop.
    let _ = get_suggestions(Some("pink"), &state, None, DEFAULT_RESULT_LIMIT);

    c.bench_function("suggest_pink_200b_300h_cached_index", |b| {
        b.iter(|| {
            let rows = get_suggestions_with_index(
                black_box(Some("pink")),
                black_box(&state),
                None,
                DEFAULT_RESULT_LIMIT,
                &cached_index,
            );
            black_box((rows.len(), rows[0].title.len()))
        });
    });

    c.bench_function("suggest_pink_200b_300h_thread_local_cached", |b| {
        b.iter(|| {
            let rows = get_suggestions(
                black_box(Some("pink")),
                black_box(&state),
                None,
                DEFAULT_RESULT_LIMIT,
            );
            black_box((rows.len(), rows[0].title.len()))
        });
    });

    c.bench_function("suggest_pink_200b_300h_uncached", |b| {
        b.iter(|| {
            let index = SuggestionIndexCache::build(black_box(&state));
            let rows = get_suggestions_with_index(
                black_box(Some("pink")),
                black_box(&state),
                None,
                DEFAULT_RESULT_LIMIT,
                &index,
            );
            black_box((rows.len(), rows[0].title.len()))
        });
    });
}

criterion_group!(benches, bench_suggestions);
criterion_main!(benches);
