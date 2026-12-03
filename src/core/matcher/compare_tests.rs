use super::*;

#[test]
fn compare_name_perfect_match() {
    assert_eq!(
        compare_name(Some("me!"), Some("me!")),
        NameMatchType::Perfect
    );
}

#[test]
fn compare_name_dash_paren_equivalence() {
    // "Song - Remix" vs "Song (Remix)"
    assert_eq!(
        compare_name(Some("song - remix"), Some("song (remix)")),
        NameMatchType::VeryHigh
    );
}

#[test]
fn compare_name_no_match() {
    assert_eq!(
        compare_name(Some("completely different"), Some("another song")),
        NameMatchType::NoMatch
    );
}

#[test]
fn compare_name_matches_core_of_leading_parenthetical_title() {
    let title = "(…醉鬼阿q) (feat. 孙燕姿)";
    for query in ["醉鬼阿q", "醉鬼", "阿q", "(…醉鬼阿q)"] {
        assert_ne!(
            compare_name(Some(query), Some(title)),
            NameMatchType::NoMatch,
            "expected {query:?} to match {title:?}"
        );
    }
}

#[test]
fn compare_name_still_matches_regular_feat_suffix() {
    assert_eq!(
        compare_name(Some("ordinary song"), Some("ordinary song (feat. x)")),
        NameMatchType::VeryHigh
    );
}
