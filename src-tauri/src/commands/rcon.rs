#[tauri::command]
pub async fn send_rcon_command(command: String, password: String) -> Result<String, String> {
    fragbook_core::rcon::send_command(&command, &password)
        .await
        .map_err(|error| error.to_string())
}
