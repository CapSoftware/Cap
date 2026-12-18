//! Recording across sleep. While a recording runs, idle sleep is held off, so
//! a long recording of a still screen keeps going. When the Mac sleeps anyway
//! (lid closed, Sleep chosen, battery empty) the recording is paused first, so
//! capture never dies inside sleep, and it waits paused for the user on wake.

use gpui::App;

use crate::session::Phase;

pub(crate) fn holds_off_idle_sleep(phase: Phase) -> bool {
    phase != Phase::Idle
}

pub fn install(cx: &mut App) {
    #[cfg(target_os = "macos")]
    macos::install(cx);
    #[cfg(windows)]
    windows::install(cx);
    #[cfg(target_os = "linux")]
    linux::install(cx);
}

/// Windows: a meeting stops for sleep and is offered back on wake, as on
/// macOS. Screen recordings keep their own handling there.
#[cfg(windows)]
fn forward_sleep(sleeping: flume::Receiver<bool>, cx: &mut App) {
    cx.spawn(async move |cx| {
        while let Ok(sleeping) = sleeping.recv_async().await {
            cx.update(|cx| {
                if sleeping {
                    tracing::info!("system going to sleep");
                    crate::meetings::Meetings::system_will_sleep(cx);
                } else {
                    tracing::info!("system woke from sleep");
                    crate::meetings::Meetings::system_did_wake(cx);
                }
            });
        }
    })
    .detach();
}

#[cfg(windows)]
mod windows {
    use std::{ffi::c_void, sync::OnceLock};

    use gpui::App;
    use windows_sys::Win32::{
        System::Power::{
            DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, PowerRegisterSuspendResumeNotification,
        },
        UI::WindowsAndMessaging::{DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC, PBT_APMSUSPEND},
    };

    static EVENTS: OnceLock<flume::Sender<bool>> = OnceLock::new();

    /// Runs on a system thread; Windows waits for it, so it only forwards.
    unsafe extern "system" fn on_power(_: *const c_void, kind: u32, _: *const c_void) -> u32 {
        let sleeping = match kind {
            PBT_APMSUSPEND => true,
            PBT_APMRESUMEAUTOMATIC => false,
            _ => return 0,
        };
        if let Some(events) = EVENTS.get() {
            let _ = events.send(sleeping);
        }
        0
    }

    pub(super) fn install(cx: &mut App) {
        let (tx, rx) = flume::unbounded();
        if EVENTS.set(tx).is_err() {
            return;
        }
        // Windows keeps the pointer for as long as the registration lives,
        // which is as long as the app does.
        let params = Box::leak(Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
            Callback: Some(on_power),
            Context: std::ptr::null_mut(),
        }));
        let mut registration = std::ptr::null_mut();
        let result = unsafe {
            PowerRegisterSuspendResumeNotification(
                DEVICE_NOTIFY_CALLBACK,
                std::ptr::from_mut(params).cast(),
                &mut registration,
            )
        };
        if result != 0 {
            tracing::warn!(result, "no sleep notifications");
            return;
        }
        super::forward_sleep(rx, cx);
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn suspend_and_resume_are_forwarded_and_nothing_else() {
            let (tx, rx) = flume::unbounded();
            assert!(EVENTS.set(tx).is_ok());
            for kind in [PBT_APMSUSPEND, 7, PBT_APMRESUMEAUTOMATIC, 10] {
                assert_eq!(
                    unsafe { on_power(std::ptr::null(), kind, std::ptr::null()) },
                    0
                );
            }
            assert_eq!(rx.try_iter().collect::<Vec<_>>(), vec![true, false]);
        }

        #[test]
        fn windows_takes_the_registration() {
            let params = Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
                Callback: Some(on_power),
                Context: std::ptr::null_mut(),
            });
            let mut registration = std::ptr::null_mut();
            let result = unsafe {
                PowerRegisterSuspendResumeNotification(
                    DEVICE_NOTIFY_CALLBACK,
                    std::ptr::from_ref(params.as_ref()).cast_mut().cast(),
                    &mut registration,
                )
            };
            assert_eq!(result, 0);
            assert!(!registration.is_null());
            unsafe {
                windows_sys::Win32::System::Power::PowerUnregisterSuspendResumeNotification(
                    registration as isize,
                )
            };
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::{
        pin::pin,
        time::{Duration, Instant},
    };

    use ashpd::zbus::{
        self,
        fdo::{DBusProxy, NameOwnerChanged, NameOwnerChangedStream},
        names::{BusName, OwnedUniqueName},
        zvariant::OwnedFd,
    };
    use futures_util::{
        StreamExt,
        future::{Either, select},
    };
    use gpui::{App, AppContext as _};
    use tokio::time::timeout;

    use super::holds_off_idle_sleep;
    use crate::session::RecordingSession;

    /// logind's default `InhibitDelayMaxSec`, and the time macOS gives.
    const SLEEP_PAUSE_TIMEOUT: Duration = Duration::from_secs(5);
    const WHO: &str = "Cap";
    const WHY: &str = "Cap is recording";
    const SCREENSAVER: &str = "org.freedesktop.ScreenSaver";
    const SCREENSAVER_TIMEOUT: Duration = Duration::from_secs(5);

    enum Input {
        Recording(bool),
        PrepareForSleep(bool),
    }

    enum Event {
        WillSleep(tokio::sync::oneshot::Sender<()>),
        DidWake,
    }

    /// While a recording runs: an idle block, so the desktop does not sleep
    /// a long recording of a still screen, and a sleep delay, so a sleep
    /// asked for anyway (lid, menu, battery) waits for the recording to
    /// pause or save. A person's own Suspend still goes ahead, as on macOS.
    #[derive(Default)]
    struct Holds {
        idle: Option<OwnedFd>,
        sleep: Option<OwnedFd>,
    }

    impl Holds {
        async fn set(&mut self, manager: &zbus::Proxy<'_>, recording: bool) {
            if !recording {
                let released = self.idle.take().is_some() | self.sleep.take().is_some();
                if released {
                    tracing::info!("released the logind inhibitors");
                }
                return;
            }
            if self.idle.is_none() {
                self.idle = inhibit(manager, "idle", "block").await;
            }
            if self.sleep.is_none() {
                self.sleep = inhibit(manager, "sleep", "delay").await;
            }
        }
    }

    async fn inhibit(manager: &zbus::Proxy<'_>, what: &str, mode: &str) -> Option<OwnedFd> {
        match manager
            .call::<_, _, OwnedFd>("Inhibit", &(what, WHO, WHY, mode))
            .await
        {
            Ok(fd) => {
                tracing::info!(what, mode, "holding a logind inhibitor while recording");
                Some(fd)
            }
            Err(error) => {
                tracing::warn!(%error, what, mode, "could not take a logind inhibitor");
                None
            }
        }
    }

    /// logind's idle block stops logind's own idle action and nothing else.
    /// GNOME and Omarchy's shell run the screensaver, screen blanking and
    /// auto-lock off an idle timer of their own, which never reads it and
    /// is held through this session bus name instead, so a recording nobody
    /// touched had them captured into it. It holds idle alone: a person's
    /// own Suspend still goes ahead.
    ///
    /// The owner is called by its unique name, so nothing is started where
    /// no screensaver runs, and a cookie never reaches a service that
    /// replaced the one that gave it: hypridle and KDE release by cookie
    /// alone. The name is followed for the whole recording, so a screensaver
    /// that restarts or is replaced (Omarchy restarts its shell to apply a
    /// font) is held again. Each recording has a connection of its own,
    /// since these services drop what a caller held once it leaves the bus,
    /// which releases a hold whose own release never landed.
    struct ScreenSaverHold {
        connection: zbus::Connection,
        owners: NameOwnerChangedStream,
        held: Option<Held>,
    }

    struct Held {
        owner: OwnedUniqueName,
        service: zbus::Proxy<'static>,
        cookie: u32,
    }

    impl ScreenSaverHold {
        async fn take(name: &str) -> Option<Self> {
            let watching = async {
                let connection = zbus::Connection::session().await?;
                let bus = DBusProxy::new(&connection).await?;
                let owners = bus
                    .receive_name_owner_changed_with_args(&[(0, name)])
                    .await?;
                let owner = bus.get_name_owner(BusName::try_from(name)?).await.ok();
                Ok::<_, zbus::Error>((connection, owners, owner))
            };
            let (connection, owners, owner) = match timeout(SCREENSAVER_TIMEOUT, watching).await {
                Ok(Ok(watching)) => watching,
                Ok(Err(error)) => {
                    tracing::info!(%error, "no screensaver hold while recording");
                    return None;
                }
                Err(_) => {
                    tracing::warn!("the session bus did not answer");
                    return None;
                }
            };
            let mut hold = Self {
                connection,
                owners,
                held: None,
            };
            match owner {
                Some(owner) => hold.held = hold.inhibit(owner).await,
                None => tracing::info!("no screensaver to hold off while recording"),
            }
            Some(hold)
        }

        async fn inhibit(&self, owner: OwnedUniqueName) -> Option<Held> {
            let taking = async {
                let service = zbus::Proxy::new(
                    &self.connection,
                    owner.clone(),
                    "/org/freedesktop/ScreenSaver",
                    SCREENSAVER,
                )
                .await?;
                let cookie = service.call("Inhibit", &(WHO, WHY)).await?;
                Ok::<_, zbus::Error>(Held {
                    owner,
                    service,
                    cookie,
                })
            };
            match timeout(SCREENSAVER_TIMEOUT, taking).await {
                Ok(Ok(held)) => {
                    tracing::info!("holding off the screensaver while recording");
                    Some(held)
                }
                Ok(Err(error)) => {
                    tracing::info!(%error, "no screensaver hold while recording");
                    None
                }
                Err(_) => {
                    tracing::warn!("the screensaver service did not answer");
                    None
                }
            }
        }

        async fn follow(&mut self, change: NameOwnerChanged) {
            let Ok(args) = change.args() else {
                return;
            };
            let owner: Option<OwnedUniqueName> = args
                .new_owner()
                .as_ref()
                .map(|owner| owner.to_owned().into());
            if self.held.as_ref().map(|held| &held.owner) == owner.as_ref() {
                return;
            }
            if let Some(held) = self.held.take() {
                let _ = timeout(SCREENSAVER_TIMEOUT, held.un_inhibit()).await;
                tracing::info!("the screensaver service went away while recording");
            }
            if let Some(owner) = owner {
                self.held = self.inhibit(owner).await;
            }
        }

        async fn release(self) {
            let Some(held) = self.held else {
                let _ = self.connection.close().await;
                return;
            };
            let asked = timeout(SCREENSAVER_TIMEOUT, held.un_inhibit()).await;
            let _ = self.connection.close().await;
            match asked {
                Ok(Ok(())) => tracing::info!("released the screensaver hold"),
                _ => tracing::info!("released the screensaver hold by leaving the bus"),
            }
        }
    }

    impl Held {
        async fn un_inhibit(&self) -> zbus::Result<()> {
            self.service.call("UnInhibit", &(self.cookie,)).await
        }
    }

    enum Step {
        Wanted(Result<bool, flume::RecvError>),
        Owner(Option<NameOwnerChanged>),
    }

    async fn hold_off_screensaver(wanted: flume::Receiver<bool>, name: &str) {
        let mut hold: Option<ScreenSaverHold> = None;
        loop {
            let step = match hold.as_mut() {
                None => Step::Wanted(wanted.recv_async().await),
                Some(watching) => {
                    match select(pin!(wanted.recv_async()), watching.owners.next()).await {
                        Either::Left((recording, _)) => Step::Wanted(recording),
                        Either::Right((change, _)) => Step::Owner(change),
                    }
                }
            };
            match step {
                Step::Wanted(Ok(true)) if hold.is_none() => {
                    hold = ScreenSaverHold::take(name).await;
                }
                Step::Wanted(Ok(true)) => {}
                Step::Wanted(recording) => {
                    if let Some(watching) = hold.take() {
                        watching.release().await;
                    }
                    if recording.is_err() {
                        return;
                    }
                }
                Step::Owner(Some(change)) => {
                    if let Some(watching) = hold.as_mut() {
                        watching.follow(change).await;
                    }
                }
                Step::Owner(None) => {
                    tracing::info!("lost the session bus while recording");
                    hold = ScreenSaverHold::take(name).await;
                }
            }
        }
    }

    pub(super) fn install(cx: &mut App) {
        let session = RecordingSession::global(cx);
        let (inputs, received) = flume::unbounded();
        let (screensaver, screensaver_wanted) = flume::unbounded();
        let mut recording = holds_off_idle_sleep(session.read(cx).phase);
        let _ = inputs.send(Input::Recording(recording));
        let _ = screensaver.send(recording);
        let recording_inputs = inputs.clone();
        cx.observe(&session, move |session, cx| {
            let wanted = holds_off_idle_sleep(session.read(cx).phase);
            if wanted != recording {
                recording = wanted;
                let _ = recording_inputs.send(Input::Recording(wanted));
                let _ = screensaver.send(wanted);
            }
        })
        .detach();
        gpui_tokio::Tokio::spawn(cx, hold_off_screensaver(screensaver_wanted, SCREENSAVER))
            .detach();

        let (events, events_received) = flume::unbounded();
        gpui_tokio::Tokio::spawn(cx, async move {
            if let Err(error) = watch_logind(inputs, received, events).await {
                tracing::info!(%error, "no sleep notifications from logind");
            }
        })
        .detach();

        cx.spawn(async move |cx| {
            while let Ok(event) = events_received.recv_async().await {
                cx.update(|cx| handle(event, cx));
            }
        })
        .detach();
    }

    async fn watch_logind(
        inputs: flume::Sender<Input>,
        received: flume::Receiver<Input>,
        events: flume::Sender<Event>,
    ) -> zbus::Result<()> {
        let connection = zbus::Connection::system().await?;
        let manager = zbus::Proxy::new(
            &connection,
            "org.freedesktop.login1",
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
        )
        .await?;
        let mut signals = manager.receive_signal("PrepareForSleep").await?;
        tokio::spawn(async move {
            while let Some(signal) = signals.next().await {
                if let Ok(sleeping) = signal.body().deserialize::<bool>()
                    && inputs.send(Input::PrepareForSleep(sleeping)).is_err()
                {
                    break;
                }
            }
        });

        let mut holds = Holds::default();
        let mut recording = false;
        while let Ok(input) = received.recv_async().await {
            match input {
                Input::Recording(wanted) => {
                    recording = wanted;
                    holds.set(&manager, recording).await;
                }
                Input::PrepareForSleep(true) => {
                    let (ready, settled) = tokio::sync::oneshot::channel();
                    if events.send(Event::WillSleep(ready)).is_err() {
                        break;
                    }
                    let _ = settled.await;
                    holds.sleep = None;
                }
                Input::PrepareForSleep(false) => {
                    if events.send(Event::DidWake).is_err() {
                        break;
                    }
                    holds.set(&manager, recording).await;
                }
            }
        }
        Ok(())
    }

    fn handle(event: Event, cx: &mut App) {
        let session = RecordingSession::global(cx);
        match event {
            Event::WillSleep(ready) => {
                tracing::info!("system going to sleep");
                crate::meetings::Meetings::system_will_sleep(cx);
                let started = Instant::now();
                cx.spawn(async move |cx| {
                    let mut dispatched = false;
                    while started.elapsed() < SLEEP_PAUSE_TIMEOUT {
                        let settling = cx.update(|cx| session.read(cx).sleep_should_wait());
                        if !settling {
                            let acted = cx.update(|cx| {
                                session.update(cx, |session, cx| session.prepare_for_sleep(cx))
                            });
                            if !acted {
                                break;
                            }
                            dispatched = true;
                        }
                        cx.background_executor()
                            .timer(Duration::from_millis(25))
                            .await;
                    }
                    tracing::info!(
                        dispatched,
                        paused = cx.update(|cx| session.read(cx).is_paused()),
                        waited_ms = started.elapsed().as_millis() as u64,
                        "recording ready for sleep"
                    );
                    let _ = ready.send(());
                })
                .detach();
            }
            Event::DidWake => {
                tracing::info!("system woke from sleep");
                crate::meetings::Meetings::system_did_wake(cx);
                session.update(cx, |session, cx| session.woke_from_sleep(cx));
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use std::sync::atomic::{AtomicU32, Ordering};

        use super::*;

        /// logind drops an inhibitor when it sees its pipe close, a moment
        /// after the fd is.
        async fn held(manager: &zbus::Proxy<'_>, expected: usize) -> Vec<(String, String)> {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let listed: Vec<(String, String, String, String, u32, u32)> =
                    manager.call("ListInhibitors", &()).await.unwrap();
                let mut ours = listed
                    .into_iter()
                    .filter(|(_, who, why, _, _, pid)| {
                        who == WHO && why == WHY && *pid == std::process::id()
                    })
                    .map(|(what, _, _, mode, _, _)| (what, mode))
                    .collect::<Vec<_>>();
                if ours.len() == expected || Instant::now() > deadline {
                    ours.sort();
                    return ours;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }

        #[tokio::test]
        async fn a_recording_blocks_idle_and_delays_sleep_until_it_ends() {
            let Ok(connection) = zbus::Connection::system().await else {
                eprintln!("no system bus: skipped");
                return;
            };
            let manager = zbus::Proxy::new(
                &connection,
                "org.freedesktop.login1",
                "/org/freedesktop/login1",
                "org.freedesktop.login1.Manager",
            )
            .await
            .unwrap();
            let mut holds = Holds::default();
            assert!(held(&manager, 0).await.is_empty());
            holds.set(&manager, true).await;
            let both = [
                ("idle".to_string(), "block".to_string()),
                ("sleep".to_string(), "delay".to_string()),
            ];
            assert_eq!(held(&manager, 2).await, both);
            holds.set(&manager, true).await;
            assert_eq!(held(&manager, 3).await, both, "a second update adds none");
            holds.sleep = None;
            assert_eq!(held(&manager, 1).await, [both[0].clone()]);
            holds.set(&manager, true).await;
            assert_eq!(
                held(&manager, 2).await,
                both,
                "the delay comes back on wake"
            );
            holds.set(&manager, false).await;
            assert!(held(&manager, 0).await.is_empty(), "released when it ends");
        }

        #[derive(Debug, PartialEq)]
        enum Call {
            Inhibit(String, String),
            UnInhibit(u32),
        }

        struct FakeScreenSaver {
            calls: flume::Sender<Call>,
            cookies: AtomicU32,
        }

        #[zbus::interface(name = "org.freedesktop.ScreenSaver")]
        impl FakeScreenSaver {
            fn inhibit(&self, application: &str, reason: &str) -> u32 {
                let _ = self
                    .calls
                    .send(Call::Inhibit(application.into(), reason.into()));
                self.cookies.fetch_add(1, Ordering::Relaxed)
            }

            fn un_inhibit(&self, cookie: u32) {
                let _ = self.calls.send(Call::UnInhibit(cookie));
            }
        }

        async fn fake_screensaver(name: &str) -> Option<(zbus::Connection, flume::Receiver<Call>)> {
            if zbus::Connection::session().await.is_err() {
                eprintln!("no session bus: skipped");
                return None;
            }
            let (calls, called) = flume::unbounded();
            let fake = FakeScreenSaver {
                calls,
                cookies: AtomicU32::new(41),
            };
            let connection = zbus::connection::Builder::session()
                .unwrap()
                .name(name.to_owned())
                .unwrap()
                .serve_at("/org/freedesktop/ScreenSaver", fake)
                .unwrap()
                .build()
                .await
                .unwrap();
            Some((connection, called))
        }

        fn test_name(test: &str) -> String {
            format!("so.cap.test.p{}.{test}", std::process::id())
        }

        #[tokio::test]
        async fn a_recording_holds_off_the_screensaver_until_it_ends() {
            let name = test_name("held");
            let Some((_service, called)) = fake_screensaver(&name).await else {
                return;
            };
            let (wanted, received) = flume::unbounded();
            for recording in [false, true, true, false, false, true, false, true] {
                wanted.send(recording).unwrap();
            }
            drop(wanted);
            hold_off_screensaver(received, &name).await;
            let taken = || Call::Inhibit(WHO.into(), WHY.into());
            assert_eq!(
                called.try_iter().collect::<Vec<_>>(),
                [
                    taken(),
                    Call::UnInhibit(41),
                    taken(),
                    Call::UnInhibit(42),
                    taken(),
                    Call::UnInhibit(43),
                ],
                "one hold a recording, each released, the last when the app goes"
            );
        }

        #[tokio::test]
        async fn a_hold_ends_when_its_connection_does() {
            let name = test_name("left");
            let Some((service, _called)) = fake_screensaver(&name).await else {
                return;
            };
            let bus = DBusProxy::new(&service).await.unwrap();
            let mut left = bus.receive_name_owner_changed().await.unwrap();
            let hold = ScreenSaverHold::take(&name).await.unwrap();
            let holder = hold.connection.unique_name().unwrap().to_owned();
            drop(hold);
            let gone = async {
                while let Some(change) = left.next().await {
                    let args = change.args().unwrap();
                    if args.name().as_str() == holder.as_str() && args.new_owner().is_none() {
                        return true;
                    }
                }
                false
            };
            assert_eq!(timeout(SCREENSAVER_TIMEOUT, gone).await, Ok(true));
        }

        #[tokio::test]
        async fn a_release_never_reaches_a_service_that_took_the_name_over() {
            let name = test_name("replaced");
            let Some((first, first_called)) = fake_screensaver(&name).await else {
                return;
            };
            let hold = ScreenSaverHold::take(&name).await.unwrap();
            assert!(first.release_name(name.as_str()).await.unwrap());
            let (_second, second_called) = fake_screensaver(&name).await.unwrap();
            hold.release().await;
            assert_eq!(
                first_called.try_iter().collect::<Vec<_>>(),
                [Call::Inhibit(WHO.into(), WHY.into()), Call::UnInhibit(41)]
            );
            assert!(second_called.try_iter().next().is_none());
        }

        async fn next_call(called: &flume::Receiver<Call>) -> Call {
            timeout(SCREENSAVER_TIMEOUT, called.recv_async())
                .await
                .unwrap()
                .unwrap()
        }

        async fn until_unowned(name: &str) {
            let connection = zbus::Connection::session().await.unwrap();
            let bus = DBusProxy::new(&connection).await.unwrap();
            let name = BusName::try_from(name).unwrap();
            while bus.name_has_owner(name.clone()).await.unwrap() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }

        fn recording(name: &str) -> (flume::Sender<bool>, tokio::task::JoinHandle<()>) {
            let (wanted, received) = flume::unbounded();
            let name = name.to_owned();
            let task = tokio::spawn(async move { hold_off_screensaver(received, &name).await });
            wanted.send(true).unwrap();
            (wanted, task)
        }

        #[tokio::test]
        async fn a_screensaver_that_restarts_is_held_again() {
            let name = test_name("restarted");
            let Some((first, first_called)) = fake_screensaver(&name).await else {
                return;
            };
            let taken = || Call::Inhibit(WHO.into(), WHY.into());
            let (wanted, task) = recording(&name);
            assert_eq!(next_call(&first_called).await, taken());
            first.close().await.unwrap();
            timeout(SCREENSAVER_TIMEOUT, until_unowned(&name))
                .await
                .unwrap();
            let (_second, second_called) = fake_screensaver(&name).await.unwrap();
            assert_eq!(
                next_call(&second_called).await,
                taken(),
                "held again once back"
            );
            wanted.send(false).unwrap();
            assert_eq!(next_call(&second_called).await, Call::UnInhibit(41));
            drop(wanted);
            task.await.unwrap();
        }

        #[tokio::test]
        async fn a_screensaver_that_takes_the_name_over_is_held_instead() {
            let name = test_name("taken");
            let Some((first, first_called)) = fake_screensaver(&name).await else {
                return;
            };
            let taken = || Call::Inhibit(WHO.into(), WHY.into());
            let (wanted, task) = recording(&name);
            assert_eq!(next_call(&first_called).await, taken());
            assert!(first.release_name(name.as_str()).await.unwrap());
            let (_second, second_called) = fake_screensaver(&name).await.unwrap();
            assert_eq!(
                next_call(&first_called).await,
                Call::UnInhibit(41),
                "the service it replaced lets go"
            );
            assert_eq!(next_call(&second_called).await, taken());
            wanted.send(false).unwrap();
            assert_eq!(next_call(&second_called).await, Call::UnInhibit(41));
            drop(wanted);
            task.await.unwrap();
            assert!(first_called.try_iter().next().is_none());
        }

        #[tokio::test]
        async fn a_desktop_without_a_screensaver_service_is_left_alone() {
            if zbus::Connection::session().await.is_err() {
                eprintln!("no session bus: skipped");
                return;
            }
            let name = test_name("absent");
            assert!(ScreenSaverHold::take(&name).await.unwrap().held.is_none());
            let (wanted, received) = flume::unbounded();
            for recording in [true, false, true] {
                wanted.send(recording).unwrap();
            }
            drop(wanted);
            hold_off_screensaver(received, &name).await;
        }
    }
}

/// Keeps the computer out of idle sleep while it lives, the display free to
/// sleep: a meeting in a room has no one at the keyboard, and a call app's
/// own hold ends with its call. Released when dropped.
pub struct StayAwake {
    #[cfg(target_os = "macos")]
    assertion: Option<u32>,
    #[cfg(windows)]
    held: bool,
    #[cfg(target_os = "linux")]
    _release: Option<tokio::sync::oneshot::Sender<()>>,
}

impl StayAwake {
    pub fn hold(reason: &str, cx: &App) -> Self {
        #[cfg(target_os = "macos")]
        {
            let _ = cx;
            let assertion = macos::hold_system_awake(reason);
            Self { assertion }
        }
        #[cfg(windows)]
        {
            let _ = (cx, reason);
            use windows_sys::Win32::System::Power::{
                ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
            };
            // Per thread: made and dropped on the main thread with the meeting.
            let held = unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) } != 0;
            if !held {
                tracing::warn!("could not hold off idle sleep");
            }
            Self { held }
        }
        #[cfg(target_os = "linux")]
        {
            let (release, released) = tokio::sync::oneshot::channel::<()>();
            let reason = reason.to_string();
            gpui_tokio::Tokio::spawn(cx, async move {
                use ashpd::desktop::inhibit::{InhibitFlags, InhibitProxy};
                let request = match InhibitProxy::new().await {
                    Ok(proxy) => proxy
                        .inhibit(None, InhibitFlags::Suspend | InhibitFlags::Idle, &reason)
                        .await
                        .map_err(|error| error.to_string()),
                    Err(error) => Err(error.to_string()),
                };
                let _ = released.await;
                match request {
                    Ok(request) => {
                        let _ = request.close().await;
                    }
                    Err(error) => tracing::debug!(%error, "could not hold off idle sleep"),
                }
            })
            .detach();
            Self {
                _release: Some(release),
            }
        }
    }
}

impl Drop for StayAwake {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        if let Some(id) = self.assertion.take() {
            macos::release(id);
        }
        #[cfg(windows)]
        if std::mem::take(&mut self.held) {
            use windows_sys::Win32::System::Power::{ES_CONTINUOUS, SetThreadExecutionState};
            unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
        }
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::{
        ffi::c_void,
        sync::{
            OnceLock,
            atomic::{AtomicU32, Ordering},
        },
        time::{Duration, Instant},
    };

    use core_foundation::{
        base::TCFType,
        runloop::{CFRunLoop, CFRunLoopSource, kCFRunLoopCommonModes},
        string::{CFString, CFStringRef},
    };
    use gpui::{App, AppContext as _, Global};

    use super::holds_off_idle_sleep;
    use crate::session::RecordingSession;

    const SLEEP_PAUSE_TIMEOUT: Duration = Duration::from_secs(5);

    type IoConnect = u32;
    type IoObject = u32;
    type IoNotificationPortRef = *mut c_void;
    type IoServiceInterestCallback =
        extern "C" fn(refcon: *mut c_void, service: IoObject, message: u32, argument: *mut c_void);

    const CAN_SYSTEM_SLEEP: u32 = 0xE000_0270;
    const SYSTEM_WILL_SLEEP: u32 = 0xE000_0280;
    const SYSTEM_HAS_POWERED_ON: u32 = 0xE000_0300;
    const ASSERTION_LEVEL_ON: u32 = 255;

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IORegisterForSystemPower(
            refcon: *mut c_void,
            port: *mut IoNotificationPortRef,
            callback: IoServiceInterestCallback,
            notifier: *mut IoObject,
        ) -> IoConnect;
        fn IONotificationPortGetRunLoopSource(
            port: IoNotificationPortRef,
        ) -> core_foundation::runloop::CFRunLoopSourceRef;
        fn IOAllowPowerChange(kernel_port: IoConnect, notification: isize) -> i32;
        fn IOPMAssertionCreateWithName(
            assertion_type: CFStringRef,
            level: u32,
            name: CFStringRef,
            assertion: *mut u32,
        ) -> i32;
        fn IOPMAssertionRelease(assertion: u32) -> i32;
    }

    #[derive(Clone, Copy, Debug)]
    enum PowerEvent {
        WillSleep(isize),
        DidWake,
    }

    static ROOT_PORT: AtomicU32 = AtomicU32::new(0);
    static EVENTS: OnceLock<flume::Sender<PowerEvent>> = OnceLock::new();

    fn allow_power_change(notification: isize) {
        let port = ROOT_PORT.load(Ordering::Acquire);
        if port != 0 {
            unsafe { IOAllowPowerChange(port, notification) };
        }
    }

    extern "C" fn power_callback(
        _refcon: *mut c_void,
        _service: IoObject,
        message: u32,
        argument: *mut c_void,
    ) {
        let notification = argument as isize;
        match message {
            CAN_SYSTEM_SLEEP => allow_power_change(notification),
            SYSTEM_WILL_SLEEP => {
                let queued = EVENTS
                    .get()
                    .is_some_and(|events| events.send(PowerEvent::WillSleep(notification)).is_ok());
                if !queued {
                    allow_power_change(notification);
                }
            }
            SYSTEM_HAS_POWERED_ON => {
                if let Some(events) = EVENTS.get() {
                    let _ = events.send(PowerEvent::DidWake);
                }
            }
            _ => {}
        }
    }

    /// A hold on idle system sleep (the display may still sleep), or none if
    /// macOS refused it.
    pub(super) fn hold_system_awake(reason: &str) -> Option<u32> {
        let kind = CFString::new("PreventUserIdleSystemSleep");
        let name = CFString::new(reason);
        let mut id = 0;
        let result = unsafe {
            IOPMAssertionCreateWithName(
                kind.as_concrete_TypeRef(),
                ASSERTION_LEVEL_ON,
                name.as_concrete_TypeRef(),
                &mut id,
            )
        };
        if result == 0 {
            tracing::info!(reason, "holding off idle sleep");
            Some(id)
        } else {
            tracing::warn!(result, reason, "could not hold off idle sleep");
            None
        }
    }

    pub(super) fn release(id: u32) {
        unsafe { IOPMAssertionRelease(id) };
        tracing::info!("released an idle sleep hold");
    }

    struct IdleSleepAssertion(Option<u32>);

    impl Global for IdleSleepAssertion {}

    impl IdleSleepAssertion {
        fn hold(&mut self, wanted: bool) {
            match (wanted, self.0) {
                (true, None) => {
                    let kind = CFString::new("PreventUserIdleDisplaySleep");
                    let name = CFString::new("Cap is recording");
                    let mut id = 0;
                    let result = unsafe {
                        IOPMAssertionCreateWithName(
                            kind.as_concrete_TypeRef(),
                            ASSERTION_LEVEL_ON,
                            name.as_concrete_TypeRef(),
                            &mut id,
                        )
                    };
                    if result == 0 {
                        tracing::info!("holding off idle sleep while recording");
                        self.0 = Some(id);
                    } else {
                        tracing::warn!(result, "could not hold off idle sleep while recording");
                    }
                }
                (false, Some(id)) => {
                    unsafe { IOPMAssertionRelease(id) };
                    tracing::info!("released the idle sleep hold");
                    self.0 = None;
                }
                _ => {}
            }
        }
    }

    pub(super) fn install(cx: &mut App) {
        let session = RecordingSession::global(cx);
        cx.set_global(IdleSleepAssertion(None));
        cx.observe(&session, |session, cx| {
            let wanted = holds_off_idle_sleep(session.read(cx).phase);
            cx.global_mut::<IdleSleepAssertion>().hold(wanted);
        })
        .detach();

        let (events, received) = flume::unbounded();
        if EVENTS.set(events).is_err() {
            return;
        }
        let mut port: IoNotificationPortRef = std::ptr::null_mut();
        let mut notifier: IoObject = 0;
        let root = unsafe {
            IORegisterForSystemPower(
                std::ptr::null_mut(),
                &mut port,
                power_callback,
                &mut notifier,
            )
        };
        if root == 0 || port.is_null() {
            tracing::warn!("could not register for sleep notifications");
            return;
        }
        ROOT_PORT.store(root, Ordering::Release);
        let source = unsafe {
            CFRunLoopSource::wrap_under_get_rule(IONotificationPortGetRunLoopSource(port))
        };
        CFRunLoop::get_main().add_source(&source, unsafe { kCFRunLoopCommonModes });

        cx.spawn(async move |cx| {
            while let Ok(event) = received.recv_async().await {
                cx.update(|cx| handle(event, cx));
            }
        })
        .detach();
    }

    fn handle(event: PowerEvent, cx: &mut App) {
        let session = RecordingSession::global(cx);
        match event {
            PowerEvent::WillSleep(notification) => {
                tracing::info!("system going to sleep");
                crate::meetings::Meetings::system_will_sleep(cx);
                let started = Instant::now();
                cx.spawn(async move |cx| {
                    let mut dispatched = false;
                    while started.elapsed() < SLEEP_PAUSE_TIMEOUT {
                        let settling = cx.update(|cx| session.read(cx).sleep_should_wait());
                        if !settling {
                            let acted = cx.update(|cx| {
                                session.update(cx, |session, cx| session.prepare_for_sleep(cx))
                            });
                            if !acted {
                                break;
                            }
                            dispatched = true;
                        }
                        cx.background_executor()
                            .timer(Duration::from_millis(25))
                            .await;
                    }
                    tracing::info!(
                        dispatched,
                        paused = cx.update(|cx| session.read(cx).is_paused()),
                        waited_ms = started.elapsed().as_millis() as u64,
                        "recording ready for sleep"
                    );
                    allow_power_change(notification);
                })
                .detach();
            }
            PowerEvent::DidWake => {
                tracing::info!("system woke from sleep");
                crate::meetings::Meetings::system_did_wake(cx);
                session.update(cx, |session, cx| session.woke_from_sleep(cx));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn a_meeting_hold_keeps_the_mac_awake_until_released() {
        let reason = format!("Cap test hold {}", std::process::id());
        let listed = || {
            let out = std::process::Command::new("pmset")
                .args(["-g", "assertions"])
                .output()
                .expect("pmset runs");
            String::from_utf8_lossy(&out.stdout).lines().any(|line| {
                line.contains("PreventUserIdleSystemSleep") && line.contains(reason.as_str())
            })
        };
        let hold = macos::hold_system_awake(&reason).expect("macOS grants the hold");
        assert!(listed(), "the hold is listed");
        macos::release(hold);
        assert!(!listed(), "the hold is gone once released");
    }

    #[test]
    fn idle_sleep_is_held_off_for_the_whole_recording_lifecycle() {
        assert!(!holds_off_idle_sleep(Phase::Idle));
        for phase in [
            Phase::Starting,
            Phase::Recording { paused: false },
            Phase::Recording { paused: true },
            Phase::Stopping,
        ] {
            assert!(holds_off_idle_sleep(phase), "{phase:?}");
        }
    }
}
