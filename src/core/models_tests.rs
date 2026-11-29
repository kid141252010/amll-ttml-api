use super::*;
use crate::core::test_utils::make_song;

#[test]
fn lyric_source_conversion_and_serialization() {
    for (source, name) in [
        (LyricSource::Private, "private"),
        (LyricSource::TtmlHub, "ttml-hub"),
        (LyricSource::AmLyrics, "am-lyrics"),
        (LyricSource::AmllDb, "amll-db"),
    ] {
        assert_eq!(source.as_str(), name);
        assert_eq!(LyricSource::from(name), source);
        assert_eq!(serde_json::to_value(source).unwrap(), name);
        assert_eq!(
            serde_json::from_value::<LyricSource>(serde_json::json!(name)).unwrap(),
            source
        );
    }
    assert_eq!(LyricSource::from("public"), LyricSource::AmllDb);
    assert_eq!(
        serde_json::from_str::<LyricSource>(r#""public""#).unwrap(),
        LyricSource::AmllDb
    );
    assert_eq!(LyricSource::from("bogus"), LyricSource::AmllDb);
    assert_eq!(LyricSource::from(""), LyricSource::AmllDb);
    assert_eq!(LyricSource::Private.rank(), 0);
    assert_eq!(LyricSource::TtmlHub.rank(), 1);
    assert_eq!(LyricSource::AmLyrics.rank(), 1);
    assert_eq!(LyricSource::AmllDb.rank(), 2);
    assert!(LyricSource::Private.rank() < LyricSource::TtmlHub.rank());
    assert_eq!(LyricSource::TtmlHub.rank(), LyricSource::AmLyrics.rank());
    assert!(LyricSource::AmLyrics.rank() < LyricSource::AmllDb.rank());
}

#[test]
fn from_entries_empty() {
    let index = LyricIndexDB::from_entries(Vec::new());
    assert!(index.entries.is_empty());
    assert!(index.id_idx.is_empty());
    assert!(index.spotify_idx.is_empty());
}

#[test]
fn from_entries_builds_platform_indices() {
    let index = LyricIndexDB::from_entries(vec![
        make_song(
            "a.ttml",
            1,
            &["Song A"],
            &["Artist X"],
            &["111"],
            &["sp1"],
            &[],
            &[],
        ),
        make_song(
            "b.ttml",
            2,
            &["Song B"],
            &["Artist Y"],
            &[],
            &["sp1"],
            &[],
            &[],
        ),
    ]);

    let mut spotify_hits = index.spotify_idx.get("sp1").cloned().unwrap_or_default();
    spotify_hits.sort_unstable();
    assert_eq!(spotify_hits, vec![0, 1]);

    assert_eq!(index.ncm_idx.get("111").cloned(), Some(vec![0]));
    assert_eq!(index.entries.len(), 2);
}

#[test]
fn from_entries_id_collision_last_wins() {
    let a = make_song("a.ttml", 1, &["Song A"], &["Artist X"], &[], &[], &[], &[]);
    let mut b = make_song("b.ttml", 2, &["Song B"], &["Artist Y"], &[], &[], &[], &[]);
    b.id = a.id;
    let colliding_id = b.id;

    let index = LyricIndexDB::from_entries(vec![a, b]);
    assert_eq!(index.id_idx.get(&colliding_id), Some(&1));
}
