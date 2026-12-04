//! The shared logic over the summary of a real demo: the fixture POV demo of `fragbook-core`

use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::Arc,
};

use fragbook_app::{
    describe::{Segment, describe},
    players::{Column, Sort, Teams, class_times, main_player, round_tabs},
    query::quote_value,
    timeline::{Category, TimelineFilter, involved_players, player_choices, search_texts},
};
use fragbook_core::{
    Backend,
    demo::{
        Demo,
        analyzer::{GameSummary, Highlight, HighlightPlayerSnapshot, UserId},
    },
    library::{Folder, Listing, ParsedPlayers, found_highlights, kill_names},
    search::{Class, Query, fold, kill_name},
};

/// The fixture demo's header data and summary
fn load() -> (Arc<Demo>, Arc<GameSummary>) {
    let demo =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../core/src/tests/data/demos/test_demo.dem");
    let path = demo.to_str().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let backend = Backend::start(
        dir.path(),
        &dir.path().join("library.db"),
        &dir.path().join("plays.db"),
        |_progress| {},
    )
    .unwrap();

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let demo = runtime.block_on(backend.get_demo(path.to_owned())).unwrap();
    let (summary, _stamp) = runtime.block_on(backend.get_demo_details(path)).unwrap();
    (demo, summary)
}

#[test]
fn test_fixture_demo() {
    let (_demo, summary) = load();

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
    let texts = search_texts(&summary);
    let all = TimelineFilter::default().apply(&summary, &[], &texts);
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
            filter.apply(&summary, &[], &texts).len(),
            all.len() - hidden,
            "{category:?}"
        );
    }

    // The recording player's highlights are a part of all of them
    let player = main_player(&summary).unwrap();
    assert_eq!(player.user_id, summary.local_user_id);
    let mut filter = TimelineFilter::default();
    filter.set_player_picked(player.user_id, true);
    // Each names them, under the ID they had before a reconnect too, or nobody, as a round's end
    // does: none is of `<unknown>` alone, as a server plugin's chat is
    for index in filter.apply(&summary, &[], &texts) {
        let highlight = &summary.highlights.get(index).unwrap().event;
        let involved = involved_players(highlight);
        assert!(
            involved.is_empty()
                || involved.iter().any(|snapshot| {
                    summary
                        .aliases
                        .get(&snapshot.user_id)
                        .unwrap_or(&snapshot.user_id)
                        == &player.user_id
                }),
            "{highlight:?}"
        );
    }
    let shown = filter.apply(&summary, &[], &texts).len();
    assert!(0 < shown && shown < all.len());

    let teams = Teams::of(&summary, Sort::default());
    assert_eq!(
        teams.blue.len() + teams.red.len() + teams.others.len(),
        summary.players.len()
    );
    // Each column sorts both teams by it, either way, with the same players
    for column in [Column::Name].into_iter().chain(Column::NUMBERS) {
        let sort = Sort::default().clicked(column);
        for sort in [sort, sort.clicked(column)] {
            let sorted = Teams::of(&summary, sort);
            for (team, players) in [(&sorted.blue, &teams.blue), (&sorted.red, &teams.red)] {
                let values = team.iter().map(|player| column.value(&player.scoreboard));
                let in_order = if sort.descending {
                    values.rev().is_sorted()
                } else {
                    values.is_sorted()
                };
                assert!(in_order, "{sort:?}");
                // Sorted again, as it is
                let mut again = team.clone();
                sort.sort(&mut again);
                assert!(
                    again.iter().zip(team).all(|(a, b)| std::ptr::eq(*a, *b)),
                    "{sort:?}"
                );
                let mut ids: Vec<_> = team.iter().map(|player| player.user_id).collect();
                let mut before: Vec<_> = players.iter().map(|player| player.user_id).collect();
                ids.sort_unstable();
                before.sort_unstable();
                assert_eq!(ids, before, "{sort:?}");
            }
        }
    }
    // The menu's groups have every player once
    let offered: usize = player_choices(&summary)
        .iter()
        .map(|group| group.players.len())
        .sum();
    assert_eq!(offered, summary.players.len());
    let times = class_times(player, summary.interval_per_tick);
    let total: f64 = times.iter().map(|time| time.fraction).sum();
    assert!(total > 0.9 && total <= 1.0 + 1e-9, "{total}");
    assert_eq!(
        round_tabs(&summary, player).len(),
        summary.num_rounds as usize
    );
}

/// What a search of chat or kills finds on the timeline is each highlight that has it, of the
/// players of the summary
#[test]
fn test_the_highlights_a_search_found() {
    let (demo, summary) = load();
    let players = ParsedPlayers::new(&summary);
    let found = |query: &str| {
        let listing = Listing {
            query: Query::parse(query),
            folder: Folder::default(),
            played: false,
        };
        found_highlights(&listing, &demo, &players, 0)
    };
    let known: HashSet<UserId> = summary
        .players
        .iter()
        .map(|player| player.user_id)
        .collect();
    let is_known = |snapshot: &HighlightPlayerSnapshot| {
        let user_id = summary
            .aliases
            .get(&snapshot.user_id)
            .copied()
            .unwrap_or(snapshot.user_id);
        known.contains(&user_id)
    };

    // The warm-up before the match
    let first_warm_up = summary
        .warm_ups
        .first()
        .map(|warm_up| (warm_up.start, warm_up.end));
    assert_eq!(first_warm_up, Some((0u32.into(), 41_454u32.into())));

    // Each line, by what it says
    let mut lines: HashMap<String, Vec<usize>> = HashMap::new();
    let mut icons: HashMap<&str, Vec<usize>> = HashMap::new();
    for (index, highlight) in summary.highlights.iter().enumerate() {
        match &highlight.event {
            Highlight::ChatMessage { sender, text }
                if is_known(sender) && !fold(text).is_empty() =>
            {
                lines.entry(fold(text)).or_default().push(index);
            }
            Highlight::Kill {
                killer,
                victim,
                kill_icon,
                feign: false,
                ..
            } if is_known(killer)
                && killer.user_id != victim.user_id
                // Whose kills count for no kind of kill
                && !summary.in_warm_up(highlight.tick) =>
            {
                icons.entry(kill_icon).or_default().push(index);
            }
            _ => {}
        }
    }
    assert!(!lines.is_empty() && !icons.is_empty());
    for (line, highlights) in &lines {
        assert_eq!(
            &found(&format!("chat:={}", quote_value(line))),
            highlights,
            "{line}"
        );
    }
    // At least the kills with the icon, as a kill's weapon or item can be named the same, and
    // none in a warm-up
    for (icon, highlights) in &icons {
        let found = found(&format!("kill:={}", quote_value(&kill_name(icon))));
        assert!(
            highlights.iter().all(|index| found.contains(index)),
            "{icon}"
        );
        assert!(found.iter().all(|&index| {
            let highlight = &summary.highlights[index];
            matches!(highlight.event, Highlight::Kill { .. }) && !summary.in_warm_up(highlight.tick)
        }));
    }
}

/// The timeline's search for a kind of kill shows every kill that `kill:` finds of it, as the
/// search finds it on the timeline
#[test]
fn test_the_timeline_finds_what_kill_finds() {
    let (demo, summary) = load();
    let players = ParsedPlayers::new(&summary);
    let texts = search_texts(&summary);
    let mut names: Vec<String> = summary
        .highlights
        .iter()
        .flat_map(|highlight| kill_names(&highlight.event))
        // A victim's class, by its short names too
        .chain(Class::ALL.iter().flat_map(|class| {
            std::iter::once(class.name())
                .chain(class.aliases().iter().copied())
                .map(ToOwned::to_owned)
        }))
        .collect();
    names.sort_unstable();
    names.dedup();
    assert!(names.len() > Class::ALL.len());

    for name in &names {
        let listing = Listing {
            query: Query::parse(&format!("kill:{}", quote_value(name))),
            folder: Folder::default(),
            played: false,
        };
        let found = found_highlights(&listing, &demo, &players, 0);
        let mut filter = TimelineFilter::default();
        filter.text.clone_from(name);
        let shown = filter.apply(&summary, &[], &texts);
        assert!(
            found.iter().all(|index| shown.contains(index)),
            "{name}: {found:?} found, {shown:?} shown"
        );
    }
}
