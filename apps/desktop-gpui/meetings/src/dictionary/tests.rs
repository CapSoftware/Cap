use super::*;

fn words(text: &str) -> Vec<String> {
    text.split(' ').map(str::to_string).collect()
}

fn fixed(corrector: &Corrector, text: &str) -> String {
    let mut w = words(text);
    corrector.apply_strings(&mut w);
    w.join(" ")
}

/// A realistic dictionary with ordinary-word traps.
fn realistic() -> Corrector {
    let mut entries = builtins();
    entries.extend(
        [
            "Notion",
            "Bear",
            "Linear",
            "Figma",
            "Anthropic",
            "Siobhan",
            "Kubernetes",
            "Claude",
            "Cursor",
            "Slack",
            "Zoom",
            "Vercel",
            "Supabase",
            "PlanetScale",
            "Stripe",
            "Apple",
            "Mark",
            "Will",
            "Grace",
            "Rose",
            "Hope",
            "Bill",
            "Frank",
            "Amber",
            "Kit",
            "Carl",
            "Sage",
            "Max",
        ]
        .iter()
        .map(|s| Entry::new(*s)),
    );
    entries.push(Entry::new("GPUI").with_sounds_like(&["gee pee you eye"]));
    entries.push(Entry::new("OpenAI").with_sounds_like(&["open ai"]));
    Corrector::new(&entries)
}

#[test]
fn the_product_name_is_spelled_right() {
    let c = realistic();
    assert_eq!(
        fixed(&c, "I think Kap is the best screen recording app."),
        "I think Cap is the best screen recording app."
    );
    assert_eq!(fixed(&c, "Kap, honestly."), "Cap, honestly.");
    assert_eq!(fixed(&c, "(Kapp's) new release"), "(Cap's) new release");
    assert_eq!(fixed(&c, "We moved to Capp today"), "We moved to Cap today");
    assert_eq!(fixed(&c, "KAP is great"), "Cap is great");
}

#[test]
fn ordinary_words_are_never_touched() {
    let c = realistic();
    for line in [
        "He wore a cap to the game and a kap is not a word.",
        "Put the cap back on the pen.",
        "Cape Town, Cup final, Call me, Cop show, Cab ride, Gap year.",
        "I have a notion that the bear will mark the rose with hope.",
        "Will you bill Frank? Grace is amber and sage.",
        "CAP theorem and the CAPS key stay as they are.",
        "Sell the cell. Seal it. Kind of. Cart and Kart.",
        "Kitten, Karla, Markus, Willow, Apples and Claudette.",
        "Linear algebra is linear.",
    ] {
        assert_eq!(fixed(&c, line), line, "changed: {line}");
    }
}

#[test]
fn sound_alikes_only_fold_hard_c_k_and_q() {
    let c = Corrector::new(&[
        Entry::new("Claude"),
        Entry::new("Cursor"),
        Entry::new("Karl"),
    ]);
    assert_eq!(
        fixed(&c, "Ask Klaude about Kursor"),
        "Ask Claude about Cursor"
    );
    assert_eq!(fixed(&c, "Carl said hi"), "Karl said hi");
    assert_eq!(fixed(&c, "ask klaude"), "ask klaude");
}

#[test]
fn spoken_forms_cover_several_words() {
    let c = realistic();
    assert_eq!(
        fixed(&c, "We render with gee pee you eye now."),
        "We render with GPUI now."
    );
    assert_eq!(fixed(&c, "Open AI shipped"), "OpenAI shipped");
    assert_eq!(fixed(&c, "open, ai"), "open, ai");
}

#[test]
fn already_right_and_other_spellings_stay() {
    let c = Corrector::new(&[Entry::new("Cap"), Entry::new("Kap")]);
    assert_eq!(fixed(&c, "Cap and Kap"), "Cap and Kap");
}

#[test]
fn applying_a_live_spelling_twice_does_not_expand_its_own_words() {
    for (alias, spelling) in [
        ("Fjord", "Fjord Labs"),
        ("Labs", "Fjord Labs"),
        ("Fjord", "The Fjord Labs Research Group"),
        ("Fjord", "Fjord Labs, Inc."),
    ] {
        let mut entries = Vec::new();
        assert!(learn_word(&mut entries, spelling, alias));
        let corrector = Corrector::new(&entries);
        let once = fixed(&corrector, &format!("Try {alias} and {alias}"));
        assert_eq!(once, format!("Try {spelling} and {spelling}"));
        assert_eq!(fixed(&corrector, &once), once);
        let quoted = format!("We chose “{spelling}”.");
        assert_eq!(fixed(&corrector, &quoted), quoted);
        assert_eq!(
            fixed(&corrector, &format!("{spelling} then {alias}")),
            format!("{spelling} then {spelling}")
        );
    }
}

#[test]
fn repeated_spelling_preserves_possessives_and_word_times() {
    let c = Corrector::new(&[Entry::new("Fjord Labs").with_sounds_like(&["Fjord"])]);
    let mut timed = vec![("(Fjord’s)".to_string(), 100, 500)];
    let apply = |w: &mut Vec<(String, u64, u64)>| {
        c.apply_timed(w, |w| &w.0, |_, text, s, e| (text, s, e), |w| (w.1, w.2))
    };
    assert_eq!(apply(&mut timed), 1);
    assert_eq!(apply(&mut timed), 0);
    assert_eq!(
        timed,
        [
            ("(Fjord".to_string(), 100, 300),
            ("Labs’s)".to_string(), 300, 500)
        ]
    );
    assert_eq!(fixed(&c, "Fjord labs, Fjord."), "Fjord Labs, Fjord Labs.");
}

#[test]
fn ambiguous_sound_keys_are_skipped() {
    let c = Corrector::new(&[Entry::new("Kart"), Entry::new("Cart")]);
    assert_eq!(fixed(&c, "Qart"), "Qart");
}

#[test]
fn an_exact_phrase_restores_spelling_without_correcting_the_individual_words() {
    let c = Corrector::new(&[
        Entry::new("Blue Harbor"),
        Entry::new("Open Market Analytics"),
    ]);
    assert_eq!(
        fixed(&c, "Try (blue harbor's) open market analytics."),
        "Try (Blue Harbor's) Open Market Analytics."
    );
    for unchanged in [
        "blue, harbor",
        "blue is the harbor",
        "blue HARBOUR",
        "BLUE harbor",
        "open the market",
        "open market",
        "blue. Harbor",
    ] {
        assert_eq!(fixed(&c, unchanged), unchanged);
    }
}

#[test]
fn ambiguous_forms_wait_for_an_explicit_choice() {
    let mut entries = vec![
        Entry::new("Blue Harbor").with_sounds_like(&["new harbor"]),
        Entry::new("New Arbor").with_sounds_like(&["new-harbor"]),
    ];
    for _ in 0..2 {
        assert_eq!(fixed(&Corrector::new(&entries), "new harbor"), "new harbor");
        entries.reverse();
    }
    assert!(learn(&mut entries, "New Arbor", "new harbor"));
    assert_eq!(fixed(&Corrector::new(&entries), "new harbor"), "New Arbor");
    assert!(learn(&mut entries, "Blue Harbor", "new harbor"));
    assert_eq!(
        fixed(&Corrector::new(&entries), "new harbor"),
        "Blue Harbor"
    );
}

#[test]
fn choosing_a_new_case_updates_the_existing_spelling_and_keeps_its_aliases() {
    let mut entries = builtins();
    assert!(learn(&mut entries, "CAP", "Cap"));
    assert_eq!(spellings(&entries), ["CAP"]);
    assert_eq!(
        fixed(&Corrector::new(&entries), "Cap, Kap and Capp wear a cap."),
        "CAP, CAP and CAP wear a cap."
    );
    assert!(learn(&mut entries, "Cap", "CAP"));
    assert_eq!(
        fixed(&Corrector::new(&entries), "CAP and Kapp"),
        "Cap and Cap"
    );
    assert!(learn(&mut entries, "Cap", "cap"));
    assert_eq!(
        fixed(&Corrector::new(&entries), "cap and Kapp"),
        "Cap and Cap"
    );
    assert!(!learn(&mut entries, "Cap", "cap"));
}

#[test]
fn a_full_dictionary_accepts_edits_without_evicting_other_terms() {
    let mut entries: Vec<_> = (0..MAX_ENTRIES)
        .map(|i| Entry::new(format!("Name{i}")))
        .collect();
    let before = entries.clone();
    assert!(!learn(&mut entries, "Another", "an other"));
    assert_eq!(entries, before);
    assert!(learn(&mut entries, "NAME0", "Name0"));
    assert!(learn(&mut entries, "NAME0", "name zero"));
    assert_eq!(&entries[1..], &before[1..]);
    assert_eq!(
        fixed(&Corrector::new(&entries), "Name0 and name zero"),
        "NAME0 and NAME0"
    );
}

#[test]
fn a_full_entry_cannot_steal_another_entries_alias() {
    let mut entries = vec![
        Entry::new("Altair").with_sounds_like(&["all tear"]),
        Entry::new("Alta").with_sounds_like(&["a", "b", "c", "d", "e", "f", "g", "h"]),
    ];
    assert!(!learn(&mut entries, "Alta", "all tear"));
    assert_eq!(fixed(&Corrector::new(&entries), "all tear"), "Altair");
}

#[test]
fn an_empty_dictionary_does_nothing() {
    let c = Corrector::new(&[]);
    assert!(c.is_empty());
    assert!(c.fixes(&words("Kap is here")).is_empty());
}

#[test]
fn timed_words_keep_their_times() {
    #[derive(Clone, Debug, PartialEq)]
    struct W(String, u64, u64);
    let c = realistic();
    let mut w = vec![
        W("with".into(), 0, 100),
        W("gee".into(), 100, 200),
        W("pee".into(), 200, 300),
        W("you".into(), 300, 400),
        W("eye.".into(), 400, 500),
        W("Kap".into(), 500, 700),
    ];
    let n = c.apply_timed(
        &mut w,
        |w| &w.0,
        |_, text, s, e| W(text, s, e),
        |w| (w.1, w.2),
    );
    assert_eq!(n, 2);
    assert_eq!(
        w,
        vec![
            W("with".into(), 0, 100),
            W("GPUI.".into(), 100, 500),
            W("Cap".into(), 500, 700),
        ]
    );
}

#[test]
fn normalize_merges_and_caps() {
    let entries = normalize(vec![
        Entry::new("  Cap "),
        Entry::new("cap").with_sounds_like(&["Kap", "kap", "Cap", ""]),
        Entry::new(""),
        Entry::new("Siobhan").with_sounds_like(&["shiv awn"]),
    ]);
    assert_eq!(
        entries,
        vec![
            Entry::new("Cap").with_sounds_like(&["Kap"]),
            Entry::new("Siobhan").with_sounds_like(&["shiv awn"]),
        ]
    );
    let many: Vec<Entry> = (0..300).map(|i| Entry::new(format!("t{i}"))).collect();
    assert_eq!(normalize(many).len(), MAX_ENTRIES);
}

#[test]
fn learn_adds_or_extends() {
    let mut entries = vec![Entry::new("Cap")];
    assert!(learn(&mut entries, "Cap", "Kap"));
    assert_eq!(entries, vec![Entry::new("Cap").with_sounds_like(&["Kap"])]);
    assert!(!learn(&mut entries, "cap", "kap"));
    assert!(learn(&mut entries, "Siobhan", "Shivaun"));
    assert_eq!(
        entries[1],
        Entry::new("Siobhan").with_sounds_like(&["Shivaun"])
    );
}

#[test]
fn correction_is_cheap() {
    let c = realistic();
    let line = words(
        "so I think Kap is the best screen recording app and we should ship it to everyone on Linear before Friday okay",
    );
    let started = std::time::Instant::now();
    for _ in 0..2000 {
        let mut w = line.clone();
        c.apply_strings(&mut w);
    }
    let per_line = started.elapsed() / 2000;
    assert!(
        per_line < std::time::Duration::from_millis(1),
        "{per_line:?}"
    );
}

#[test]
fn a_word_correction_only_succeeds_if_the_dictionary_can_repeat_it() {
    let mut entries = builtins();
    assert!(learn_word(&mut entries, "Fjord Labs", "Fjords"));
    assert!(learn_word(&mut entries, "Fjord Labs", "Fjords"));
    let mut full = (0..MAX_ENTRIES)
        .map(|i| Entry::new(format!("Name{i}")))
        .collect::<Vec<_>>();
    full[0].sounds_like = (0..MAX_SOUNDS_LIKE).map(|i| format!("Alias{i}")).collect();
    let before = full.clone();
    assert!(!learn_word(&mut full, "Another", "Anotherr"));
    assert!(!learn_word(&mut full, "Name0", "CompletelyDifferent"));
    assert_eq!(full, before);
}

#[test]
fn ambiguous_shorter_form_keeps_longer_sound_match() {
    let entries = vec![
        Entry::new("Cap Cloud"),
        Entry::new("Alpha").with_sounds_like(&["Kap"]),
        Entry::new("Beta").with_sounds_like(&["Kap"]),
    ];
    let c = Corrector::new(&entries);
    assert_eq!(fixed(&c, "Kap Cloud"), "Cap Cloud");
    assert_eq!(fixed(&c, "Kap"), "Kap");
}

#[test]
fn ambiguous_phrase_form_stays_unchanged_even_with_shorter_alias() {
    let entries = vec![
        Entry::new("Blue Harbor").with_sounds_like(&["new harbor"]),
        Entry::new("New Arbor").with_sounds_like(&["new-harbor"]),
        Entry::new("Nu").with_sounds_like(&["new"]),
    ];
    let c = Corrector::new(&entries);
    assert_eq!(fixed(&c, "new harbor"), "new harbor");
    assert_eq!(fixed(&c, "new tool"), "Nu tool");
}
