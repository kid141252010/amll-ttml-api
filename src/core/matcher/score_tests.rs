use super::*;
use crate::core::{
    matcher::{
        rough_match,
        test_support::make_entry,
    },
    models::{
        LyricIndexDB,
        SearchQuery,
    },
    test_utils::make_song,
};

#[test]
fn score_perfect_match() {
    let query = SearchQuery {
        track_name: Some("ME!".into()),
        artist_name: Some("Taylor Swift".into()),
        ..Default::default()
    };
    let prepared = PreparedQuery::from_search_query(&query);
    let entry = make_entry(&["ME!"], &["Taylor Swift"], &["Lover"]);
    let score = score_entry(&prepared, &entry);
    assert!(score >= MatchType::VeryHigh);
}

#[test]
fn score_global_keyword_with_artist_extraction() {
    let query = SearchQuery {
        global_keyword: Some("Taylor Swift ME!".into()),
        ..Default::default()
    };
    let prepared = PreparedQuery::from_search_query(&query);
    let entry = make_entry(&["ME!"], &["Taylor Swift"], &["Lover"]);
    let score = score_entry(&prepared, &entry);
    assert!(score >= MatchType::High);
}

#[test]
fn score_no_match() {
    let query = SearchQuery {
        track_name: Some("Completely Different Song".into()),
        ..Default::default()
    };
    let prepared = PreparedQuery::from_search_query(&query);
    let entry = make_entry(&["ME!"], &["Taylor Swift"], &["Lover"]);
    let score = score_entry(&prepared, &entry);
    assert_eq!(score, MatchType::NoMatch);
}

#[test]
fn global_search_ranks_exact_title_above_leading_parenthetical_body() {
    let db = LyricIndexDB::from_entries(vec![
        make_song(
            "parenthetical.ttml",
            200,
            &["(Intro) First Light"],
            &[],
            &[],
            &[],
            &[],
            &[],
        ),
        make_song("exact.ttml", 100, &["Intro"], &[], &[], &[], &[], &[]),
    ]);
    let query = SearchQuery {
        global_keyword: Some("Intro".into()),
        ..Default::default()
    };
    let hits = db.search_by_fields(&query);

    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].entry.track_names[0], "Intro");
    assert_eq!(hits[0].score, MatchType::Perfect);
    assert!(hits[0].score > hits[1].score);
    assert_ne!(hits[1].score, MatchType::NoMatch);
}

#[test]
fn search_matches_acoustic_version_with_extra_whitespace() {
    let entry = make_entry(
        &["Love Story (Acoustic  Version)"],
        &["Taylor Swift"],
        &["Fearless"],
    );
    for query in [
        SearchQuery {
            global_keyword: Some("Love Story (Acoustic Version)".into()),
            ..Default::default()
        },
        SearchQuery {
            track_name: Some("Love Story (Acoustic Version)".into()),
            ..Default::default()
        },
    ] {
        let prepared = PreparedQuery::from_search_query(&query);
        assert!(rough_match(&prepared, &entry));
        assert_eq!(score_entry(&prepared, &entry), MatchType::Perfect);
    }
}

#[test]
fn global_search_matches_leading_parenthetical_chinese_title_variants() {
    let entry = make_entry(
        &[
            "（……醉鬼阿Q）（feat. 孙燕姿）",
            "(......醉鬼阿Q) [feat. 孙燕姿]",
        ],
        &["孙燕姿"],
        &[],
    );

    for query in [
        "醉鬼阿Q",
        "醉鬼",
        "阿Q",
        "（……醉鬼阿Q）",
        "......醉鬼阿Q",
        "（……醉鬼阿Q）（feat. 孙燕姿）",
        "(......醉鬼阿Q) [feat. 孙燕姿]",
    ] {
        let search = SearchQuery {
            global_keyword: Some(query.to_string()),
            ..Default::default()
        };
        let prepared = PreparedQuery::from_search_query(&search);
        assert!(
            rough_match(&prepared, &entry),
            "rough filter rejected {query:?}"
        );
        assert_ne!(
            score_entry(&prepared, &entry),
            MatchType::NoMatch,
            "score rejected {query:?}"
        );
    }
}

#[test]
fn global_search_matches_leading_parenthetical_english_title() {
    let entry = make_entry(
        &["(......Drunkard Ah Q) [feat. Yanzi Sun]"],
        &["Yanzi Sun"],
        &[],
    );
    let search = SearchQuery {
        global_keyword: Some("Drunkard".to_string()),
        ..Default::default()
    };
    let prepared = PreparedQuery::from_search_query(&search);

    assert!(rough_match(&prepared, &entry));
    assert_ne!(score_entry(&prepared, &entry), MatchType::NoMatch);
}

#[test]
fn global_search_preserves_regular_feat_and_mid_title_ellipsis_matching() {
    let feat_entry = make_entry(&["Ordinary Song (feat. X)"], &[], &[]);
    let feat_search = SearchQuery {
        global_keyword: Some("Ordinary Song".to_string()),
        ..Default::default()
    };
    let feat_prepared = PreparedQuery::from_search_query(&feat_search);
    assert_ne!(score_entry(&feat_prepared, &feat_entry), MatchType::NoMatch);

    let ellipsis_entry = make_entry(&["A……B"], &[], &[]);
    let ellipsis_search = SearchQuery {
        global_keyword: Some("A......B".to_string()),
        ..Default::default()
    };
    let ellipsis_prepared = PreparedQuery::from_search_query(&ellipsis_search);
    assert!(rough_match(&ellipsis_prepared, &ellipsis_entry));
    assert_ne!(
        score_entry(&ellipsis_prepared, &ellipsis_entry),
        MatchType::NoMatch
    );
}
