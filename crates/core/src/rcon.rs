//! Commands for a running TF2, over RCON
//!
//! TF2 bans an address that fails 5 logins within 30 s (`sv_rcon_minfailures`,
//! `sv_rcon_minfailuretime`), counting failures further apart too, until it restarts or the user
//! lifts the ban, and closes every connection from a banned address before answering its login,
//! the right password's too. So a caller trying again should tell a wrong password
//! ([`Error::WrongPassword`]) apart, and [`is_listening`] tells whether TF2 runs without logging
//! in, which doesn't count as a failure.

use std::{io, time::Duration};

/// Where TF2 listens for RCON with the launch options the RCON setup page gives
/// (`-usercon … +hostport 27969`), over IPv4 only. Not `localhost`, which is `::1` too: a
/// connection fails with the error of the last address it tried, and where IPv6 is off, that's
/// `::1`'s `AddrNotAvailable` after 127.0.0.1's refusal, which alone tells that TF2 is closed.
const ADDRESS: &str = "127.0.0.1:27969";

/// How long TF2 gets to answer a command. It serves RCON from its main thread, so a map or demo
/// it's loading delays the answer for as long as the load takes; this only stops a game that
/// hangs for good from leaving the call waiting for ever.
const TIMEOUT: Duration = Duration::from_secs(30);

/// How long [`is_listening`] waits for TF2 to take the connection, which its main thread doesn't
/// need to
const LISTENING_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("TF2 refused the password")]
    WrongPassword,
    /// TF2 took the connection but closed it before answering the login, as it does from an
    /// address it banned after failed logins. The message says how to lift the ban.
    #[error(
        "TF2 blocks RCON from this computer after failed logins. Restart TF2, or enter removeip \
         127.0.0.1 in its console."
    )]
    Blocked,
    /// TF2 isn't listening, or closed the connection
    #[error(transparent)]
    Rcon(::rcon::Error),
    /// TF2 didn't answer within this long
    #[error("TF2 didn't answer within {} s", .0.as_secs())]
    Timeout(Duration),
}

impl Error {
    /// Whether nothing listens for RCON, as when TF2 is closed: the connection was refused. On
    /// this machine that comes at once, so a connection that times out or fails otherwise says
    /// nothing of whether TF2 runs.
    #[must_use]
    pub fn is_refused(&self) -> bool {
        matches!(
            self,
            Self::Rcon(::rcon::Error::Io(error)) if error.kind() == io::ErrorKind::ConnectionRefused
        )
    }
}

/// Sends `command` to TF2 on a new connection, logged in with `password`, and returns TF2's
/// answer
///
/// # Errors
/// If TF2 can't be reached, refuses the password, closes the connection before answering the
/// login, or doesn't answer within 30 s
pub async fn send_command(command: &str, password: &str) -> Result<String, Error> {
    let send = async {
        let mut connection = ::rcon::Connection::builder()
            .connect(ADDRESS, password)
            .await
            .map_err(login_error)?;

        connection.cmd(command).await.map_err(Error::Rcon)
    };

    tokio::time::timeout(TIMEOUT, send)
        .await
        .map_err(|_elapsed| Error::Timeout(TIMEOUT))?
}

/// Connects to TF2's RCON without logging in, and closes the connection: whether TF2 is
/// running with RCON open
///
/// # Errors
/// Why it isn't, as when nothing listens ([`Error::is_refused`]), or why that couldn't be told
pub async fn is_listening() -> Result<(), Error> {
    match tokio::time::timeout(LISTENING_TIMEOUT, tokio::net::TcpStream::connect(ADDRESS)).await {
        Ok(Ok(_connection)) => Ok(()),
        Ok(Err(error)) => Err(Error::Rcon(::rcon::Error::Io(error))),
        Err(_elapsed) => Err(Error::Timeout(LISTENING_TIMEOUT)),
    }
}

/// The error of a login: once TF2 took the connection, an end to it is a ban, as a connection
/// that can't be made fails as it's made
fn login_error(error: ::rcon::Error) -> Error {
    match error {
        ::rcon::Error::Auth => Error::WrongPassword,
        ::rcon::Error::Io(error)
            if matches!(
                error.kind(),
                io::ErrorKind::UnexpectedEof
                    | io::ErrorKind::ConnectionReset
                    | io::ErrorKind::ConnectionAborted
                    | io::ErrorKind::BrokenPipe
            ) =>
        {
            Error::Blocked
        }
        error => Error::Rcon(error),
    }
}

#[cfg(test)]
mod tests {
    use std::{io, time::Duration};

    use super::{Error, login_error};

    #[test]
    fn test_login_errors() {
        let io_error = |kind| ::rcon::Error::Io(io::Error::from(kind));

        assert!(matches!(
            login_error(::rcon::Error::Auth),
            Error::WrongPassword
        ));
        // As the experiments against TF2 ended, with its ban in place
        for kind in [io::ErrorKind::UnexpectedEof, io::ErrorKind::ConnectionReset] {
            assert!(matches!(login_error(io_error(kind)), Error::Blocked));
        }
        assert!(matches!(
            login_error(io_error(io::ErrorKind::ConnectionRefused)),
            Error::Rcon(_)
        ));
    }

    /// Only a refused connection says nothing listens
    #[test]
    fn test_refused() {
        let io_error = |kind| Error::Rcon(::rcon::Error::Io(io::Error::from(kind)));

        assert!(io_error(io::ErrorKind::ConnectionRefused).is_refused());
        assert!(!io_error(io::ErrorKind::TimedOut).is_refused());
        assert!(!Error::Timeout(Duration::from_secs(5)).is_refused());
        assert!(!Error::WrongPassword.is_refused());
    }

    #[test]
    fn test_a_timeout_says_how_long() {
        assert_eq!(
            Error::Timeout(Duration::from_secs(5)).to_string(),
            "TF2 didn't answer within 5 s"
        );
    }
}
