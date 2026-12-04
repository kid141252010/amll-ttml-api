use super::*;

#[test]
fn compare_name_perfect_match() {
    assert_eq!(
        compare_name(Some("me!"), Some("me!")),
        NameMatchType::Perfect
    );
}

#[test]
fn compare_name_caps_leading_parenthetical_body_matches_below_perfect() {
    for (left, right) in [
        ("(intro) first light", "intro"),
        ("intro", "(intro) first light"),
        ("(intro) first light", "(intro) last light"),
        ("(intro) last light", "(intro) first light"),
    ] {
        let score = compare_name(Some(left), Some(right));
        assert_ne!(score, NameMatchType::NoMatch);
        assert!(
            (score as u8) < NameMatchType::Perfect as u8,
            "derived match for {left:?} and {right:?} must stay below Perfect"
        );
    }
}

#[test]
fn compare_name_preserves_perfect_for_exact_full_titles() {
    for title in ["intro", "(intro) first light"] {
        assert_eq!(
            compare_name(Some(title), Some(title)),
            NameMatchType::Perfect
        );
    }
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
