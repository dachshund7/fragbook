//! The shared logic over the summary of a real demo: the fixture POV demo of `fragbook-core`

use std::path::Path;

use fragbook_app::{
    describe::{Segment, describe},
    players::{Teams, class_times, main_player, round_tabs},
    timeline::{Category, TimelineFilter, player_choices},
};
use fragbook_core::{Backend, demo::analyzer::GameSummary};

fn summary() -> std::sync::Arc<GameSummary> {
    let demo =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../core/src/tests/data/demos/test_demo.dem");
    let dir = tempfile::tempdir().unwrap();
    let backend = Backend::start(
        dir.path(),
        &dir.path().join("library.db"),
        &dir.path().join("plays.db"),
        |_progress| {},
    )
    .unwrap();

    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(backend.get_demo_details(demo.to_str().unwrap()))
        .unwrap()
}

#[test]
fn test_fixture_demo() {
    let summary = summary();

    // Every highlight has a sentence
    for highlight in &summary.highlights {
        let row = describe(&highlight.event);
        assert!(!row.segments.is_empty(), "{highlight:?}");
        for segment in &row.segments {
            if let Segment::Killstreak(streak) = segment {
                assert!(*streak > 0);
            }
        }
    }

    // Hiding a category hides its highlights, and only them
    let all = TimelineFilter::default().apply(&summary);
    assert_eq!(all.len(), summary.highlights.len());
    for category in Category::ALL {
        let mut filter = TimelineFilter::default();
        filter.set_visible(category, false);
        let hidden = summary
            .highlights
            .iter()
            .filter(|highlight| Category::of(&highlight.event) == category)
            .count();
        assert_eq!(
            filter.apply(&summary).len(),
            all.len() - hidden,
            "{category:?}"
        );
    }

    // The recording player's highlights are a part of all of them
    let player = main_player(&summary).unwrap();
    assert_eq!(player.user_id, summary.local_user_id);
    let mut filter = TimelineFilter::default();
    filter.players = vec![player.user_id];
    let shown = filter.apply(&summary).len();
    assert!(0 < shown && shown < all.len());

    let teams = Teams::of(&summary);
    assert_eq!(
        teams.blue.len() + teams.red.len() + teams.others.len(),
        summary.players.len()
    );
    assert_eq!(player_choices(&summary).len(), summary.players.len());
    let times = class_times(player, summary.interval_per_tick);
    let total: f64 = times.iter().map(|time| time.fraction).sum();
    assert!(total > 0.9 && total <= 1.0 + 1e-9, "{total}");
    assert_eq!(
        round_tabs(&summary, player).len(),
        summary.num_rounds as usize
    );
}
