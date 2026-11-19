use fragbook_core::steam::{self, TF2DirError};

#[tauri::command]
pub fn get_tf2_dir() -> Result<String, TF2DirError> {
    steam::get_tf2_dir()
}
