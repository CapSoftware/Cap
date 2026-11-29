//! Windows: which output a meeting's computer audio is read from. A call app
//! can play to an output that is not the default (Teams, Zoom and browser
//! calls play to the default communications device, often a headset, while
//! the speakers stay the default), and the default output's loopback then
//! hears nothing of the call. The call app is the program that records the
//! microphone; when everything it plays goes to one output other than the
//! default, that output is followed. Otherwise the default output is kept,
//! exactly as before. The rule is Linux's (`capture/sink.rs`): music playing
//! elsewhere is never taken for the call.
//!
//! A browser keeps silent streams open (a page's audio context plays to the
//! default output even when the call itself goes to a headset), so once the
//! call app is heard, only the outputs it is heard on count. While it is
//! silent everywhere the last such choice stands.

use std::collections::HashMap;

/// An audio session as the audio system lists it on one endpoint.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Session {
    /// The endpoint (device) id.
    pub endpoint: String,
    pub pid: u32,
    /// A stream of the session is running (not only opened before).
    pub active: bool,
    /// Sound came out of the session in one of the last few looks.
    pub heard: bool,
}

/// A running process: its parent and lowercase executable file name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Proc {
    pub parent: u32,
    pub exe: String,
}

/// How far up the process tree a call app's helpers are looked for (an app,
/// its embedded browser, that browser's audio service).
const DEPTH: usize = 6;

fn chain(pid: u32, procs: &HashMap<u32, Proc>) -> Vec<u32> {
    let mut out = vec![pid];
    let mut at = pid;
    while out.len() <= DEPTH {
        let Some(parent) = procs.get(&at).map(|p| p.parent) else {
            break;
        };
        if parent == 0 || out.contains(&parent) {
            break;
        }
        out.push(parent);
        at = parent;
    }
    out
}

/// Programs that start other programs for a person (the shell, terminals,
/// the system's service hosts): two apps they both started stay two apps.
const LAUNCHERS: &[&str] = &[
    "explorer.exe",
    "svchost.exe",
    "services.exe",
    "wininit.exe",
    "winlogon.exe",
    "userinit.exe",
    "sihost.exe",
    "runtimebroker.exe",
    "taskhostw.exe",
    "cmd.exe",
    "powershell.exe",
    "pwsh.exe",
    "windowsterminal.exe",
    "openconsole.exe",
    "conhost.exe",
];

/// Whether two processes are one app: the same process, or the nearest
/// process that is or started both (one of them, when one started the other)
/// is an app itself (an app and its helpers, such as its embedded browser's
/// audio service). A launcher (the shell, a terminal) never joins two apps,
/// not even the apps it started itself.
fn same_app(a: u32, b: u32, procs: &HashMap<u32, Proc>) -> bool {
    if a == b {
        return true;
    }
    let (up_a, up_b) = (chain(a, procs), chain(b, procs));
    // The nearest process that is or started both: one of the two when one
    // started the other. A launcher there joins nothing (everything a person
    // opens from the taskbar is started by the shell).
    let Some(common) = up_a.iter().find(|pid| up_b.contains(pid)) else {
        return false;
    };
    procs
        .get(common)
        .map(|p| p.exe.as_str())
        .is_some_and(|exe| !exe.is_empty() && !LAUNCHERS.contains(&exe))
}

/// The sessions the calling apps (the programs recording the microphone)
/// play. `ours` is Cap's own process, whose sessions (its sounds, its own
/// recording) never count; process 0 is the system sounds. `None` when no
/// one is recording the microphone.
fn call_sessions<'a>(
    playing: &'a [Session],
    recording: &[Session],
    procs: &HashMap<u32, Proc>,
    ours: u32,
) -> Option<Vec<&'a Session>> {
    let foreign = |s: &&Session| s.active && s.pid != 0 && s.pid != ours;
    let callers: Vec<u32> = recording.iter().filter(foreign).map(|s| s.pid).collect();
    if callers.is_empty() {
        return None;
    }
    Some(
        playing
            .iter()
            .filter(foreign)
            .filter(|s| callers.iter().any(|c| same_app(s.pid, *c, procs)))
            .collect(),
    )
}

/// One process can play several things: a browser plays every tab from one
/// audio service, so a music tab on the speakers and a call on a headset
/// share it. Only when all of them go to one output other than the default
/// is that output followed.
fn only_output(sessions: &[&Session], default: Option<&str>) -> Option<String> {
    let mut outputs: Vec<&str> = sessions.iter().map(|s| s.endpoint.as_str()).collect();
    outputs.sort_unstable();
    outputs.dedup();
    match outputs.as_slice() {
        [only] if Some(*only) != default => Some((*only).to_string()),
        _ => None,
    }
}

/// The output a call is followed to, as one look saw it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Followed {
    pub endpoint: String,
    /// The process whose tree plays everything the call app plays there.
    pub call: Option<u32>,
    /// Every process with a session on that output.
    pub on_output: Vec<u32>,
    /// Processes playing on other outputs right now (not Cap, not the
    /// system sounds).
    pub elsewhere: Vec<u32>,
    /// `call` or a process it started is heard on another output too.
    /// Reading the call's process tree would then take that output in.
    pub call_elsewhere: bool,
}

/// [`Followed`] for `endpoint`, from the same look the choice came from.
pub fn followed(
    endpoint: &str,
    playing: &[Session],
    recording: &[Session],
    procs: &HashMap<u32, Proc>,
    ours: u32,
) -> Followed {
    let call = call_sessions(playing, recording, procs, ours)
        .and_then(|sessions| call_root(&pids_on(endpoint, sessions.into_iter()), procs));
    let mut elsewhere: Vec<u32> = playing
        .iter()
        .filter(|s| s.endpoint != endpoint && s.active && s.pid != 0 && s.pid != ours)
        .map(|s| s.pid)
        .collect();
    elsewhere.sort_unstable();
    elsewhere.dedup();
    // Heard there, not only open: a browser keeps a silent stream open on
    // the default output while its call plays elsewhere.
    let call_elsewhere = call.is_some_and(|root| {
        playing.iter().any(|s| {
            s.endpoint != endpoint
                && s.heard
                && s.pid != 0
                && s.pid != ours
                && chain(s.pid, procs).contains(&root)
        })
    });
    Followed {
        endpoint: endpoint.to_string(),
        call,
        on_output: pids_on(endpoint, playing.iter()),
        elsewhere,
        call_elsewhere,
    }
}

fn pids_on<'a>(endpoint: &str, sessions: impl Iterator<Item = &'a Session>) -> Vec<u32> {
    let mut pids: Vec<u32> = sessions
        .filter(|s| s.endpoint == endpoint)
        .map(|s| s.pid)
        .collect();
    pids.sort_unstable();
    pids.dedup();
    pids
}

/// One process whose tree holds all of `pids`: the only one, or the nearest
/// process that started them all when that is an app (never a launcher).
fn call_root(pids: &[u32], procs: &HashMap<u32, Proc>) -> Option<u32> {
    match pids {
        [] => None,
        [only] => Some(*only),
        [first, rest @ ..] => {
            let others: Vec<Vec<u32>> = rest.iter().map(|pid| chain(*pid, procs)).collect();
            let root = chain(*first, procs)
                .into_iter()
                .find(|pid| others.iter().all(|up| up.contains(pid)))?;
            procs
                .get(&root)
                .map(|p| p.exe.as_str())
                .is_some_and(|exe| !exe.is_empty() && !LAUNCHERS.contains(&exe))
                .then_some(root)
        }
    }
}

/// A session is heard when its peak is above this (about -60 dBFS): a
/// silent stream kept open plays exact zeros.
pub(crate) const AUDIBLE_PEAK: f32 = 0.001;

/// How long a session counts as heard after its last sound, so pauses
/// between words are bridged. It counts as heard from the first look its
/// peak is above [`AUDIBLE_PEAK`].
pub(crate) const HEARD_FOR_MS: u64 = 6_000;

/// When each playing session (endpoint, process) was last heard.
#[derive(Debug, Default)]
pub(crate) struct Heard {
    at: HashMap<(String, u32), u64>,
    look_ms: u64,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl Heard {
    /// Starts a look at `now_ms`: sessions not heard for a while are
    /// forgotten.
    pub(crate) fn next_look(&mut self, now_ms: u64) {
        self.look_ms = now_ms;
        self.at
            .retain(|_, at| now_ms.saturating_sub(*at) < HEARD_FOR_MS);
    }

    /// One session's peak in this look (`None`: not read); whether it counts
    /// as heard.
    pub(crate) fn note(&mut self, endpoint: &str, pid: u32, peak: Option<f32>) -> bool {
        let key = (endpoint.to_string(), pid);
        if peak.is_some_and(|peak| peak > AUDIBLE_PEAK) {
            self.at.insert(key.clone(), self.look_ms);
        }
        self.at.contains_key(&key)
    }

    /// Heard in this very look.
    pub(crate) fn now(&self, endpoint: &str, pid: u32) -> bool {
        self.at.get(&(endpoint.to_string(), pid)) == Some(&self.look_ms)
    }
}

/// The process tree, read again only when the set of processes it is asked
/// about changes: reading it is the dearest part of a look.
#[derive(Debug, Default)]
pub(crate) struct ProcsCache {
    key: Option<Vec<u32>>,
    tree: HashMap<u32, Proc>,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl ProcsCache {
    pub(crate) fn get(
        &mut self,
        pids: impl IntoIterator<Item = u32>,
        read: impl FnOnce() -> HashMap<u32, Proc>,
    ) -> &HashMap<u32, Proc> {
        let mut key: Vec<u32> = pids.into_iter().collect();
        key.sort_unstable();
        key.dedup();
        if self.key.as_ref() != Some(&key) {
            self.tree = read();
            self.key = Some(key);
        }
        &self.tree
    }
}

/// What a process loopback reads, for telling whether it should be hearing
/// something: everything but a screen reader's process tree, or only a
/// call's process tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Meant {
    AllBut(u32),
    Tree(u32),
}

/// Whether a process heard in one look (`heard`, without Cap and the system
/// sounds) is one `meant` reads. `procs` is asked for only when a process
/// other than the root itself was heard.
pub(crate) fn meant_audible(
    heard: &[u32],
    meant: Meant,
    procs: impl FnOnce() -> HashMap<u32, Proc>,
) -> bool {
    let (root, inside) = match meant {
        Meant::AllBut(reader) => (reader, false),
        Meant::Tree(call) => (call, true),
    };
    if heard.contains(&root) && inside {
        return true;
    }
    let others: Vec<u32> = heard.iter().copied().filter(|pid| *pid != root).collect();
    if others.is_empty() {
        return false;
    }
    let procs = procs();
    others
        .iter()
        .any(|pid| chain(*pid, &procs).contains(&root) == inside)
}

/// The output to loop back from one look, or `None` for the default output,
/// remembering what the call app was last heard on.
#[derive(Debug, Default)]
pub struct Chooser {
    /// The choice made the last time the call app was heard, while the same
    /// call goes on.
    heard: Option<Option<String>>,
}

impl Chooser {
    pub fn choose(
        &mut self,
        default: Option<&str>,
        playing: &[Session],
        recording: &[Session],
        procs: &HashMap<u32, Proc>,
        ours: u32,
    ) -> Option<String> {
        let Some(sessions) = call_sessions(playing, recording, procs, ours) else {
            self.heard = None;
            return None;
        };
        let heard: Vec<&Session> = sessions.iter().copied().filter(|s| s.heard).collect();
        if !heard.is_empty() {
            let choice = only_output(&heard, default);
            self.heard = Some(choice.clone());
            return choice;
        }
        // Silent everywhere: the last heard choice, while the call app still
        // plays to that output.
        match &self.heard {
            Some(None) => None,
            Some(Some(id)) if sessions.iter().any(|s| &s.endpoint == id) => Some(id.clone()),
            _ => only_output(&sessions, default),
        }
    }

    /// Nothing plays anywhere but the default output: a new call starts afresh.
    pub fn reset(&mut self) {
        self.heard = None;
    }
}

/// How many looks in a row may reuse the previous look's read of who records
/// (reading the microphone's users is a large part of a look).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) const RECORDING_REUSE_LOOKS: u32 = 4;

/// What plays in one look, to compare between looks: endpoint, process and
/// whether its stream runs. Whether it was heard is left out: that follows the
/// sound, not who plays.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn playing_key(playing: &[Session]) -> Vec<(String, u32, bool)> {
    let mut key: Vec<_> = playing
        .iter()
        .map(|s| (s.endpoint.clone(), s.pid, s.active))
        .collect();
    key.sort();
    key.dedup();
    key
}

/// Whether a look may reuse the previous look's read of who records: only
/// while that look recognised a call, what plays is the same, and the read was
/// reused fewer than [`RECORDING_REUSE_LOOKS`] times in a row. With no call
/// recognised the microphone's users are read every look, so a program that
/// starts recording (a call joined after hold music) is seen at once.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn reuse_recording(
    call_recognised: bool,
    was: &[(String, u32, bool)],
    now: &[(String, u32, bool)],
    reused: u32,
) -> bool {
    call_recognised && was == now && reused < RECORDING_REUSE_LOOKS
}

/// [`Chooser::choose`] with nothing heard before.
#[cfg(test)]
pub fn choose(
    default: Option<&str>,
    playing: &[Session],
    recording: &[Session],
    procs: &HashMap<u32, Proc>,
    ours: u32,
) -> Option<String> {
    Chooser::default().choose(default, playing, recording, procs, ours)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_records_is_reused_only_while_a_call_is_recognised_and_nothing_changed() {
        let session = |endpoint: &str, pid: u32, active: bool, heard: bool| Session {
            endpoint: endpoint.into(),
            pid,
            active,
            heard,
        };
        let a = playing_key(&[
            session("out2", 7, true, true),
            session("out1", 3, true, false),
        ]);
        // Only the sound changed: the same key.
        let b = playing_key(&[
            session("out1", 3, true, true),
            session("out2", 7, true, false),
        ]);
        assert_eq!(a, b);
        assert!(reuse_recording(true, &a, &b, 0));
        assert!(reuse_recording(true, &a, &b, RECORDING_REUSE_LOOKS - 1));
        assert!(
            !reuse_recording(true, &a, &b, RECORDING_REUSE_LOOKS),
            "read again after a few looks"
        );
        assert!(
            !reuse_recording(false, &a, &b, 0),
            "no call recognised: read every look"
        );
        let started = playing_key(&[
            session("out1", 3, true, false),
            session("out2", 9, true, false),
        ]);
        assert!(!reuse_recording(true, &a, &started, 0), "another program plays");
        let stopped = playing_key(&[
            session("out1", 3, false, false),
            session("out2", 7, true, false),
        ]);
        assert!(!reuse_recording(true, &a, &stopped, 0), "a stream stopped");
    }

    const SPEAKERS: &str = "{0.0.0.00000000}.{speakers}";
    const HEADSET: &str = "{0.0.0.00000000}.{headset}";
    const HEADSET_MIC: &str = "{0.0.1.00000000}.{headset-mic}";
    const OURS: u32 = 900;

    fn session(endpoint: &str, pid: u32) -> Session {
        Session {
            endpoint: endpoint.into(),
            pid,
            active: true,
            heard: false,
        }
    }

    fn heard(endpoint: &str, pid: u32) -> Session {
        Session {
            heard: true,
            ..session(endpoint, pid)
        }
    }

    fn procs(list: &[(u32, u32, &str)]) -> HashMap<u32, Proc> {
        list.iter()
            .map(|(pid, parent, exe)| {
                (
                    *pid,
                    Proc {
                        parent: *parent,
                        exe: exe.to_string(),
                    },
                )
            })
            .collect()
    }

    #[test]
    fn a_call_on_the_communications_device_is_followed() {
        // A browser call: the audio service both records and plays.
        let playing = [session(HEADSET, 4100)];
        let recording = [session(HEADSET_MIC, 4100)];
        assert_eq!(
            choose(Some(SPEAKERS), &playing, &recording, &HashMap::new(), OURS),
            Some(HEADSET.into())
        );
    }

    #[test]
    fn the_followed_output_names_the_call_and_everyone_playing_there() {
        // A call in the browser's audio service (4100, under chrome 4000) on
        // the headset, a reader (700) speaking there too, music (800) on
        // the speakers.
        let playing = [
            session(HEADSET, 4100),
            session(HEADSET, 700),
            session(SPEAKERS, 800),
        ];
        let recording = [session(HEADSET_MIC, 4000)];
        let tree = procs(&[
            (4000, 1, "chrome.exe"),
            (4100, 4000, "chrome.exe"),
            (700, 1, "nvda.exe"),
            (800, 1, "music.exe"),
        ]);
        assert_eq!(
            followed(HEADSET, &playing, &recording, &tree, OURS),
            Followed {
                endpoint: HEADSET.into(),
                call: Some(4100),
                on_output: vec![700, 4100],
                elsewhere: vec![800],
                call_elsewhere: false,
            }
        );
        // The call on the default output with music on the headset: the
        // music is elsewhere.
        let playing = [
            session(SPEAKERS, 4100),
            session(SPEAKERS, 700),
            session(HEADSET, 800),
        ];
        let there = followed(SPEAKERS, &playing, &recording, &tree, OURS);
        assert_eq!((there.call, there.elsewhere), (Some(4100), vec![800]));
        // Two processes of the call app there: the app that started both.
        let playing = [session(HEADSET, 4100), session(HEADSET, 4200)];
        let tree = procs(&[
            (4000, 1, "teams.exe"),
            (4100, 4000, "webview.exe"),
            (4200, 4000, "webview.exe"),
        ]);
        let recording = [session(HEADSET_MIC, 4000)];
        assert_eq!(
            followed(HEADSET, &playing, &recording, &tree, OURS).call,
            Some(4000)
        );
        // Started only by the shell: no one process holds the call.
        let tree = procs(&[
            (1, 0, "explorer.exe"),
            (4100, 1, "a.exe"),
            (4200, 1, "b.exe"),
        ]);
        let recording = [session(HEADSET_MIC, 4100), session(HEADSET_MIC, 4200)];
        assert_eq!(
            followed(HEADSET, &playing, &recording, &tree, OURS).call,
            None
        );
        // No one records the microphone: no call.
        assert_eq!(followed(HEADSET, &playing, &[], &tree, OURS).call, None);
    }

    #[test]
    fn a_call_on_the_default_output_keeps_the_default() {
        let playing = [session(SPEAKERS, 4100)];
        let recording = [session(HEADSET_MIC, 4100)];
        assert_eq!(
            choose(Some(SPEAKERS), &playing, &recording, &HashMap::new(), OURS),
            None
        );
    }

    #[test]
    fn a_call_playing_to_both_outputs_keeps_the_default() {
        let playing = [session(SPEAKERS, 4100), session(HEADSET, 4100)];
        let recording = [session(HEADSET_MIC, 4100)];
        assert_eq!(
            choose(Some(SPEAKERS), &playing, &recording, &HashMap::new(), OURS),
            None
        );
    }

    #[test]
    fn music_elsewhere_is_never_taken_for_the_call() {
        // The music player does not record: the call's output is followed.
        let playing = [session(SPEAKERS, 5200), session(HEADSET, 4100)];
        let recording = [session(HEADSET_MIC, 4100)];
        assert_eq!(
            choose(Some(SPEAKERS), &playing, &recording, &HashMap::new(), OURS),
            Some(HEADSET.into())
        );
        // Nothing records: no call, the default as always.
        assert_eq!(
            choose(Some(SPEAKERS), &playing, &[], &HashMap::new(), OURS),
            None
        );
    }

    #[test]
    fn the_call_heard_on_another_output_too_is_marked() {
        let recording = [session(HEADSET_MIC, 4100)];
        let tree = procs(&[
            (4000, 1, "chrome.exe"),
            (4100, 4000, "chrome.exe"),
            (4150, 4100, "chrome.exe"),
            (800, 1, "music.exe"),
        ]);
        // The browser's audio service plays the call on the speakers and
        // another tab on the headset: its tree is heard on both outputs.
        let playing = [session(SPEAKERS, 4100), heard(HEADSET, 4100)];
        let there = followed(SPEAKERS, &playing, &recording, &tree, OURS);
        assert_eq!(there.call, Some(4100));
        assert!(there.call_elsewhere);
        // A process the call started is heard elsewhere.
        let playing = [session(SPEAKERS, 4100), heard(HEADSET, 4150)];
        let there = followed(SPEAKERS, &playing, &recording, &tree, OURS);
        assert!(there.call_elsewhere);
        // The call followed to the headset, the same audio service keeping a
        // silent stream open on the speakers (a page's audio context): only
        // open there, not heard, so the call alone can still be read.
        let playing = [heard(HEADSET, 4100), session(SPEAKERS, 4100)];
        let there = followed(HEADSET, &playing, &recording, &tree, OURS);
        assert_eq!(
            (there.call, there.elsewhere.clone()),
            (Some(4100), vec![4100])
        );
        assert!(!there.call_elsewhere);
        // Another app heard elsewhere, the call only on this output: as before.
        let playing = [session(SPEAKERS, 4100), heard(HEADSET, 800)];
        let there = followed(SPEAKERS, &playing, &recording, &tree, OURS);
        assert_eq!(
            (there.call, there.elsewhere.clone()),
            (Some(4100), vec![800])
        );
        assert!(!there.call_elsewhere);
        // The browser that started the call's audio service (not in the
        // call's tree) is heard elsewhere: the call alone can still be read.
        let playing = [session(SPEAKERS, 4100), heard(HEADSET, 4000)];
        let there = followed(SPEAKERS, &playing, &recording, &tree, OURS);
        assert_eq!(there.call, Some(4100));
        assert!(!there.call_elsewhere);
    }

    #[test]
    fn a_session_is_heard_from_its_first_audible_look_and_bridged_after() {
        let mut heard = Heard::default();
        heard.next_look(0);
        // Open but silent (exact zeros), or not read: not heard.
        assert!(!heard.note("a", 1, Some(0.0)));
        assert!(!heard.note("a", 1, None));
        // Heard from the first look with sound.
        heard.next_look(500);
        assert!(heard.note("a", 1, Some(0.01)));
        assert!(heard.now("a", 1));
        // A pause is bridged...
        heard.next_look(1_000);
        assert!(heard.note("a", 1, Some(0.0)));
        assert!(!heard.now("a", 1));
        heard.next_look(6_499);
        assert!(heard.note("a", 1, None));
        // ...for 6 s.
        heard.next_look(6_500);
        assert!(!heard.note("a", 1, Some(0.0)));
        // As before at one look every 2 s: heard at 0, 2 and 4 s, not at 6 s.
        let mut slow = Heard::default();
        slow.next_look(10_000);
        assert!(slow.note("b", 2, Some(0.5)));
        for (at, still) in [(12_000, true), (14_000, true), (16_000, false)] {
            slow.next_look(at);
            assert_eq!(slow.note("b", 2, Some(0.0)), still, "{at}");
        }
    }

    #[test]
    fn the_process_tree_is_read_again_only_when_the_processes_asked_about_change() {
        let tree = procs(&[(4100, 4000, "chrome.exe")]);
        let mut cache = ProcsCache::default();
        let mut reads = 0;
        let mut ask = |pids: &[u32], cache: &mut ProcsCache| {
            cache
                .get(pids.iter().copied(), || {
                    reads += 1;
                    tree.clone()
                })
                .len()
        };
        assert_eq!(ask(&[4100, 800], &mut cache), 1);
        // The same set, in another order and with repeats: not read again.
        ask(&[800, 4100, 4100], &mut cache);
        // A process joins: read again; it leaves: read again.
        ask(&[800, 4100, 4200], &mut cache);
        ask(&[800, 4100], &mut cache);
        assert_eq!(reads, 3);
    }

    #[test]
    fn what_a_process_loopback_reads_is_audible() {
        let tree = procs(&[
            (4000, 1, "chrome.exe"),
            (4100, 4000, "chrome.exe"),
            (4150, 4100, "chrome.exe"),
            (700, 1, "nvda.exe"),
            (710, 700, "nvda_slave.exe"),
            (800, 1, "music.exe"),
        ]);
        let all_but_nvda = Meant::AllBut(700);
        // Only the reader (or its helper) speaks: nothing the capture reads.
        assert!(!meant_audible(&[700], all_but_nvda, || tree.clone()));
        assert!(!meant_audible(&[700, 710], all_but_nvda, || tree.clone()));
        assert!(!meant_audible(&[], all_but_nvda, || tree.clone()));
        // The call or other sound plays.
        assert!(meant_audible(&[700, 4100], all_but_nvda, || tree.clone()));
        assert!(meant_audible(&[800], all_but_nvda, || tree.clone()));
        let call = Meant::Tree(4100);
        // The call itself or a process it started.
        assert!(meant_audible(&[4100], call, || unreachable!()));
        assert!(meant_audible(&[4150], call, || tree.clone()));
        // Music, the reader, or the browser above the call's audio service.
        assert!(!meant_audible(&[800, 700, 4000], call, || tree.clone()));
    }

    #[test]
    fn two_call_apps_on_different_outputs_keep_the_default() {
        let playing = [session(SPEAKERS, 4100), session(HEADSET, 6100)];
        let recording = [session(HEADSET_MIC, 4100), session(HEADSET_MIC, 6100)];
        assert_eq!(
            choose(Some(SPEAKERS), &playing, &recording, &HashMap::new(), OURS),
            None
        );
    }

    #[test]
    fn caps_own_sessions_and_system_sounds_never_count() {
        // Cap records the microphone and plays a sound to the headset.
        let playing = [session(HEADSET, OURS), session(HEADSET, 0)];
        let recording = [session(HEADSET_MIC, OURS)];
        assert_eq!(
            choose(Some(SPEAKERS), &playing, &recording, &HashMap::new(), OURS),
            None
        );
        // A call on the speakers while Cap plays to the headset: the default.
        let playing = [session(SPEAKERS, 4100), session(HEADSET, OURS)];
        let recording = [session(HEADSET_MIC, 4100), session(HEADSET_MIC, OURS)];
        assert_eq!(
            choose(Some(SPEAKERS), &playing, &recording, &HashMap::new(), OURS),
            None
        );
    }

    #[test]
    fn sessions_that_are_not_running_do_not_count() {
        let mut idle = session(SPEAKERS, 4100);
        idle.active = false;
        let playing = [idle, session(HEADSET, 4100)];
        let recording = [session(HEADSET_MIC, 4100)];
        assert_eq!(
            choose(Some(SPEAKERS), &playing, &recording, &HashMap::new(), OURS),
            Some(HEADSET.into())
        );
        let mut stopped = session(HEADSET_MIC, 4100);
        stopped.active = false;
        assert_eq!(
            choose(
                Some(SPEAKERS),
                &[session(HEADSET, 4100)],
                &[stopped],
                &HashMap::new(),
                OURS
            ),
            None
        );
    }

    #[test]
    fn an_apps_helper_process_plays_for_it() {
        // The app records; its embedded browser's helper plays.
        let tree = procs(&[
            (10, 1, "explorer.exe"),
            (20, 10, "ms-teams.exe"),
            (30, 20, "msedgewebview2.exe"),
            (31, 30, "msedgewebview2.exe"),
            (32, 30, "msedgewebview2.exe"),
        ]);
        let recording = [session(HEADSET_MIC, 20)];
        assert_eq!(
            choose(
                Some(SPEAKERS),
                &[session(HEADSET, 31)],
                &recording,
                &tree,
                OURS
            ),
            Some(HEADSET.into())
        );
        // Two helpers side by side under the same program.
        let recording = [session(HEADSET_MIC, 32)];
        assert_eq!(
            choose(
                Some(SPEAKERS),
                &[session(HEADSET, 31)],
                &recording,
                &tree,
                OURS
            ),
            Some(HEADSET.into())
        );
        // A media helper records and the embedded browser's audio service
        // plays, both under the app.
        let tree = procs(&[
            (10, 1, "explorer.exe"),
            (20, 10, "ms-teams.exe"),
            (25, 20, "ms-teams_modulehost.exe"),
            (30, 20, "msedgewebview2.exe"),
            (31, 30, "msedgewebview2.exe"),
        ]);
        let recording = [session(HEADSET_MIC, 25)];
        assert_eq!(
            choose(
                Some(SPEAKERS),
                &[session(HEADSET, 31)],
                &recording,
                &tree,
                OURS
            ),
            Some(HEADSET.into())
        );
    }

    #[test]
    fn processes_with_nothing_known_about_them_stay_apart() {
        let recording = [session(HEADSET_MIC, 20)];
        assert_eq!(
            choose(
                Some(SPEAKERS),
                &[session(HEADSET, 31)],
                &recording,
                &HashMap::new(),
                OURS
            ),
            None
        );
        let tree = procs(&[(20, 5, "a.exe"), (31, 5, "b.exe")]);
        assert_eq!(
            choose(
                Some(SPEAKERS),
                &[session(HEADSET, 31)],
                &recording,
                &tree,
                OURS
            ),
            None,
            "a parent nothing is known of is no app"
        );
    }

    #[test]
    fn apps_started_by_the_same_shell_stay_apart() {
        // A call app on the speakers, a music app (also started from the
        // shell) on the headset: the music is not the call.
        let tree = procs(&[
            (10, 1, "explorer.exe"),
            (20, 10, "zoom.exe"),
            (40, 10, "spotify.exe"),
            (50, 60, "pwsh.exe"),
            (51, 50, "recorder.exe"),
            (52, 50, "player.exe"),
        ]);
        let recording = [session(HEADSET_MIC, 20)];
        assert_eq!(
            choose(
                Some(SPEAKERS),
                &[session(SPEAKERS, 20), session(HEADSET, 40)],
                &recording,
                &tree,
                OURS
            ),
            None
        );
        let recording = [session(HEADSET_MIC, 51)];
        assert_eq!(
            choose(
                Some(SPEAKERS),
                &[session(HEADSET, 52)],
                &recording,
                &tree,
                OURS
            ),
            None
        );
    }

    #[test]
    fn a_loop_in_the_process_list_ends() {
        let tree = procs(&[(20, 21, "a.exe"), (21, 20, "b.exe")]);
        assert!(!same_app(20, 99, &tree));
        assert!(same_app(20, 21, &tree));
    }

    #[test]
    fn no_default_output_follows_the_only_call_output() {
        let playing = [session(HEADSET, 4100)];
        let recording = [session(HEADSET_MIC, 4100)];
        assert_eq!(
            choose(None, &playing, &recording, &HashMap::new(), OURS),
            Some(HEADSET.into())
        );
    }

    #[test]
    fn a_silent_stream_on_the_default_does_not_hold_a_heard_call() {
        // A browser call on the headset; the page's audio context keeps a
        // silent stream on the speakers.
        let recording = [session(HEADSET_MIC, 4100)];
        let mut chooser = Chooser::default();
        let quiet = [session(SPEAKERS, 4100), session(HEADSET, 4100)];
        assert_eq!(
            chooser.choose(Some(SPEAKERS), &quiet, &recording, &HashMap::new(), OURS),
            None,
            "nothing heard yet: both outputs count"
        );
        let talking = [session(SPEAKERS, 4100), heard(HEADSET, 4100)];
        assert_eq!(
            chooser.choose(Some(SPEAKERS), &talking, &recording, &HashMap::new(), OURS),
            Some(HEADSET.into())
        );
        // A pause in the call: still the headset.
        assert_eq!(
            chooser.choose(Some(SPEAKERS), &quiet, &recording, &HashMap::new(), OURS),
            Some(HEADSET.into())
        );
    }

    #[test]
    fn a_call_heard_on_the_default_never_moves() {
        // The control: the call on the speakers, a silent stream on the
        // headset, then silence.
        let recording = [session(HEADSET_MIC, 4100)];
        let mut chooser = Chooser::default();
        let talking = [heard(SPEAKERS, 4100), session(HEADSET, 4100)];
        assert_eq!(
            chooser.choose(Some(SPEAKERS), &talking, &recording, &HashMap::new(), OURS),
            None
        );
        let quiet = [session(SPEAKERS, 4100), session(HEADSET, 4100)];
        for _ in 0..5 {
            assert_eq!(
                chooser.choose(Some(SPEAKERS), &quiet, &recording, &HashMap::new(), OURS),
                None
            );
        }
    }

    #[test]
    fn a_call_heard_on_both_outputs_keeps_the_default() {
        let recording = [session(HEADSET_MIC, 4100)];
        let mut chooser = Chooser::default();
        let both = [heard(SPEAKERS, 4100), heard(HEADSET, 4100)];
        assert_eq!(
            chooser.choose(Some(SPEAKERS), &both, &recording, &HashMap::new(), OURS),
            None
        );
    }

    #[test]
    fn the_last_heard_output_holds_only_while_the_call_plays_there() {
        let recording = [session(HEADSET_MIC, 4100)];
        let mut chooser = Chooser::default();
        assert_eq!(
            chooser.choose(
                Some(SPEAKERS),
                &[heard(HEADSET, 4100)],
                &recording,
                &HashMap::new(),
                OURS
            ),
            Some(HEADSET.into())
        );
        // The headset is gone (unplugged): the silent stream on the speakers
        // is all the call app plays.
        assert_eq!(
            chooser.choose(
                Some(SPEAKERS),
                &[session(SPEAKERS, 4100)],
                &recording,
                &HashMap::new(),
                OURS
            ),
            None
        );
        // The call ends (no one records): a new call starts afresh.
        assert_eq!(
            chooser.choose(
                Some(SPEAKERS),
                &[session(HEADSET, 4100)],
                &[],
                &HashMap::new(),
                OURS
            ),
            None
        );
        assert_eq!(
            chooser.choose(
                Some(SPEAKERS),
                &[session(SPEAKERS, 4100), session(HEADSET, 4100)],
                &recording,
                &HashMap::new(),
                OURS
            ),
            None
        );
    }

    #[test]
    fn music_heard_elsewhere_in_another_app_is_not_the_call() {
        let recording = [session(HEADSET_MIC, 4100)];
        let mut chooser = Chooser::default();
        let playing = [
            heard(SPEAKERS, 5200),
            session(SPEAKERS, 4100),
            heard(HEADSET, 4100),
        ];
        assert_eq!(
            chooser.choose(Some(SPEAKERS), &playing, &recording, &HashMap::new(), OURS),
            Some(HEADSET.into())
        );
    }

    #[test]
    fn a_launcher_never_joins_the_apps_it_started() {
        // The shell (or a terminal) plays a sound and started the call app:
        // its sound is not the call's.
        let tree = procs(&[
            (10, 1, "explorer.exe"),
            (20, 10, "chrome.exe"),
            (21, 20, "chrome.exe"),
            (50, 1, "powershell.exe"),
            (51, 50, "chrome.exe"),
            (52, 51, "chrome.exe"),
        ]);
        assert!(!same_app(10, 21, &tree));
        assert!(!same_app(50, 52, &tree));
        let recording = [session(HEADSET_MIC, 52)];
        let playing = [
            heard(SPEAKERS, 50),
            session(SPEAKERS, 52),
            heard(HEADSET, 52),
        ];
        assert_eq!(
            Chooser::default().choose(Some(SPEAKERS), &playing, &recording, &tree, OURS),
            Some(HEADSET.into())
        );
        // An app that started its own helper still is one app.
        assert!(same_app(20, 21, &tree));
    }
}
