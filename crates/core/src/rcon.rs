//! Commands for a running TF2, over RCON

use std::time::Duration;

/// Where TF2 listens for RCON with the launch options the RCON setup page gives
/// (`-usercon … +hostport 27969`)
const ADDRESS: &str = "localhost:27969";

/// How long TF2 gets to answer a command. It serves RCON from its main thread, so a map or demo
/// it's loading delays the answer for as long as the load takes; this only stops a game that
/// hangs for good from leaving the call waiting for ever.
const TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// TF2 isn't listening, refused the password, or closed the connection
    #[error(transparent)]
    Rcon(#[from] ::rcon::Error),
    #[error("TF2 didn't answer within {} s", TIMEOUT.as_secs())]
    Timeout,
}

/// Sends `command` to TF2 on a new connection, logged in with `password`, and returns TF2's
/// answer
///
/// # Errors
/// If TF2 can't be reached, refuses the password, or doesn't answer within 30 s
pub async fn send_command(command: &str, password: &str) -> Result<String, Error> {
    let send = async {
        let answer = ::rcon::Connection::builder()
            .connect(ADDRESS, password)
            .await?
            .cmd(command)
            .await?;

        Ok(answer)
    };

    tokio::time::timeout(TIMEOUT, send)
        .await
        .map_err(|_elapsed| Error::Timeout)?
}
