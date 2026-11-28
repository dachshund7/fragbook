//! Watches over RCON whether TF2 is running, and pauses background analysis while it is
//!
//! It pings TF2 every 5 seconds, one ping at a time: TF2 answers RCON from its main thread, so a
//! ping can wait as long as a map takes to load, and another would only queue behind it. A new
//! password is tried once it has stayed the same for a second, so that typing one doesn't send a
//! failed login per keystroke: Source bans an address after `sv_rcon_maxfailures` of them. A ping
//! that was sent with a password that has changed since is answered for nothing: its answer is
//! dropped, and the ping repeated at once.
//!
//! Background analysis is paused from the start until the first ping answers, and from a ping
//! TF2 answered until three in a row fail, so that one failure, as during a map load, doesn't
//! resume it at the worst moment. Before any ping succeeded, the first failure resumes it.

use std::future::Future;

use tokio::{
    runtime::Handle,
    sync::watch,
    time::{Duration, Instant},
};

use crate::{
    progress::AnalysisPause,
    settings::{Password, Settings},
};

/// How often TF2 is pinged
pub const PING_INTERVAL: Duration = Duration::from_secs(5);

/// How long a new password must stay the same before it's tried
pub const PASSWORD_DELAY: Duration = Duration::from_secs(1);

/// How many pings in a row must fail before TF2 counts as closed
pub const FAILURES_UNTIL_CLOSED: u32 = 3;

const PING_COMMAND: &str = "echo ping";
const PING_ANSWER: &str = "ping \n";

/// What the last ping found
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum RconStatus {
    /// No ping has answered yet
    #[default]
    Unknown,
    Connected,
    /// The ping failed, for this reason
    Failed(String),
}

impl RconStatus {
    #[must_use]
    pub const fn is_connected(&self) -> bool {
        matches!(self, Self::Connected)
    }
}

/// Sends commands to TF2: over RCON, or a fake in tests
pub(crate) trait Tf2: Send + Sync + 'static {
    /// TF2's answer to `command`, or why there is none
    fn send(
        &self,
        command: &str,
        password: &str,
    ) -> impl Future<Output = Result<String, String>> + Send;
}

/// One TF2, shared: the monitor's and the clip recordings'
impl<T: Tf2> Tf2 for std::sync::Arc<T> {
    fn send(
        &self,
        command: &str,
        password: &str,
    ) -> impl Future<Output = Result<String, String>> + Send {
        (**self).send(command, password)
    }
}

/// TF2 over RCON, on this machine
pub(crate) struct Rcon;

impl Tf2 for Rcon {
    async fn send(&self, command: &str, password: &str) -> Result<String, String> {
        fragbook_core::rcon::send_command(command, password)
            .await
            .map_err(|error| error.to_string())
    }
}

/// What the monitor publishes
#[derive(Clone, Debug)]
pub(crate) struct Receivers {
    pub status: watch::Receiver<RconStatus>,
    /// The pause, once `set_paused` has applied it
    pub pause: watch::Receiver<Option<AnalysisPause>>,
}

/// Starts the monitor on `handle`, pinging `tf2` with the password in `settings`, and calling
/// `set_paused` whenever background analysis should pause or resume. It pauses at once, but
/// pings only once [`Settings::first_launch`] is cleared: with TF2 running on the password of
/// DemoMan, whose settings the first launch offers to import, each ping would be a failed login.
///
/// It runs until the sender of `settings` is dropped.
pub(crate) fn start(
    handle: &Handle,
    tf2: impl Tf2,
    mut settings: watch::Receiver<Settings>,
    set_paused: impl Fn(bool) + Send + Sync + 'static,
) -> Receivers {
    let (status_sender, status) = watch::channel(RconStatus::Unknown);

    let first_pause = Some(AnalysisPause::WaitingForFirstPing);
    set_paused(true);
    let (pause_sender, pause) = watch::channel(first_pause);

    handle.spawn(async move {
        if settings
            .wait_for(|settings| !settings.first_launch)
            .await
            .is_err()
        {
            return;
        }

        // The password as the first launch left it, without waiting for it to settle
        let (password_sender, password) =
            watch::channel(settings.borrow_and_update().rcon_password.clone());
        let monitor = Monitor {
            tf2,
            set_paused: Box::new(set_paused),
            password,
            status: status_sender,
            pause: pause_sender,
            wanted_pause: first_pause,
            failures_in_a_row: FAILURES_UNTIL_CLOSED,
        };

        tokio::spawn(debounce_password(settings, password_sender));
        monitor.run().await;
    });

    Receivers { status, pause }
}

/// Publishes the password of `settings` on `password` once it has stayed the same for
/// [`PASSWORD_DELAY`]. Changes to other settings don't count.
async fn debounce_password(
    mut settings: watch::Receiver<Settings>,
    password: watch::Sender<Password>,
) {
    loop {
        let current = password.borrow().clone();
        if settings
            .wait_for(|settings| settings.rcon_password != current)
            .await
            .is_err()
        {
            return;
        }

        loop {
            let new_password = settings.borrow_and_update().rcon_password.clone();
            let changed_again = tokio::time::timeout(
                PASSWORD_DELAY,
                settings.wait_for(|settings| settings.rcon_password != new_password),
            )
            .await;

            match changed_again {
                Ok(Ok(_changed)) => {}
                Ok(Err(_closed)) => return,
                Err(_elapsed) => {
                    password.send_if_modified(|password| {
                        let changed = *password != new_password;
                        *password = new_password;
                        changed
                    });
                    break;
                }
            }
        }
    }
}

struct Monitor<T> {
    tf2: T,
    set_paused: Box<dyn Fn(bool) + Send + Sync>,
    /// The password to ping with, once debounced
    password: watch::Receiver<Password>,
    status: watch::Sender<RconStatus>,
    pause: watch::Sender<Option<AnalysisPause>>,
    /// The pause last applied
    wanted_pause: Option<AnalysisPause>,
    failures_in_a_row: u32,
}

impl<T: Tf2> Monitor<T> {
    async fn run(mut self) {
        let mut next_ping = Instant::now();

        loop {
            // The next interval, or a new password, whichever comes first. The password closes
            // when the settings do.
            if let Ok(Err(_closed)) =
                tokio::time::timeout_at(next_ping, self.password.changed()).await
            {
                return;
            }

            self.ping().await;

            // Intervals that passed during a slow ping are skipped
            let now = Instant::now();
            while next_ping <= now {
                next_ping += PING_INTERVAL;
            }
        }
    }

    /// Pings until an answer comes for the current password
    async fn ping(&mut self) {
        loop {
            let password = self.password.borrow_and_update().clone();
            let answer = self.tf2.send(PING_COMMAND, password.as_str()).await;

            if *self.password.borrow() == password {
                self.handle_answer(answer);
                return;
            }
        }
    }

    fn handle_answer(&mut self, answer: Result<String, String>) {
        let reason = match answer {
            Ok(answer) if answer == PING_ANSWER => {
                self.set_status(RconStatus::Connected);
                self.failures_in_a_row = 0;
                self.set_pause(Some(AnalysisPause::Tf2Running));
                return;
            }
            Ok(_answer) => "Server returned an unexpected response".to_owned(),
            Err(reason) => reason,
        };

        self.set_status(RconStatus::Failed(reason));
        self.failures_in_a_row = self.failures_in_a_row.saturating_add(1);
        if self.failures_in_a_row >= FAILURES_UNTIL_CLOSED {
            self.set_pause(None);
        }
    }

    fn set_status(&self, new_status: RconStatus) {
        self.status.send_if_modified(|status| {
            let changed = *status != new_status;
            *status = new_status;
            changed
        });
    }

    fn set_pause(&mut self, pause: Option<AnalysisPause>) {
        if pause != self.wanted_pause {
            self.wanted_pause = pause;
            (self.set_paused)(pause.is_some());
            self.pause.send_replace(pause);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::VecDeque,
        sync::{Arc, Mutex},
    };

    use tokio::{
        sync::watch,
        time::{Duration, Instant, sleep},
    };

    use super::{RconStatus, Receivers, Tf2, start};
    use crate::{progress::AnalysisPause, settings::Settings};

    /// An answer after a delay
    type Answer = (Duration, Result<String, String>);

    /// A TF2 that answers each ping after a delay, as scripted, and records when it was pinged
    /// with which password
    #[derive(Clone, Default)]
    struct FakeTf2 {
        answers: Arc<Mutex<VecDeque<Answer>>>,
        pings: Arc<Mutex<Vec<(Duration, String)>>>,
        start: Arc<Mutex<Option<Instant>>>,
    }

    impl FakeTf2 {
        fn answer(&self, after_ms: u64, answer: Result<&str, &str>) {
            self.answers.lock().unwrap().push_back((
                Duration::from_millis(after_ms),
                answer.map(str::to_owned).map_err(str::to_owned),
            ));
        }

        /// The time of each ping since the start, in ms, and its password
        fn pings(&self) -> Vec<(u128, String)> {
            self.pings
                .lock()
                .unwrap()
                .iter()
                .map(|(time, password)| (time.as_millis(), password.clone()))
                .collect()
        }
    }

    impl Tf2 for FakeTf2 {
        async fn send(&self, command: &str, password: &str) -> Result<String, String> {
            assert_eq!(command, "echo ping");
            let since_start = self.start.lock().unwrap().unwrap().elapsed();
            self.pings
                .lock()
                .unwrap()
                .push((since_start, password.to_owned()));
            // Unscripted pings fail at once, as when TF2 isn't running
            let (delay, answer) = self
                .answers
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or((Duration::ZERO, Err("Connection refused".into())));
            sleep(delay).await;
            answer
        }
    }

    const OK: Result<&str, &str> = Ok("ping \n");
    const REFUSED: Result<&str, &str> = Err("Connection refused");

    struct Fixture {
        tf2: FakeTf2,
        settings: watch::Sender<Settings>,
        receivers: Receivers,
        paused: Arc<Mutex<Vec<bool>>>,
    }

    impl Fixture {
        fn status(&self) -> RconStatus {
            self.receivers.status.borrow().clone()
        }

        fn pause(&self) -> Option<AnalysisPause> {
            *self.receivers.pause.borrow()
        }

        fn set_password(&self, password: &str) {
            self.settings
                .send_modify(|settings| settings.rcon_password = password.into());
        }
    }

    /// Runs `test` on a runtime whose clock moves only when everything waits, with the monitor
    /// started on it against a TF2 scripted by `script`
    fn run(script: impl FnOnce(&FakeTf2), test: impl AsyncFnOnce(Fixture)) {
        run_with(false, script, test);
    }

    /// [`run`], on a first launch if `first_launch`
    fn run_with(
        first_launch: bool,
        script: impl FnOnce(&FakeTf2),
        test: impl AsyncFnOnce(Fixture),
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap();

        runtime.block_on(async {
            let tf2 = FakeTf2::default();
            script(&tf2);
            *tf2.start.lock().unwrap() = Some(Instant::now());
            let settings = Settings {
                rcon_password: "old".into(),
                first_launch,
                ..Settings::new()
            };
            let (settings_sender, settings_receiver) = watch::channel(settings);
            let paused = Arc::new(Mutex::new(Vec::new()));
            let paused_calls = Arc::clone(&paused);

            let receivers = start(
                &tokio::runtime::Handle::current(),
                tf2.clone(),
                settings_receiver,
                move |paused| paused_calls.lock().unwrap().push(paused),
            );

            test(Fixture {
                tf2,
                settings: settings_sender,
                receivers,
                paused,
            })
            .await;
        });
    }

    async fn at_ms(start: Instant, ms: u64) {
        tokio::time::sleep_until(start + Duration::from_millis(ms)).await;
    }

    #[test]
    fn test_pings_every_five_seconds() {
        run(
            |_tf2| {},
            async |fixture| {
                let start = Instant::now();
                at_ms(start, 12_000).await;

                let times: Vec<u128> = fixture
                    .tf2
                    .pings()
                    .into_iter()
                    .map(|(time, _)| time)
                    .collect();
                assert_eq!(times, [0, 5000, 10_000]);
            },
        );
    }

    #[test]
    fn test_paused_until_the_first_ping() {
        run(
            |tf2| tf2.answer(100, OK),
            async |fixture| {
                let start = Instant::now();
                assert_eq!(fixture.pause(), Some(AnalysisPause::WaitingForFirstPing));
                assert_eq!(fixture.status(), RconStatus::Unknown);

                at_ms(start, 200).await;
                assert_eq!(fixture.status(), RconStatus::Connected);
                assert_eq!(fixture.pause(), Some(AnalysisPause::Tf2Running));
                assert_eq!(*fixture.paused.lock().unwrap(), [true, true]);
            },
        );
    }

    #[test]
    fn test_the_first_failure_resumes() {
        run(
            |_tf2| {},
            async |fixture| {
                let start = Instant::now();
                at_ms(start, 100).await;

                assert_eq!(
                    fixture.status(),
                    RconStatus::Failed("Connection refused".into())
                );
                assert_eq!(fixture.pause(), None);
                assert_eq!(*fixture.paused.lock().unwrap(), [true, false]);
            },
        );
    }

    #[test]
    fn test_three_failures_in_a_row_resume() {
        run(
            |tf2| {
                tf2.answer(0, OK);
                tf2.answer(0, REFUSED);
                tf2.answer(0, Ok("unexpected"));
                tf2.answer(0, REFUSED);
            },
            async |fixture| {
                let start = Instant::now();
                at_ms(start, 10_100).await;
                assert_eq!(
                    fixture.status(),
                    RconStatus::Failed("Server returned an unexpected response".into())
                );
                assert_eq!(fixture.pause(), Some(AnalysisPause::Tf2Running));

                at_ms(start, 15_100).await;
                assert_eq!(fixture.pause(), None);
                assert_eq!(*fixture.paused.lock().unwrap(), [true, true, false]);
            },
        );
    }

    #[test]
    fn test_one_ping_at_a_time() {
        run(
            // A map load
            |tf2| tf2.answer(12_000, OK),
            async |fixture| {
                let start = Instant::now();
                at_ms(start, 16_000).await;

                let times: Vec<u128> = fixture
                    .tf2
                    .pings()
                    .into_iter()
                    .map(|(time, _)| time)
                    .collect();
                assert_eq!(times, [0, 15_000]);
            },
        );
    }

    #[test]
    fn test_new_password_is_tried_after_a_second() {
        run(
            |_tf2| {},
            async |fixture| {
                let start = Instant::now();
                at_ms(start, 1000).await;
                fixture.set_password("n");
                at_ms(start, 1500).await;
                fixture.set_password("new");
                at_ms(start, 3000).await;

                assert_eq!(
                    fixture.tf2.pings(),
                    [(0, "old".into()), (2500, "new".into())]
                );
            },
        );
    }

    #[test]
    fn test_answer_for_an_old_password_is_dropped() {
        run(
            |tf2| {
                tf2.answer(3000, OK);
                tf2.answer(0, REFUSED);
            },
            async |fixture| {
                let start = Instant::now();
                // While the first ping waits
                at_ms(start, 100).await;
                fixture.set_password("new");
                at_ms(start, 2000).await;
                // The ping with the old password still waits for its answer
                assert_eq!(fixture.status(), RconStatus::Unknown);

                at_ms(start, 3100).await;
                // Its success was dropped, and the new password's ping failed at once
                assert_eq!(
                    fixture.tf2.pings(),
                    [(0, "old".into()), (3000, "new".into())]
                );
                assert_eq!(
                    fixture.status(),
                    RconStatus::Failed("Connection refused".into())
                );
                assert_eq!(fixture.pause(), None);
            },
        );
    }

    #[test]
    fn test_no_ping_until_the_first_launch_is_answered() {
        run_with(
            true,
            |tf2| tf2.answer(0, OK),
            async |fixture| {
                let start = Instant::now();
                at_ms(start, 20_000).await;
                assert_eq!(fixture.tf2.pings(), []);
                assert_eq!(fixture.pause(), Some(AnalysisPause::WaitingForFirstPing));

                // The imported password is tried at once
                fixture.settings.send_modify(|settings| {
                    settings.first_launch = false;
                    settings.rcon_password = "imported".into();
                });
                at_ms(start, 20_100).await;
                assert_eq!(fixture.tf2.pings(), [(20_000, "imported".into())]);
                assert_eq!(fixture.status(), RconStatus::Connected);
            },
        );
    }

    #[test]
    fn test_other_settings_dont_delay_a_new_password() {
        run(
            |_tf2| {},
            async |fixture| {
                let start = Instant::now();
                at_ms(start, 1000).await;
                fixture.set_password("new");
                at_ms(start, 1500).await;
                fixture
                    .settings
                    .send_modify(|settings| settings.skip_trash = true);
                at_ms(start, 2100).await;

                assert_eq!(
                    fixture.tf2.pings(),
                    [(0, "old".into()), (2000, "new".into())]
                );
            },
        );
    }

    #[test]
    fn test_stops_with_the_settings() {
        run(
            |_tf2| {},
            async |fixture| {
                let start = Instant::now();
                at_ms(start, 100).await;
                drop(fixture.settings);
                at_ms(start, 20_000).await;

                assert_eq!(fixture.tf2.pings().len(), 1);
            },
        );
    }
}
