use cap_project::{ProjectConfiguration, ProjectHistory};

fn project(padding: f64) -> ProjectConfiguration {
    let mut config = ProjectConfiguration::default();
    config.background.padding = padding;
    config
}

#[test]
fn history_walks_back_and_forward_and_truncates_redo() {
    let mut history = ProjectHistory::new(project(0.0));
    assert!(history.is_untouched());
    assert!(!history.can_undo());
    history.record(&project(1.0));
    history.record(&project(2.0));
    assert_eq!(history.undo().unwrap().background.padding, 1.0);
    assert_eq!(history.undo().unwrap().background.padding, 0.0);
    assert!(!history.can_undo());
    assert_eq!(history.redo().unwrap().background.padding, 1.0);
    history.record(&project(7.0));
    assert!(!history.can_redo());
    assert_eq!(history.undo().unwrap().background.padding, 1.0);
}

#[test]
fn paused_gestures_coalesce_and_unchanged_releases_record_nothing() {
    let mut history = ProjectHistory::new(project(0.0));
    history.pause();
    for padding in 1..=20 {
        history.record(&project(f64::from(padding)));
    }
    assert_eq!(history.depth(), 1);
    history.resume(&project(20.0));
    assert_eq!(history.depth(), 2);
    assert!(!history.is_paused());
    assert_eq!(history.undo().unwrap().background.padding, 0.0);

    let mut clean = ProjectHistory::new(project(0.0));
    clean.pause();
    clean.resume(&project(0.0));
    assert_eq!(clean.depth(), 1);
    assert!(!clean.can_undo());
}

#[test]
fn history_is_capped_at_a_hundred_entries() {
    let mut history = ProjectHistory::new(project(0.0));
    for padding in 0..250 {
        history.record(&project(f64::from(padding)));
    }
    assert_eq!(history.depth(), 100);
    assert!(history.can_undo());
}

#[test]
fn fold_and_step_fold_keep_boundaries() {
    let mut history = ProjectHistory::new(project(0.0));
    history.record(&project(1.0));
    history.record(&project(2.0));
    let step = history.step();
    history.record(&project(3.0));
    assert!(history.fold_step_after(step));
    assert_eq!(history.undo().unwrap().background.padding, 1.0);

    history.redo();
    assert!(!history.fold_step_after(step));

    let mut undone = ProjectHistory::new(project(0.0));
    undone.record(&project(1.0));
    undone.record(&project(2.0));
    let step = undone.step();
    undone.undo();
    undone.record(&project(3.0));
    assert!(!undone.fold_step_after(step));
}

#[test]
fn undo_entries_are_isolated_from_later_mutation() {
    let mut history = ProjectHistory::new(project(0.0));
    let mut edited = project(4.0);
    history.record(&edited);
    edited.background.padding = 9.0;
    assert_eq!(history.undo().unwrap().background.padding, 0.0);
    assert_eq!(history.redo().unwrap().background.padding, 4.0);
}

#[test]
fn amend_all_updates_every_snapshot() {
    let mut history = ProjectHistory::new(project(0.0));
    history.record(&project(1.0));
    history.record(&project(2.0));
    history.amend_all(|entry| entry.background.padding += 10.0);
    assert_eq!(history.undo().unwrap().background.padding, 11.0);
    assert_eq!(history.undo().unwrap().background.padding, 10.0);
    assert_eq!(history.redo().unwrap().background.padding, 11.0);
    assert_eq!(history.redo().unwrap().background.padding, 12.0);
}
