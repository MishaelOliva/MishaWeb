use std::fs;
use std::path::Path;

use misha_layout::{
    MultiViewComputedLayout, MultiViewLayoutEngine, MultiViewPreset, MultiViewSplitterDescriptor,
    MultiViewState, Rect,
};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoldenTabsLayout {
    layout_cases: Vec<GoldenLayoutCase>,
    state_transitions: GoldenStateTransitions,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoldenLayoutCase {
    preset: String,
    clamped_horizontal_ratio: f32,
    clamped_layout: GoldenComputedLayout,
    default_layout: GoldenComputedLayout,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoldenComputedLayout {
    preset: String,
    pane_count: usize,
    pane_bounds: Vec<GoldenRect>,
    header_bounds: Vec<GoldenRect>,
    content_bounds: Vec<GoldenRect>,
    splitters: Vec<GoldenSplitter>,
}

#[derive(Debug, Deserialize)]
struct GoldenRect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl From<&GoldenRect> for Rect {
    fn from(value: &GoldenRect) -> Self {
        Self::new(value.x, value.y, value.width, value.height)
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoldenSplitter {
    index: usize,
    is_vertical: bool,
    bounds: GoldenRect,
    drag_region_bounds: GoldenRect,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoldenStateTransitions {
    after_swap_tabs: Vec<i32>,
    maximized: bool,
    after_close_tabs: Vec<i32>,
    remaining_preset: String,
}

fn parse_preset(name: &str) -> MultiViewPreset {
    match name {
        "Single" => MultiViewPreset::Single,
        "Split" => MultiViewPreset::Split,
        "Tri" => MultiViewPreset::Tri,
        "Quad" => MultiViewPreset::Quad,
        other => panic!("unexpected preset name: {other}"),
    }
}

fn preset_name(preset: MultiViewPreset) -> &'static str {
    match preset {
        MultiViewPreset::Single => "Single",
        MultiViewPreset::Split => "Split",
        MultiViewPreset::Tri => "Tri",
        MultiViewPreset::Quad => "Quad",
    }
}

fn assert_layout_matches(
    actual: &MultiViewComputedLayout,
    expected: &GoldenComputedLayout,
    label: &str,
) {
    assert_eq!(
        preset_name(actual.preset),
        expected.preset,
        "{label}: preset"
    );
    assert_eq!(actual.pane_count, expected.pane_count, "{label}: paneCount");

    let expected_panes: Vec<Rect> = expected.pane_bounds.iter().map(Rect::from).collect();
    let expected_headers: Vec<Rect> = expected.header_bounds.iter().map(Rect::from).collect();
    let expected_contents: Vec<Rect> = expected.content_bounds.iter().map(Rect::from).collect();
    let expected_splitters: Vec<MultiViewSplitterDescriptor> = expected
        .splitters
        .iter()
        .map(|s| MultiViewSplitterDescriptor {
            index: s.index,
            is_vertical: s.is_vertical,
            bounds: Rect::from(&s.bounds),
            drag_region_bounds: Rect::from(&s.drag_region_bounds),
        })
        .collect();

    assert_eq!(actual.pane_bounds, expected_panes, "{label}: paneBounds");
    assert_eq!(
        actual.header_bounds, expected_headers,
        "{label}: headerBounds"
    );
    assert_eq!(
        actual.content_bounds, expected_contents,
        "{label}: contentBounds"
    );
    assert_eq!(actual.splitters, expected_splitters, "{label}: splitters");
}

fn load_golden_fixture() -> GoldenTabsLayout {
    let fixture_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("fixtures")
        .join("golden")
        .join("tabs_layout.json");
    let raw = fs::read_to_string(&fixture_path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", fixture_path.display()));
    serde_json::from_str(&raw).expect("valid tabs_layout.json golden fixture")
}

#[test]
fn golden_layout_cases_match_csharp_100_percent() {
    let fixture = load_golden_fixture();
    assert_eq!(fixture.layout_cases.len(), 4);

    let host = Rect::new(0, 0, 1280, 720);

    for case in &fixture.layout_cases {
        let preset = parse_preset(&case.preset);
        let mut mv = MultiViewState::new();
        mv.apply_preset(preset, &[1, 2, 3, 4]);
        mv.set_split_ratios(Some(0.10), Some(0.90));
        assert!(
            (mv.horizontal_split_ratio() - 0.22).abs() < f32::EPSILON,
            "horizontal ratio clamped to 0.22"
        );
        assert!(
            (mv.vertical_split_ratio() - 0.75).abs() < f32::EPSILON,
            "vertical ratio clamped to 0.75"
        );

        let clamped = MultiViewLayoutEngine::compute_layout(host, &mv, 6, 26);
        assert_layout_matches(
            &clamped,
            &case.clamped_layout,
            &format!("{}-clamped", case.preset),
        );

        mv.reset_ratios();
        assert!(
            (mv.horizontal_split_ratio() - case.clamped_horizontal_ratio).abs() < f32::EPSILON,
            "{}: reset horizontal ratio",
            case.preset
        );
        let default_layout = MultiViewLayoutEngine::compute_layout(host, &mv, 6, 26);
        assert_layout_matches(
            &default_layout,
            &case.default_layout,
            &format!("{}-default", case.preset),
        );
    }
}

#[test]
fn golden_state_transitions_match_csharp_100_percent() {
    let fixture = load_golden_fixture();
    let expected = &fixture.state_transitions;

    let mut state = MultiViewState::new();
    state.set_single(101);
    assert!(state.add_pane(102));
    assert!(state.add_pane(103));
    state.focus_pane(0);
    assert!(state.swap_focused_pane_with_next());
    assert_eq!(state.visible_tab_ids(), expected.after_swap_tabs.as_slice());

    let maximized = state.toggle_focused_pane_maximized();
    assert_eq!(maximized, expected.maximized);
    assert!(state.is_focused_pane_maximized());

    assert!(state.close_pane(1));
    assert_eq!(
        state.visible_tab_ids(),
        expected.after_close_tabs.as_slice()
    );
    assert_eq!(preset_name(state.preset()), expected.remaining_preset);
    assert!(!state.is_focused_pane_maximized());
}
