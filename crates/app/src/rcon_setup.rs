//! The RCON setup page: the launch options that let Fragbook control TF2, and the connection test

/// The command the connection test sends
pub const TEST_COMMAND: &str = "echo test";

/// Where TF2's launch options are set
pub const TF2_PROPERTIES_URL: &str = "steam://gameproperties/440";

/// The launch options to give TF2, which open RCON on port 27969 with `password`
#[must_use]
pub fn launch_options(password: &str) -> String {
    format!("-usercon +rcon_password {password} +ip 0.0.0.0 +hostport 27969 +net_start")
}

/// Whether `answer` is TF2's answer to [`TEST_COMMAND`]
#[must_use]
pub fn is_test_answer(answer: &str) -> bool {
    answer.trim() == "test"
}

#[cfg(test)]
mod tests {
    use super::{is_test_answer, launch_options};

    #[test]
    fn test_launch_options() {
        assert_eq!(
            launch_options("abc"),
            "-usercon +rcon_password abc +ip 0.0.0.0 +hostport 27969 +net_start"
        );
    }

    #[test]
    fn test_test_answer() {
        assert!(is_test_answer("test \n"));
        assert!(!is_test_answer("Unknown command"));
    }
}
