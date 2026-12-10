use std::sync::Mutex;

#[derive(Default)]
struct Visibility {
    guards: usize,
    cleared: u64,
    generation: u64,
}

static VISIBILITY: Mutex<Visibility> = Mutex::new(Visibility {
    guards: 0,
    cleared: 0,
    generation: 0,
});

#[must_use]
pub struct HiddenKeyboardInput<'a>(&'a Mutex<Visibility>);

pub fn hide_keyboard_input() -> HiddenKeyboardInput<'static> {
    hide(&VISIBILITY)
}

fn hide(visibility: &Mutex<Visibility>) -> HiddenKeyboardInput<'_> {
    let mut state = visibility.lock().unwrap();
    state.guards += 1;
    state.generation = state.generation.wrapping_add(1);
    HiddenKeyboardInput(visibility)
}

impl Drop for HiddenKeyboardInput<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap().guards -= 1;
    }
}

#[derive(Default)]
pub(super) struct KeyboardPoll {
    generation: Option<u64>,
}

impl KeyboardPoll {
    pub(super) fn sample<T>(&mut self, read: impl FnOnce() -> Vec<T>) -> Option<Vec<T>> {
        self.sample_with(&VISIBILITY, read)
    }

    fn sample_with<T>(
        &mut self,
        visibility: &Mutex<Visibility>,
        read: impl FnOnce() -> Vec<T>,
    ) -> Option<Vec<T>> {
        let generation = {
            let state = visibility.lock().unwrap();
            self.generation.get_or_insert(state.cleared);
            if state.guards != 0 {
                return None;
            }
            state.generation
        };
        let keys = read();
        let mut state = visibility.lock().unwrap();
        // X11 can answer after a whole prompt has opened and closed. Only a
        // later, uninterrupted all-up sample can clear held private keys.
        if state.guards != 0 || state.generation != generation {
            return None;
        }
        if self.generation != Some(generation) {
            if keys.is_empty() {
                self.generation = Some(generation);
                state.cleared = generation;
            }
            return None;
        }
        Some(keys)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suppresses_overlapping_prompts_until_all_keys_are_released() {
        let state = Mutex::new(Visibility::default());
        let mut poll = KeyboardPoll::default();
        assert_eq!(poll.sample_with(&state, || vec![1]), Some(vec![1]));
        let first = hide(&state);
        let second = hide(&state);
        drop(first);
        assert_eq!(
            poll.sample_with::<u8>(&state, || panic!("private poll")),
            None
        );
        drop(second);
        for keys in [vec![2, 3], vec![3], vec![3, 4], vec![]] {
            assert_eq!(poll.sample_with(&state, || keys), None);
        }
        assert_eq!(poll.sample_with(&state, || vec![5]), Some(vec![5]));
    }

    #[test]
    fn a_whole_prompt_inside_a_poll_invalidates_even_an_empty_reply() {
        let state = Mutex::new(Visibility::default());
        let mut poll = KeyboardPoll::default();
        for reply in [vec![1], vec![]] {
            assert_eq!(
                poll.sample_with(&state, || {
                    std::thread::scope(|scope| {
                        scope.spawn(|| drop(hide(&state)));
                    });
                    reply
                }),
                None
            );
            assert_eq!(poll.sample_with(&state, || vec![1]), None);
            assert_eq!(poll.sample_with::<u8>(&state, Vec::new), None);
            assert_eq!(poll.sample_with(&state, || vec![2]), Some(vec![2]));
        }
    }

    #[test]
    fn new_recorders_inherit_only_an_uninterrupted_release() {
        let state = Mutex::new(Visibility::default());
        let mut first = KeyboardPoll::default();
        let mut second = KeyboardPoll::default();
        drop(hide(&state));
        assert_eq!(first.sample_with(&state, || vec![1]), None);
        assert_eq!(second.sample_with(&state, || vec![1]), None);
        assert_eq!(first.sample_with::<u8>(&state, Vec::new), None);
        assert_eq!(second.sample_with(&state, || vec![1]), None);
        let mut third = KeyboardPoll::default();
        assert_eq!(third.sample_with(&state, || vec![2]), Some(vec![2]));
        drop(hide(&state));
        let mut fourth = KeyboardPoll::default();
        assert_eq!(fourth.sample_with(&state, || vec![3]), None);
    }

    #[test]
    fn interrupted_prompt_protects_existing_and_restarted_recorders() {
        let state = Mutex::new(Visibility::default());
        let mut original = KeyboardPoll::default();
        let mut interrupted = None;
        assert_eq!(
            original.sample_with(&state, || {
                interrupted = Some(hide(&state));
                vec![1]
            }),
            None
        );
        let mut restarted = KeyboardPoll::default();
        assert_eq!(restarted.sample_with(&state, || vec![1]), None);
        drop(interrupted);
        for poll in [&mut original, &mut restarted] {
            assert_eq!(poll.sample_with(&state, || vec![1]), None);
            assert_eq!(poll.sample_with::<u8>(&state, Vec::new), None);
            assert_eq!(poll.sample_with(&state, || vec![2]), Some(vec![2]));
        }
    }
}
