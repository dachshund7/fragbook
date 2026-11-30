//! Watches over RCON whether TF2 is running, and pauses background analysis while it is
//!
//! It pings TF2 every 5 seconds, one ping at a time: TF2 answers RCON from its main thread, so a
//! ping can wait as long as a map takes to load, and another would only queue behind it. A ping
//! that was sent with a password that has changed since is answered for nothing: the new password
//! is tried at once, as a new password is, and the answer counts only for what it says of TF2,
//! that it refused the password the ping was sent with, or was found closed.
//!
//! Failed logins are few, as TF2 bans an address after 5 of them, however far apart, until it
//! restarts, and refuses the right password from it then too (see `fragbook_core::rcon`). A new
//! password is tried once it has stayed the same for a second, so that typing one doesn't send a
//! failed login per keystroke, and a password TF2 refused isn't tried again while that TF2 runs:
//! the monitor checks every 5 seconds whether TF2 still listens, without logging in, and tries
//! it again once the password changes to one TF2 hasn't refused, a TF2 that closed is back, or a
//! command of the app's own logged in with it, as after the password was set in TF2's console.
//! TF2 counts as closed only where nothing listens: a check that fails otherwise, as by timing
//! out, says nothing of whether it runs. A ban doesn't stop the pings, which can't add to it, so
//! that the monitor finds out when it's lifted.
//!
//! Background analysis is paused from the start until the first ping answers, and while TF2 runs:
//! from a ping TF2 answered, the refused or banned ones too, until three in a row fail, so that
//! one failure, as during a map load, doesn't resume it at the worst moment. Before any ping
//! succeeded, the first failure resumes it.

use std::{fmt, future::Future, task::Poll};

use tokio::{
    runtime::Handle,
    sync::{mpsc, watch},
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

/// Why TF2 didn't answer a command
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    /// TF2 refused the password
    WrongPassword,
    /// TF2 closed the connection before answering the login, as it does from an address it
    /// banned after failed logins
    Blocked,
    /// Nothing listens for RCON, as when TF2 is closed, with why
    NotListening(String),
    /// Anything else, as a timeout, with why: TF2 may be running
    Other(String),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WrongPassword => f.write_str("TF2 refused the password"),
            // As the app's own commands say it
            Self::Blocked => fmt::Display::fmt(&fragbook_core::rcon::Error::Blocked, f),
            Self::NotListening(reason) | Self::Other(reason) => f.write_str(reason),
        }
    }
}

/// Sends commands to TF2: over RCON, or a fake in tests
pub(crate) trait Tf2: Send + Sync + 'static {
    /// TF2's answer to `command`, or why there is none
    fn send(
        &self,
        command: &str,
        password: &str,
    ) -> impl Future<Output = Result<String, Failure>> + Send;

    /// Whether TF2 is running with RCON open, found without logging in, or why it isn't
    /// ([`Failure::NotListening`]), or why that couldn't be told ([`Failure::Other`])
    fn is_listening(&self) -> impl Future<Output = Result<(), Failure>> + Send;
}

/// One TF2, shared: the monitor's and the clip recordings'
impl<T: Tf2> Tf2 for std::sync::Arc<T> {
    fn send(
        &self,
        command: &str,
        password: &str,
    ) -> impl Future<Output = Result<String, Failure>> + Send {
        (**self).send(command, password)
    }

    fn is_listening(&self) -> impl Future<Output = Result<(), Failure>> + Send {
        (**self).is_listening()
    }
}

/// TF2 over RCON, on this machine
pub(crate) struct Rcon;

impl Tf2 for Rcon {
    async fn send(&self, command: &str, password: &str) -> Result<String, Failure> {
        use fragbook_core::rcon::{Error, send_command};

        send_command(command, password)
            .await
            .map_err(|error| match error {
                Error::WrongPassword => Failure::WrongPassword,
                Error::Blocked => Failure::Blocked,
                error => other_failure(&error),
            })
    }

    async fn is_listening(&self) -> Result<(), Failure> {
        fragbook_core::rcon::is_listening()
            .await
            .map_err(|error| other_failure(&error))
    }
}

/// The failure an error other than a refused password or a ban is
fn other_failure(error: &fragbook_core::rcon::Error) -> Failure {
    if error.is_refused() {
        Failure::NotListening(error.to_string())
    } else {
        Failure::Other(error.to_string())
    }
}

/// What the monitor publishes, and where it's told of the app's own logins
#[derive(Clone, Debug)]
pub(crate) struct Channels {
    pub status: watch::Receiver<RconStatus>,
    /// The pause, once `set_paused` has applied it
    pub pause: watch::Receiver<Option<AnalysisPause>>,
    pub logins: Logins,
}

/// What TF2 made of a login of the app's own
#[derive(Clone, Debug, PartialEq, Eq)]
enum Login {
    Accepted(Password),
    Refused(Password),
}

/// Where the app tells the monitor what TF2 made of the logins of its own commands, as the RCON
/// setup page's test and the plays send: so that it doesn't log in again with a password TF2
/// refused, nor keep from trying one TF2 took
#[derive(Clone, Debug)]
pub(crate) struct Logins(mpsc::UnboundedSender<Login>);

impl Logins {
    /// TF2 answered a command sent with `password` with `result`
    pub(crate) fn tell<T>(
        &self,
        password: Password,
        result: &Result<T, fragbook_core::rcon::Error>,
    ) {
        let login = match result {
            Ok(_answer) => Login::Accepted(password),
            Err(fragbook_core::rcon::Error::WrongPassword) => Login::Refused(password),
            // Says nothing of the password
            Err(_error) => return,
        };
        if let Err(error) = self.0.send(login) {
            log::trace!("The RCON monitor has stopped: {error}");
        }
    }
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
) -> Channels {
    let (status_sender, status) = watch::channel(RconStatus::Unknown);
    let (logins_sender, logins) = mpsc::unbounded_channel();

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
            logins,
            status: status_sender,
            pause: pause_sender,
            wanted_pause: first_pause,
            failures_in_a_row: FAILURES_UNTIL_CLOSED,
            refused: Vec::new(),
            closed_since: false,
        };

        tokio::spawn(debounce_password(settings, password_sender));
        monitor.run().await;
    });

    Channels {
        status,
        pause,
        logins: Logins(logins_sender),
    }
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
    /// What TF2 made of the app's own logins
    logins: mpsc::UnboundedReceiver<Login>,
    status: watch::Sender<RconStatus>,
    pause: watch::Sender<Option<AnalysisPause>>,
    /// The pause last applied
    wanted_pause: Option<AnalysisPause>,
    failures_in_a_row: u32,
    /// The passwords TF2 refused, not to be tried again while that TF2 runs
    refused: Vec<Password>,
    /// Whether TF2 was found closed since it refused them, so that a TF2 listening now is another
    closed_since: bool,
}

/// What ended a wait for the next ping
enum Woken {
    Password,
    Login(Login),
    /// The settings closed
    Closed,
}

impl<T: Tf2> Monitor<T> {
    async fn run(mut self) {
        let mut next_ping = Instant::now();

        loop {
            // The next interval, a new password, or a login of the app's, whichever comes first
            let woken = tokio::time::timeout_at(next_ping, self.woken()).await;
            match woken {
                Ok(Woken::Closed) => return,
                Ok(Woken::Login(login)) => self.logged_in(login),
                // Due, or a new password
                Ok(Woken::Password) | Err(_) => {}
            }
            while let Ok(login) = self.logins.try_recv() {
                self.logged_in(login);
            }

            if self.refused.contains(&self.password.borrow()) {
                self.check_listening().await;
            } else {
                self.ping().await;
            }

            // Intervals that passed during a slow ping are skipped
            let now = Instant::now();
            while next_ping <= now {
                next_ping += PING_INTERVAL;
            }
        }
    }

    /// Waits for a new password or a login of the app's. The password closes when the settings
    /// do; the logins, which close only with the app, don't end the wait.
    async fn woken(&mut self) -> Woken {
        let Self {
            password, logins, ..
        } = self;
        let mut changed = std::pin::pin!(password.changed());

        std::future::poll_fn(|context| {
            if let Poll::Ready(changed) = changed.as_mut().poll(context) {
                return Poll::Ready(match changed {
                    Ok(()) => Woken::Password,
                    Err(_closed) => Woken::Closed,
                });
            }
            match logins.poll_recv(context) {
                Poll::Ready(Some(login)) => Poll::Ready(Woken::Login(login)),
                Poll::Ready(None) | Poll::Pending => Poll::Pending,
            }
        })
        .await
    }

    /// What TF2 made of a login of the app's own
    fn logged_in(&mut self, login: Login) {
        self.forget_earlier_refusals();
        match login {
            Login::Accepted(password) => self.refused.retain(|refused| *refused != password),
            Login::Refused(password) => self.refuse(password),
        }
    }

    /// TF2 refused `password`, which isn't tried again while it runs
    fn refuse(&mut self, password: Password) {
        if !self.refused.contains(&password) {
            self.refused.push(password);
        }
    }

    /// TF2 runs: if it was found closed since it refused passwords, it's another TF2, which may
    /// take them
    fn forget_earlier_refusals(&mut self) {
        if self.closed_since {
            self.refused.clear();
            self.closed_since = false;
        }
    }

    /// Pings with the current password. An answer that comes after the password changed counts
    /// only for what it says of TF2 ([`Self::superseded`]): the change, which this leaves unseen,
    /// wakes [`Self::run`] at once, which tries the new password as it tries any, not logging in
    /// with one TF2 refused, nor before the app's own logins have been heard.
    async fn ping(&mut self) {
        let password = self.password.borrow_and_update().clone();
        let answer = self.tf2.send(PING_COMMAND, password.as_str()).await;

        if *self.password.borrow() == password {
            self.handle_answer(answer, password);
        } else {
            self.superseded(&answer, password);
        }
    }

    /// What the answer to a ping with `password`, which has changed since, says of TF2 all the
    /// same: that it refused `password`, which isn't tried again while it runs, or that it was
    /// found closed. The status and the pause wait for the current password's answer.
    fn superseded(&mut self, answer: &Result<String, Failure>, password: Password) {
        match answer {
            Err(Failure::WrongPassword) => {
                self.forget_earlier_refusals();
                self.refuse(password);
            }
            Err(failure) => self.note_closed(failure),
            Ok(_answer) => {}
        }
    }

    /// While the password is refused: whether TF2 still runs, found without logging in. Once a
    /// TF2 that closed is back, as when it restarted with other launch options, the password is
    /// tried again.
    async fn check_listening(&mut self) {
        match self.tf2.is_listening().await {
            Ok(()) if self.closed_since => {
                self.forget_earlier_refusals();
                self.ping().await;
            }
            // Refused still, which the status says, as the last ping may have been another
            // password's that TF2 took. Unless the password changed meanwhile to one TF2 didn't
            // refuse, which is tried at once.
            Ok(()) => {
                if self.refused.contains(&self.password.borrow()) {
                    self.set_status(RconStatus::Failed(Failure::WrongPassword.to_string()));
                }
                self.running();
            }
            Err(failure) => self.not_answered(&failure),
        }
    }

    fn handle_answer(&mut self, answer: Result<String, Failure>, password: Password) {
        match answer {
            Ok(answer) if answer == PING_ANSWER => {
                self.set_status(RconStatus::Connected);
                self.running();
            }
            Ok(_answer) => self.failed("Server returned an unexpected response".to_owned()),
            // TF2 answered these, so it runs
            Err(failure @ Failure::WrongPassword) => {
                self.forget_earlier_refusals();
                self.refuse(password);
                self.set_status(RconStatus::Failed(failure.to_string()));
                self.running();
            }
            Err(failure @ Failure::Blocked) => {
                self.set_status(RconStatus::Failed(failure.to_string()));
                self.running();
            }
            Err(failure) => self.not_answered(&failure),
        }
    }

    /// TF2 runs: background analysis pauses
    fn running(&mut self) {
        self.forget_earlier_refusals();
        self.failures_in_a_row = 0;
        self.set_pause(Some(AnalysisPause::Tf2Running));
    }

    /// TF2 didn't answer, for `failure`, which finds it closed only where nothing listens
    fn not_answered(&mut self, failure: &Failure) {
        self.note_closed(failure);
        self.failed(failure.to_string());
    }

    /// Notes that TF2 was found closed if `failure` is that nothing listens, so that a TF2
    /// listening after it is another, which may take the passwords refused before
    fn note_closed(&mut self, failure: &Failure) {
        if matches!(failure, Failure::NotListening(_)) {
            self.closed_since = !self.refused.is_empty();
        }
    }

    /// TF2 didn't answer, for `reason`: after a few times in a row, it counts as closed
    fn failed(&mut self, reason: String) {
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

    use fragbook_core::rcon;

    use super::{Channels, Failure, RconStatus, Tf2, start};
    use crate::{
        progress::AnalysisPause,
        settings::{Password, Settings},
    };

    /// An answer after a delay
    type Answer = (Duration, Result<String, Failure>);

    /// What a check of whether TF2 listens finds, after a delay
    type Check = (Duration, Result<(), Failure>);

    /// A TF2 that answers each ping, and each check of whether it listens, after a delay, as
    /// scripted, and records when it was pinged with which password, and when checked
    #[derive(Clone, Default)]
    struct FakeTf2 {
        answers: Arc<Mutex<VecDeque<Answer>>>,
        pings: Arc<Mutex<Vec<(Duration, String)>>>,
        listening: Arc<Mutex<VecDeque<Check>>>,
        checks: Arc<Mutex<Vec<Duration>>>,
        start: Arc<Mutex<Option<Instant>>>,
    }

    impl FakeTf2 {
        fn answer(&self, after_ms: u64, answer: Result<&str, &str>) {
            self.fail_or_answer(
                after_ms,
                answer
                    .map(str::to_owned)
                    .map_err(|reason| Failure::NotListening(reason.to_owned())),
            );
        }

        fn fail(&self, after_ms: u64, failure: Failure) {
            self.fail_or_answer(after_ms, Err(failure));
        }

        fn fail_or_answer(&self, after_ms: u64, answer: Result<String, Failure>) {
            self.answers
                .lock()
                .unwrap()
                .push_back((Duration::from_millis(after_ms), answer));
        }

        /// The answer to the next check of whether TF2 listens
        fn listen(&self, listening: bool) {
            self.listen_after(0, listening);
        }

        /// [`Self::listen`], after a delay
        fn listen_after(&self, after_ms: u64, listening: bool) {
            self.check_finds_after(
                after_ms,
                if listening {
                    Ok(())
                } else {
                    Err(Failure::NotListening("Connection refused".into()))
                },
            );
        }

        fn check_finds(&self, found: Result<(), Failure>) {
            self.check_finds_after(0, found);
        }

        fn check_finds_after(&self, after_ms: u64, found: Result<(), Failure>) {
            self.listening
                .lock()
                .unwrap()
                .push_back((Duration::from_millis(after_ms), found));
        }

        fn since_start(&self) -> Duration {
            self.start.lock().unwrap().unwrap().elapsed()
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

        /// The time of each check of whether TF2 listens since the start, in ms
        fn checks(&self) -> Vec<u128> {
            self.checks
                .lock()
                .unwrap()
                .iter()
                .map(Duration::as_millis)
                .collect()
        }
    }

    impl Tf2 for FakeTf2 {
        async fn send(&self, command: &str, password: &str) -> Result<String, Failure> {
            assert_eq!(command, "echo ping");
            self.pings
                .lock()
                .unwrap()
                .push((self.since_start(), password.to_owned()));
            // Unscripted pings fail at once, as when TF2 isn't running
            let (delay, answer) = self.answers.lock().unwrap().pop_front().unwrap_or((
                Duration::ZERO,
                Err(Failure::NotListening("Connection refused".into())),
            ));
            sleep(delay).await;
            answer
        }

        fn is_listening(&self) -> impl Future<Output = Result<(), Failure>> + Send {
            self.checks.lock().unwrap().push(self.since_start());
            // As for pings, unscripted ones find TF2 closed
            let (delay, found) = self.listening.lock().unwrap().pop_front().unwrap_or((
                Duration::ZERO,
                Err(Failure::NotListening("Connection refused".into())),
            ));
            async move {
                sleep(delay).await;
                found
            }
        }
    }

    const OK: Result<&str, &str> = Ok("ping \n");
    const REFUSED: Result<&str, &str> = Err("Connection refused");

    struct Fixture {
        tf2: FakeTf2,
        settings: watch::Sender<Settings>,
        receivers: Channels,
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
    fn test_a_refused_password_isnt_tried_again() {
        run(
            |tf2| {
                tf2.fail(0, Failure::WrongPassword);
                for _ in 0..3 {
                    tf2.listen(true);
                }
            },
            async |fixture| {
                let start = Instant::now();
                at_ms(start, 15_100).await;

                // One failed login, then checks that TF2 still runs, which don't log in
                assert_eq!(fixture.tf2.pings(), [(0, "old".into())]);
                assert_eq!(fixture.tf2.checks(), [5000, 10_000, 15_000]);
                assert_eq!(
                    fixture.status(),
                    RconStatus::Failed(Failure::WrongPassword.to_string())
                );
                assert_eq!(fixture.pause(), Some(AnalysisPause::Tf2Running));
            },
        );
    }

    #[test]
    fn test_a_refused_password_is_tried_again_once_changed() {
        run(
            |tf2| {
                tf2.fail(0, Failure::WrongPassword);
                tf2.answer(0, OK);
            },
            async |fixture| {
                let start = Instant::now();
                at_ms(start, 1000).await;
                fixture.set_password("new");
                at_ms(start, 2100).await;

                assert_eq!(
                    fixture.tf2.pings(),
                    [(0, "old".into()), (2000, "new".into())]
                );
                assert_eq!(fixture.status(), RconStatus::Connected);
            },
        );
    }

    #[test]
    fn test_a_refused_password_is_tried_again_once_tf2_restarts() {
        run(
            |tf2| {
                tf2.fail(0, Failure::WrongPassword);
                tf2.listen(true);
                // Closed, then back with other launch options
                tf2.listen(false);
                tf2.listen(true);
                tf2.answer(0, OK);
            },
            async |fixture| {
                let start = Instant::now();
                at_ms(start, 10_100).await;
                assert_eq!(
                    fixture.status(),
                    RconStatus::Failed("Connection refused".into())
                );

                at_ms(start, 15_100).await;
                assert_eq!(fixture.tf2.checks(), [5000, 10_000, 15_000]);
                assert_eq!(
                    fixture.tf2.pings(),
                    [(0, "old".into()), (15_000, "old".into())]
                );
                assert_eq!(fixture.status(), RconStatus::Connected);
            },
        );
    }

    /// A password TF2 refused is refused still after another that it took, and the status says so
    #[test]
    fn test_a_refused_password_switched_back_to() {
        run(
            |tf2| {
                tf2.fail(0, Failure::WrongPassword);
                tf2.answer(0, OK);
                tf2.listen(true);
            },
            async |fixture| {
                let start = Instant::now();
                at_ms(start, 1000).await;
                fixture.set_password("new");
                at_ms(start, 2100).await;
                assert_eq!(fixture.status(), RconStatus::Connected);

                fixture.set_password("old");
                at_ms(start, 3200).await;
                assert_eq!(
                    fixture.tf2.pings(),
                    [(0, "old".into()), (2000, "new".into())]
                );
                assert_eq!(fixture.tf2.checks(), [3100]);
                assert_eq!(
                    fixture.status(),
                    RconStatus::Failed(Failure::WrongPassword.to_string())
                );
            },
        );
    }

    /// A password TF2 refused is refused still when switched back to while the ping of another
    /// waits, whose answer then counts for nothing
    #[test]
    fn test_a_refused_password_switched_back_to_while_a_ping_waits() {
        run(
            |tf2| {
                tf2.fail(0, Failure::WrongPassword);
                tf2.answer(3000, OK);
                tf2.listen(true);
            },
            async |fixture| {
                let start = Instant::now();
                at_ms(start, 1000).await;
                fixture.set_password("new");
                // While its ping, from 2000 on, waits
                at_ms(start, 2500).await;
                fixture.set_password("old");

                at_ms(start, 5100).await;
                assert_eq!(
                    fixture.tf2.pings(),
                    [(0, "old".into()), (2000, "new".into())]
                );
                assert_eq!(fixture.tf2.checks(), [5000]);
                assert_eq!(
                    fixture.status(),
                    RconStatus::Failed(Failure::WrongPassword.to_string())
                );
            },
        );
    }

    /// A password that TF2 refused once it had changed is refused all the same
    #[test]
    fn test_a_refusal_of_a_password_changed_since_counts() {
        run(
            |tf2| {
                tf2.fail(3000, Failure::WrongPassword);
                tf2.answer(0, OK);
                tf2.listen(true);
            },
            async |fixture| {
                let start = Instant::now();
                at_ms(start, 100).await;
                fixture.set_password("new");
                at_ms(start, 3100).await;
                assert_eq!(fixture.status(), RconStatus::Connected);

                fixture.set_password("old");
                at_ms(start, 4200).await;
                assert_eq!(
                    fixture.tf2.pings(),
                    [(0, "old".into()), (3000, "new".into())]
                );
                assert_eq!(fixture.tf2.checks(), [4100]);
                assert_eq!(
                    fixture.status(),
                    RconStatus::Failed(Failure::WrongPassword.to_string())
                );
            },
        );
    }

    /// A new password that a command of the app's got refused while a ping waited isn't tried
    /// once the ping answers
    #[test]
    fn test_a_login_of_the_app_refused_while_a_ping_waits() {
        run(
            |tf2| {
                tf2.answer(3000, OK);
                tf2.listen(true);
            },
            async |fixture| {
                let start = Instant::now();
                at_ms(start, 100).await;
                fixture.set_password("new");
                at_ms(start, 1500).await;
                fixture.receivers.logins.tell(
                    Password::from("new"),
                    &Err::<(), _>(rcon::Error::WrongPassword),
                );

                at_ms(start, 3100).await;
                assert_eq!(fixture.tf2.pings(), [(0, "old".into())]);
                assert_eq!(fixture.tf2.checks(), [3000]);
                assert_eq!(
                    fixture.status(),
                    RconStatus::Failed(Failure::WrongPassword.to_string())
                );
            },
        );
    }

    /// A check of whether TF2 listens that finds the password changed meanwhile, to one TF2
    /// didn't refuse, doesn't say it's refused
    #[test]
    fn test_a_password_changed_while_a_check_waits() {
        run(
            |tf2| {
                tf2.fail(0, Failure::WrongPassword);
                tf2.answer(0, OK);
                tf2.listen_after(3000, true);
                tf2.answer(1000, OK);
            },
            async |fixture| {
                let start = Instant::now();
                at_ms(start, 1000).await;
                fixture.set_password("new");
                at_ms(start, 2100).await;
                assert_eq!(fixture.status(), RconStatus::Connected);
                // Checked from 3100 to 6100, and "new" again while it waits
                fixture.set_password("old");
                at_ms(start, 3200).await;
                fixture.set_password("new");

                // While "new" is pinged again
                at_ms(start, 6500).await;
                assert_eq!(fixture.status(), RconStatus::Connected);
                at_ms(start, 7200).await;
                assert_eq!(
                    fixture.tf2.pings(),
                    [
                        (0, "old".into()),
                        (2000, "new".into()),
                        (6100, "new".into())
                    ]
                );
                assert_eq!(fixture.tf2.checks(), [3100]);
                assert_eq!(fixture.status(), RconStatus::Connected);
            },
        );
    }

    /// Of several passwords TF2 refused, none is tried again
    #[test]
    fn test_refused_passwords_arent_tried_again() {
        run(
            |tf2| {
                tf2.fail(0, Failure::WrongPassword);
                tf2.fail(0, Failure::WrongPassword);
                tf2.listen(true);
            },
            async |fixture| {
                let start = Instant::now();
                at_ms(start, 1000).await;
                fixture.set_password("new");
                at_ms(start, 2100).await;
                fixture.set_password("old");
                at_ms(start, 3200).await;

                assert_eq!(
                    fixture.tf2.pings(),
                    [(0, "old".into()), (2000, "new".into())]
                );
                assert_eq!(fixture.tf2.checks(), [3100]);
            },
        );
    }

    /// A check that fails otherwise than finding nothing listening, as by timing out, doesn't
    /// find TF2 closed, so the password isn't tried again when the next finds it
    #[test]
    fn test_a_failed_check_isnt_tf2_closing() {
        run(
            |tf2| {
                tf2.fail(0, Failure::WrongPassword);
                tf2.check_finds(Err(Failure::Other("TF2 didn't answer within 5 s".into())));
                tf2.listen(true);
            },
            async |fixture| {
                let start = Instant::now();
                at_ms(start, 5100).await;
                assert_eq!(
                    fixture.status(),
                    RconStatus::Failed("TF2 didn't answer within 5 s".into())
                );

                at_ms(start, 10_100).await;
                assert_eq!(fixture.tf2.pings(), [(0, "old".into())]);
                assert_eq!(fixture.tf2.checks(), [5000, 10_000]);
                assert_eq!(
                    fixture.status(),
                    RconStatus::Failed(Failure::WrongPassword.to_string())
                );
            },
        );
    }

    /// A ping that finds nothing listening finds TF2 closed, as a check does, so a password it
    /// refused before is tried again once it's back
    #[test]
    fn test_a_refused_password_is_tried_again_after_a_ping_found_tf2_closed() {
        run(
            |tf2| {
                tf2.fail(0, Failure::WrongPassword);
                // Of "new", as TF2 closed
                tf2.answer(0, REFUSED);
                tf2.listen(true);
                tf2.answer(0, OK);
            },
            async |fixture| {
                let start = Instant::now();
                at_ms(start, 1000).await;
                fixture.set_password("new");
                at_ms(start, 2100).await;
                // Back with other launch options
                fixture.set_password("old");
                at_ms(start, 3200).await;

                assert_eq!(fixture.tf2.checks(), [3100]);
                assert_eq!(
                    fixture.tf2.pings(),
                    [
                        (0, "old".into()),
                        (2000, "new".into()),
                        (3100, "old".into())
                    ]
                );
                assert_eq!(fixture.status(), RconStatus::Connected);
            },
        );
    }

    /// A command of the app's own that logged in with a refused password, as after the user set
    /// it in TF2's console, has the monitor ping with it again at once
    #[test]
    fn test_a_login_of_the_app_takes_a_refusal_back() {
        run(
            |tf2| {
                tf2.fail(0, Failure::WrongPassword);
                tf2.answer(0, OK);
            },
            async |fixture| {
                let start = Instant::now();
                at_ms(start, 1000).await;
                fixture
                    .receivers
                    .logins
                    .tell(Password::from("old"), &Ok::<_, rcon::Error>(()));
                at_ms(start, 1100).await;

                assert_eq!(
                    fixture.tf2.pings(),
                    [(0, "old".into()), (1000, "old".into())]
                );
                assert_eq!(fixture.status(), RconStatus::Connected);
            },
        );
    }

    /// One that TF2 refused has it checked rather than pinged, which would fail again
    #[test]
    fn test_a_login_of_the_app_refused() {
        run(
            |tf2| {
                tf2.answer(0, OK);
                tf2.listen(true);
                tf2.listen(true);
            },
            async |fixture| {
                let start = Instant::now();
                at_ms(start, 1000).await;
                fixture.receivers.logins.tell(
                    Password::from("old"),
                    &Err::<(), _>(rcon::Error::WrongPassword),
                );
                at_ms(start, 1100).await;
                assert_eq!(
                    fixture.status(),
                    RconStatus::Failed(Failure::WrongPassword.to_string())
                );

                at_ms(start, 5100).await;
                assert_eq!(fixture.tf2.pings(), [(0, "old".into())]);
                assert_eq!(fixture.tf2.checks(), [1000, 5000]);
            },
        );
    }

    #[test]
    fn test_pings_go_on_while_blocked() {
        run(
            |tf2| {
                tf2.fail(0, Failure::Blocked);
                tf2.fail(0, Failure::Blocked);
                tf2.answer(0, OK);
            },
            async |fixture| {
                let start = Instant::now();
                at_ms(start, 100).await;
                assert_eq!(
                    fixture.status(),
                    RconStatus::Failed(Failure::Blocked.to_string())
                );
                assert_eq!(fixture.pause(), Some(AnalysisPause::Tf2Running));

                // The ban lifted between the second ping and the third
                at_ms(start, 10_100).await;
                assert_eq!(fixture.tf2.pings().len(), 3);
                assert_eq!(fixture.tf2.checks(), [] as [u128; 0]);
                assert_eq!(fixture.status(), RconStatus::Connected);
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
