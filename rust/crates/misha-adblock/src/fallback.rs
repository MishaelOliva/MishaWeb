//! Built-in offline fallback rules and canonical remote filter list source descriptors.

use crate::types::FilterSourceCategory;

/// Raw built-in fallback rules from `AdBlockEngine.FallbackRules`.
pub const FALLBACK_RULES: &[&str] = &[
    "||adform.net^",
    "||adnxs.com^",
    "||adsafeprotected.com^",
    "||adservice.google.com^",
    "||googleads.g.doubleclick.net^",
    "||static.doubleclick.net^",
    "||s0.2mdn.net^",
    "||adsrvr.org^",
    "||amazon-adsystem.com^",
    "||doubleclick.net^",
    "||googleadservices.com^",
    "||googlesyndication.com^",
    "||moatads.com^",
    "||smartadserver.com^",
    "||criteo.com^",
    "||criteo.net^",
    "||openx.net^",
    "||rubiconproject.com^",
    "||pubmatic.com^",
    "||taboola.com^",
    "||outbrain.com^",
    "||media.net^",
    "||exoclick.com^",
    "||trafficjunky.net^",
    "||propellerads.com^",
    "||mgid.com^",
    "||quantserve.com^",
    "||scorecardresearch.com^",
    "||zedo.com^",
    "||adroll.com^",
    "||adskeeper.com^",
    "||adskeeper.co.uk^",
    "||adsterra.com^",
    "||hilltopads.net^",
    "||popads.net^",
    "||popcash.net^",
    "||adcash.com^",
    "||clickadu.com^",
    "||clickaine.com^",
    "||onclickmax.com^",
    "||onclicktop.com^",
    "||traffichunt.com^",
    "||juicyads.com^",
    "||adfoc.us^",
    "||ad-maven.com^",
    "||admaven.com^",
    "||pushground.com^",
    "||notifadz.com^",
    "||adnium.com^",
    "||adnami.io^",
    "||ad-delivery.net^",
    "||adkernel.com^",
    "||adop.cc^",
    "||adf.ly^",
    "||go2cloud.org^",
    "||linkshrink.net^",
    "||shorte.st^",
    "||ouo.io^",
    "||ouo.press^",
    "||linkvertise.com^",
    "||bc.vc^",
    "||cuty.io^",
    "||luugy.com^",
    "||bet88.ph^",
    "||winzir.ph^",
    "||lucky88.com^",
    "||1xbet.com^",
    "||188bet.com^",
    "||bet365.com^",
    "||betway.com^",
    "||stake.com^",
    "||casino.org^",
    "||banner^",
    "||popunder^",
    "||pop-up^",
    "||popup^",
    "||adserver^",
    "||advertising^",
    "||advertisement^",
    "||adsbygoogle.com^",
    "||pagead2.googlesyndication.com^",
    // First-party YouTube endpoints must be available before remote lists
    // finish loading. Do not block googlevideo playback or the player API.
    "||youtube.com/pagead/",
    "||youtube.com/youtubei/v1/player/ad_break",
    "||youtube.com/api/stats/ads?",
    "||youtube.com/pcs/activeview?",
    "||www.youtube.com/get_midroll_",
    "||m.youtube.com/get_midroll_",
    "||youtube.com/get_video_info?*=adunit&",
];

/// Built-in safety-net rules with `~document` (and `third-party` for whole-host rules),
/// matching `AdBlockEngine.BuiltInFallbackRules` verbatim.
pub const BUILT_IN_FALLBACK_RULES: &[&str] = &[
    "||adform.net^$third-party,~document",
    "||adnxs.com^$third-party,~document",
    "||adsafeprotected.com^$third-party,~document",
    "||adservice.google.com^$third-party,~document",
    "||googleads.g.doubleclick.net^$third-party,~document",
    "||static.doubleclick.net^$third-party,~document",
    "||s0.2mdn.net^$third-party,~document",
    "||adsrvr.org^$third-party,~document",
    "||amazon-adsystem.com^$third-party,~document",
    "||doubleclick.net^$third-party,~document",
    "||googleadservices.com^$third-party,~document",
    "||googlesyndication.com^$third-party,~document",
    "||moatads.com^$third-party,~document",
    "||smartadserver.com^$third-party,~document",
    "||criteo.com^$third-party,~document",
    "||criteo.net^$third-party,~document",
    "||openx.net^$third-party,~document",
    "||rubiconproject.com^$third-party,~document",
    "||pubmatic.com^$third-party,~document",
    "||taboola.com^$third-party,~document",
    "||outbrain.com^$third-party,~document",
    "||media.net^$third-party,~document",
    "||exoclick.com^$third-party,~document",
    "||trafficjunky.net^$third-party,~document",
    "||propellerads.com^$third-party,~document",
    "||mgid.com^$third-party,~document",
    "||quantserve.com^$third-party,~document",
    "||scorecardresearch.com^$third-party,~document",
    "||zedo.com^$third-party,~document",
    "||adroll.com^$third-party,~document",
    "||adskeeper.com^$third-party,~document",
    "||adskeeper.co.uk^$third-party,~document",
    "||adsterra.com^$third-party,~document",
    "||hilltopads.net^$third-party,~document",
    "||popads.net^$third-party,~document",
    "||popcash.net^$third-party,~document",
    "||adcash.com^$third-party,~document",
    "||clickadu.com^$third-party,~document",
    "||clickaine.com^$third-party,~document",
    "||onclickmax.com^$third-party,~document",
    "||onclicktop.com^$third-party,~document",
    "||traffichunt.com^$third-party,~document",
    "||juicyads.com^$third-party,~document",
    "||adfoc.us^$third-party,~document",
    "||ad-maven.com^$third-party,~document",
    "||admaven.com^$third-party,~document",
    "||pushground.com^$third-party,~document",
    "||notifadz.com^$third-party,~document",
    "||adnium.com^$third-party,~document",
    "||adnami.io^$third-party,~document",
    "||ad-delivery.net^$third-party,~document",
    "||adkernel.com^$third-party,~document",
    "||adop.cc^$third-party,~document",
    "||adf.ly^$third-party,~document",
    "||go2cloud.org^$third-party,~document",
    "||linkshrink.net^$third-party,~document",
    "||shorte.st^$third-party,~document",
    "||ouo.io^$third-party,~document",
    "||ouo.press^$third-party,~document",
    "||linkvertise.com^$third-party,~document",
    "||bc.vc^$third-party,~document",
    "||cuty.io^$third-party,~document",
    "||luugy.com^$third-party,~document",
    "||bet88.ph^$third-party,~document",
    "||winzir.ph^$third-party,~document",
    "||lucky88.com^$third-party,~document",
    "||1xbet.com^$third-party,~document",
    "||188bet.com^$third-party,~document",
    "||bet365.com^$third-party,~document",
    "||betway.com^$third-party,~document",
    "||stake.com^$third-party,~document",
    "||casino.org^$third-party,~document",
    "||banner^$third-party,~document",
    "||popunder^$third-party,~document",
    "||pop-up^$third-party,~document",
    "||popup^$third-party,~document",
    "||adserver^$third-party,~document",
    "||advertising^$third-party,~document",
    "||advertisement^$third-party,~document",
    "||adsbygoogle.com^$third-party,~document",
    "||pagead2.googlesyndication.com^$third-party,~document",
    "||youtube.com/pagead/$~document",
    "||youtube.com/youtubei/v1/player/ad_break$~document",
    "||youtube.com/api/stats/ads?$~document",
    "||youtube.com/pcs/activeview?$~document",
    "||www.youtube.com/get_midroll_$~document",
    "||m.youtube.com/get_midroll_$~document",
    "||youtube.com/get_video_info?*=adunit&$~document",
];

/// Descriptor for a remote filter list source (`list-N.txt`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilterListSourceDescriptor {
    pub file_name: String,
    pub url: String,
    pub category: FilterSourceCategory,
}

const STATIC_FILTER_LIST_SOURCES: &[(&str, &str, FilterSourceCategory)] = &[
    (
        "list-0.txt",
        "https://easylist.to/easylist/easylist.txt",
        FilterSourceCategory::Ad,
    ),
    (
        "list-1.txt",
        "https://easylist.to/easylist/easyprivacy.txt",
        FilterSourceCategory::Privacy,
    ),
    (
        "list-2.txt",
        "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/filters.txt",
        FilterSourceCategory::Ad,
    ),
    (
        "list-3.txt",
        "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/filters-general.txt",
        FilterSourceCategory::Ad,
    ),
    (
        "list-4.txt",
        "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/filters-2026.txt",
        FilterSourceCategory::Ad,
    ),
    (
        "list-5.txt",
        "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/quick-fixes.txt",
        FilterSourceCategory::Ad,
    ),
    (
        "list-6.txt",
        "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/privacy.txt",
        FilterSourceCategory::Privacy,
    ),
    (
        "list-7.txt",
        "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/unbreak.txt",
        FilterSourceCategory::Unbreak,
    ),
    (
        "list-8.txt",
        "https://raw.githubusercontent.com/brave/adblock-lists/master/brave-lists/brave-specific.txt",
        FilterSourceCategory::Ad,
    ),
    (
        "list-9.txt",
        "https://raw.githubusercontent.com/brave/adblock-lists/master/brave-lists/brave-firstparty.txt",
        FilterSourceCategory::Ad,
    ),
    (
        "list-10.txt",
        "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/filters-2020.txt",
        FilterSourceCategory::Ad,
    ),
    (
        "list-11.txt",
        "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/filters-2021.txt",
        FilterSourceCategory::Ad,
    ),
    (
        "list-12.txt",
        "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/filters-2022.txt",
        FilterSourceCategory::Ad,
    ),
    (
        "list-13.txt",
        "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/filters-2023.txt",
        FilterSourceCategory::Ad,
    ),
    (
        "list-14.txt",
        "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/filters-2024.txt",
        FilterSourceCategory::Ad,
    ),
    (
        "list-15.txt",
        "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/filters-2025.txt",
        FilterSourceCategory::Ad,
    ),
    (
        "list-16.txt",
        "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/ubo-link-shorteners.txt",
        FilterSourceCategory::Privacy,
    ),
    (
        "list-17.txt",
        "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/resource-abuse.txt",
        FilterSourceCategory::ScriptAbuse,
    ),
    (
        "list-18.txt",
        "https://raw.githubusercontent.com/brave/adblock-lists/master/brave-unbreak.txt",
        FilterSourceCategory::Unbreak,
    ),
    (
        "list-19.txt",
        "https://raw.githubusercontent.com/brave/adblock-lists/master/brave-lists/brave-firstparty-regional.txt",
        FilterSourceCategory::Ad,
    ),
];

/// Builds the configured remote filter list source list up to `current_year` (capped at 2035),
/// matching `AdBlockEngine.BuildFilterListSources`.
#[must_use]
pub fn default_filter_list_sources(current_year: i32) -> Vec<FilterListSourceDescriptor> {
    let mut sources: Vec<FilterListSourceDescriptor> = STATIC_FILTER_LIST_SOURCES
        .iter()
        .map(|&(file_name, url, category)| FilterListSourceDescriptor {
            file_name: file_name.to_owned(),
            url: url.to_owned(),
            category,
        })
        .collect();

    let capped_year = current_year.min(2035);
    if capped_year >= 2027 {
        for year in 2027..=capped_year {
            let next_index = sources.len();
            sources.push(FilterListSourceDescriptor {
                file_name: format!("list-{next_index}.txt"),
                url: format!(
                    "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/filters-{year}.txt"
                ),
                category: FilterSourceCategory::Ad,
            });
        }
    }

    sources
}

/// Applies `AdBlockEngine.ExcludeTopLevelDocument` transformation to a raw fallback rule.
#[must_use]
pub fn exclude_top_level_document(rule: &str) -> String {
    let options = if is_whole_host_fallback_rule(rule) {
        "third-party,~document"
    } else {
        "~document"
    };
    if crate::parser::find_option_index(rule).is_some() {
        format!("{rule},{options}")
    } else {
        format!("{rule}${options}")
    }
}

fn is_whole_host_fallback_rule(rule: &str) -> bool {
    let Some(rest) = rule.strip_prefix("||") else {
        return false;
    };
    match rest.find(['/', '^', '*', '|', '?', '$']) {
        None => true,
        Some(pos) => matches!(rest.as_bytes()[pos], b'^' | b'|'),
    }
}
