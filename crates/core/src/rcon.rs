use std::time::Duration;

/// How long TF2 gets to answer a command. It serves RCON from its main thread, so a map or demo
/// it's loading delays the answer for as long as the load takes; this only stops a game that
/// hangs for good from leaving the call waiting for ever.
const TIMEOUT: Duration = Duration::from_secs(30);

#[tauri::command]
pub async fn send_rcon_command(command: String, password: String) -> Result<String, String> {
    let send = async {
        rcon::Connection::builder()
            .connect("localhost:27969", &password)
            .await
            .map_err(|error| error.to_string())?
            .cmd(&command)
            .await
            .map_err(|error| error.to_string())
    };

    tokio::time::timeout(TIMEOUT, send)
        .await
        .map_err(|_elapsed| format!("TF2 didn't answer within {} s", TIMEOUT.as_secs()))?
}
