//! The RCON setup page, and the RCON console that debug builds have
//!
//! Both send commands over RCON with the current password. Their replies come back to the page
//! that sent them, so the two never see each other's answers.

use super::{Command, Context, UiEffect};
use crate::{
    rcon_setup,
    request::{Reply, Request},
};

/// How the connection test went
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TestResult {
    Running,
    Succeeded,
    /// Why it failed, to show
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetupMsg {
    /// Copies the launch options
    Copy,
    /// Opens TF2's properties in Steam, where the launch options go
    OpenProperties,
    /// Tests the connection
    Test,
}

/// The launch options to give TF2, and the connection test
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RconSetup {
    test: Option<TestResult>,
}

impl RconSetup {
    /// The launch options, with the current password
    #[must_use]
    pub fn launch_options(context: &Context) -> String {
        rcon_setup::launch_options(context.settings.rcon_password.as_str())
    }

    /// How the last test went, if one ran
    #[must_use]
    pub const fn test(&self) -> Option<&TestResult> {
        self.test.as_ref()
    }

    pub fn update(&mut self, msg: SetupMsg, context: &Context) -> Vec<Command> {
        match msg {
            SetupMsg::Copy => vec![Command::Ui(UiEffect::Copy(Self::launch_options(context)))],
            SetupMsg::OpenProperties => vec![Command::Ui(UiEffect::OpenUri(
                rcon_setup::TF2_PROPERTIES_URL.into(),
            ))],
            SetupMsg::Test => {
                if self.test == Some(TestResult::Running) {
                    return Vec::new();
                }
                self.test = Some(TestResult::Running);
                vec![Command::Request(Request::Rcon {
                    command: rcon_setup::TEST_COMMAND.into(),
                })]
            }
        }
    }

    pub fn reply(&mut self, reply: Reply) {
        if let Reply::Rcon { command, result } = reply
            && command == rcon_setup::TEST_COMMAND
        {
            self.test = Some(match result {
                Ok(answer) if rcon_setup::is_test_answer(&answer) => TestResult::Succeeded,
                Ok(answer) => TestResult::Failed(format!("Unexpected RCON response: \"{answer}\"")),
                Err(error) => {
                    TestResult::Failed(format!("Failed to send RCON command. Reason: {error}"))
                }
            });
        }
    }
}

/// A line of the console's scrollback
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    /// A command sent
    Request(String),
    /// TF2's answer
    Response(String),
    /// Why a command got no answer
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConsoleMsg {
    /// Sends a command
    Send(String),
}

/// A console for RCON commands, for development
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RconConsole {
    lines: Vec<Line>,
}

impl RconConsole {
    #[must_use]
    pub fn lines(&self) -> &[Line] {
        &self.lines
    }

    pub fn update(&mut self, msg: ConsoleMsg) -> Vec<Command> {
        let ConsoleMsg::Send(command) = msg;
        if command.trim().is_empty() {
            return Vec::new();
        }
        self.lines.push(Line::Request(command.clone()));

        vec![Command::Request(Request::Rcon { command })]
    }

    pub fn reply(&mut self, reply: Reply) {
        if let Reply::Rcon { result, .. } = reply {
            self.lines.push(match result {
                Ok(answer) => Line::Response(answer),
                Err(error) => Line::Error(error),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ConsoleMsg, Line, RconConsole, RconSetup, SetupMsg, TestResult};
    use crate::{
        request::{Reply, Request},
        screens::{Command, UiEffect, tests::context},
    };

    #[test]
    fn test_setup() {
        let context = context();
        let mut setup = RconSetup::default();

        assert_eq!(
            setup.update(SetupMsg::Copy, &context),
            [Command::Ui(UiEffect::Copy(RconSetup::launch_options(
                &context
            )))]
        );
        assert_eq!(
            setup.update(SetupMsg::Test, &context),
            [Command::Request(Request::Rcon {
                command: "echo test".into()
            })]
        );
        // One test at a time
        assert_eq!(setup.update(SetupMsg::Test, &context), []);

        setup.reply(Reply::Rcon {
            command: "echo test".into(),
            result: Ok("test \n".into()),
        });
        assert_eq!(setup.test(), Some(&TestResult::Succeeded));

        setup.update(SetupMsg::Test, &context);
        setup.reply(Reply::Rcon {
            command: "echo test".into(),
            result: Err("Connection refused".into()),
        });
        assert_eq!(
            setup.test(),
            Some(&TestResult::Failed(
                "Failed to send RCON command. Reason: Connection refused".into()
            ))
        );
    }

    #[test]
    fn test_console() {
        let mut console = RconConsole::default();

        assert_eq!(console.update(ConsoleMsg::Send("  ".into())), []);
        console.update(ConsoleMsg::Send("status".into()));
        console.reply(Reply::Rcon {
            command: "status".into(),
            result: Ok("hostname: x".into()),
        });

        assert_eq!(
            console.lines(),
            [
                Line::Request("status".into()),
                Line::Response("hostname: x".into())
            ]
        );
    }
}
