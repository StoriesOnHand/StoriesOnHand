//! Real-world release-name fixtures for TV, anime and daily-show matching.
use serde_json::{json, Value};
use soh_core::acquisition::assess;

fn tv(title: &str, year: i64) -> Value {
    json!({"kind":"tv","title":title,"aliases":[],"year":year})
}
fn anime(title: &str, year: i64) -> Value {
    json!({"kind":"anime","title":title,"aliases":[],"year":year})
}
fn identity(release: &str, item: &Value, unit: &Value) -> bool {
    let value = assess(&json!({"title": release, "size": 2_000_000_000i64}), item, unit, None);
    value["identityMatches"].as_bool().unwrap_or(false)
}

#[test]
fn anime_absolute_numbering_accepts_published_release_names() {
    let item = anime("One Piece", 1999);
    let unit = json!({"season":21,"episode":1100,"_anime":true,"absolute":1100,"absoluteVerified":true});
    for release in [
        "[SubsPlease] One Piece - 1100 (1080p) [ABCD1234].mkv",
        "[Erai-raws] One Piece - 1100 [1080p][Multiple Subtitle]",
        "One Piece - 1100v2 (1080p) [GROUP]",
        "One Piece S21E1100 1080p WEB H264-GRP",
    ] {
        assert!(identity(release, &item, &unit), "should match absolute anime: {release}");
    }
    for release in [
        "One Piece - 1099 (1080p) [GROUP]",
        "[SubsPlease] One Piece - 1100-1101 (1080p) [GROUP]",
        "One Piece - 11000 (1080p) [GROUP]",
        "One Piece S21E1099 1080p WEB H264-GRP",
    ] {
        assert!(!identity(release, &item, &unit), "must not match other anime episode: {release}");
    }
}

#[test]
fn anime_absolute_numbering_works_without_a_reviewed_mapping() {
    let item = json!({"kind":"anime","title":"Frieren: Beyond Journey's End","aliases":["Sousou no Frieren"],"year":2023});
    let unit = json!({"season":1,"episode":28,"_anime":true,"absolute":28});
    assert!(identity("[SubsPlease] Sousou no Frieren - 28 (1080p) [GUID]", &item, &unit));
    let why = assess(&json!({"title":"Frieren Beyond Journeys End - 28 (1080p)","size":2_000_000_000i64}), &item, &unit, None);
    assert!(why["identityMatches"].as_bool().unwrap(), "{why}");
    assert!(!identity("[SubsPlease] Sousou no Frieren - 27 (1080p) [GUID]", &item, &unit));
    // Season one episode number doubles as the absolute number when no separate
    // absolute mapping exists.
    let plain = anime("One Piece", 1999);
    let first_season = json!({"season":1,"episode":12,"_anime":true});
    assert!(identity("[SubsPlease] One Piece - 12 (1080p) [GUID]", &plain, &first_season));
    assert!(!identity("[SubsPlease] One Piece - 13 (1080p) [GUID]", &plain, &first_season));
}

#[test]
fn season_pack_matching_covers_real_pack_labels() {
    let item = tv("Severance", 2022);
    let unit = json!({"season":1,"_pack":[
        {"season":1,"episode":1},{"season":1,"episode":2},{"season":1,"episode":3},
        {"season":1,"episode":4},{"season":1,"episode":5},{"season":1,"episode":6},
        {"season":1,"episode":7},{"season":1,"episode":8},{"season":1,"episode":9}
    ]});
    for release in [
        "Severance.S01.1080p.ATVP.WEB-DL.DDP5.1.H.264-FLUX",
        "Severance.S01.COMPLETE.1080p.ATVP.WEB-DL-FLUX",
        "Severance Season 1 Complete 1080p WEB-DL",
        "Severance.S01E01-E09.1080p.WEB-DL",
    ] {
        assert!(identity(release, &item, &unit), "should match season pack: {release}");
    }
    for release in [
        "Severance.S02.1080p.ATVP.WEB-DL-FLUX",
        "Severance.S01E01.1080p.WEB-DL-FLUX",
        "Severance.S01E01E02.1080p.WEB-DL-FLUX",
        "Severance.S01-S02.1080p.WEB-DL-FLUX",
        "Severance.Complete.Series.1080p.WEB-DL-FLUX",
    ] {
        assert!(!identity(release, &item, &unit), "must not match other pack: {release}");
    }
}

#[test]
fn daily_show_matches_by_air_date_not_episode_number() {
    let item = tv("The Daily Show", 1996);
    let unit = json!({"season":31,"episode":42,"airDate":"2026-12-22","dateUnique":true});
    for release in [
        "The.Daily.Show.2026.12.22.720p.WEB.H264-GRP",
        "The.Daily.Show.2026-12-22.1080p.WEB.H264-GRP",
        "The Daily Show 2026 12 22 720p WEB H264-GRP",
    ] {
        assert!(identity(release, &item, &unit), "should match daily air date: {release}");
    }
    for release in [
        "The.Daily.Show.2026.12.21.720p.WEB.H264-GRP",
        "The.Daily.Show.2026.12.21.S31E50.720p.WEB.H264-GRP",
        "The.Daily.Show.2025.12.22.720p.WEB.H264-GRP",
    ] {
        assert!(!identity(release, &item, &unit), "must not match another airing: {release}");
    }
    // A different-bucket SxxExx is still the same daily airing when the date matches.
    let same_day = "The.Daily.Show.2026.12.22.S31E43.720p.WEB.H264-GRP";
    assert!(identity(same_day, &item, &unit), "daily date should outrank alternate number: {same_day}");
}

#[test]
fn multi_episode_range_matches_only_the_requested_range() {
    let item = tv("The Bear", 2022);
    let unit = json!({"season":2,"episode":2,"episodeEnd":3});
    assert!(identity("The.Bear.S02E02-E03.1080p.WEB-DL-GRP", &item, &unit));
    assert!(identity("The.Bear.S02E02E03.1080p.WEB-DL-GRP", &item, &unit));
    for release in [
        "The.Bear.S02E01-E02.1080p.WEB-DL-GRP",
        "The.Bear.S02E02.1080p.WEB-DL-GRP",
        "The.Bear.S02E02-E04.1080p.WEB-DL-GRP",
        "The.Bear.S03E02-E03.1080p.WEB-DL-GRP",
    ] {
        assert!(!identity(release, &item, &unit), "must reject mismatched range: {release}");
    }
}

#[test]
fn apostrophes_and_numeric_titles_match_real_names() {
    let bobs = tv("Bob's Burgers", 2011);
    let unit = json!({"season":1,"episode":2});
    assert!(identity("Bobs.Burgers.S01E02.1080p.WEB-DL-GRP", &bobs, &unit));
    assert!(identity("Bob's.Burgers.S01E02.1080p.WEB-DL-GRP", &bobs, &unit));
    let hundred = tv("The 100", 2014);
    let unit2 = json!({"season":1,"episode":1});
    assert!(identity("The.100.S01E01.1080p.WEB-DL-GRP", &hundred, &unit2));
    assert!(!identity("The.100.S01E02.1080p.WEB-DL-GRP", &hundred, &unit2));
    let emergency = tv("9-1-1", 2018);
    assert!(identity("9-1-1.S01E01.1080p.WEB-DL-GRP", &emergency, &unit2));
}

fn multi_season_manifest() -> Value {
    let mut rows = Vec::new();
    for season in 1..=3 {
        for episode in 1..=10 {
            rows.push(json!({"season": season, "episode": episode}));
        }
    }
    json!({"season": 1, "_pack": rows})
}

#[test]
fn multi_season_pack_matching_requires_full_manifest_coverage() {
    let item = tv("Severance", 2022);
    let multi = multi_season_manifest();
    let reason = "Season pack does not match the requested season";
    for release in [
        "Severance.S01-S03.1080p.ATVP.WEB-DL-FLUX",
        "Severance.S01E01-S03E10.1080p.ATVP.WEB-DL-FLUX",
        "Severance Season 1-3 Complete 1080p WEB-DL",
    ] {
        assert!(identity(release, &item, &multi), "should match multi-season pack: {release}");
    }
    for release in [
        "Severance.S01.1080p.ATVP.WEB-DL-FLUX",
        "Severance.S02.1080p.ATVP.WEB-DL-FLUX",
        "Severance.S01-S02.1080p.ATVP.WEB-DL-FLUX",
        "Severance.S01E01-S02E10.1080p.ATVP.WEB-DL-FLUX",
        "Severance.S01E01-S03E09.1080p.ATVP.WEB-DL-FLUX",
        "Severance.S01E01-S04E10.1080p.ATVP.WEB-DL-FLUX",
        "Severance.S01-S04.1080p.ATVP.WEB-DL-FLUX",
        "Severance.S01-S03.S02-S04.1080p.ATVP.WEB-DL-FLUX",
        "Severance.Complete.Series.1080p.ATVP.WEB-DL-FLUX",
        "Severance.All.Seasons.1080p.ATVP.WEB-DL-FLUX",
    ] {
        let value = assess(
            &json!({"title": release, "size": 2_000_000_000i64}),
            &item,
            &multi,
            None,
        );
        assert!(!value["identityMatches"].as_bool().unwrap_or(true), "must reject: {release}");
        assert!(
            value["reasons"].as_array().unwrap().iter().any(|r| r == reason),
            "missing explicit reason for {release}: {value}"
        );
    }
    // Single-season manifest regression: S01 accepted, S01-S02 / S01E01-S02E10 rejected.
    let single = json!({"season": 1, "_pack": (1..=10).map(|e| json!({"season": 1, "episode": e})).collect::<Vec<_>>()});
    assert!(identity("Severance.S01.1080p.ATVP.WEB-DL-FLUX", &item, &single));
    assert!(identity("Severance.S01E01-S01E10.1080p.ATVP.WEB-DL-FLUX", &item, &single));
    assert!(!identity("Severance.S01-S02.1080p.ATVP.WEB-DL-FLUX", &item, &single));
    assert!(!identity("Severance.S01E01-S02E10.1080p.ATVP.WEB-DL-FLUX", &item, &single));
}

#[test]
fn episode_matching_does_not_accept_wrong_episode_or_multis() {
    let item = tv("Sweetpea", 2024);
    let unit = json!({"season":1,"episode":1});
    assert!(identity("Sweetpea.2024.S01E01.1080p.WEB-DL-GRP", &item, &unit));
    assert!(identity("[SubsPlease] Sweetpea S01E01 (1080p)", &item, &unit));
    for release in [
        "Sweetpea.2024.S01E02.1080p.WEB-DL-GRP",
        "Sweetpea.2024.S01E01-E02.1080p.WEB-DL-GRP",
        "Sweetpea.2024.S02E01.1080p.WEB-DL-GRP",
        "Pajanimals.S01E01.Happy.Birthday.Sweetpea.Sue.720p.WEB-DL",
    ] {
        assert!(!identity(release, &item, &unit), "must reject wrong episode: {release}");
    }
}
