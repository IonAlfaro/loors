//! A command that Loors runs beside the work of the agent, such as a hook or a formatter, in
//! the same shell and sandbox as the commands of the agent.

use super::*;

pub(super) struct SideCommand<'a> {
    pub(super) root: &'a Path,
    pub(super) script: &'a str,
    pub(super) input: String,
    pub(super) env: &'a [(&'a str, &'a str)],
    pub(super) seconds: u64,
}

pub(super) struct Ended {
    pub(super) code: Option<i32>,
    pub(super) stdout: String,
    stderr: String,
}

impl Ended {
    pub(super) fn printed(&self) -> String {
        format!("{}\n{}", self.stdout.trim_end(), self.stderr.trim())
    }
}

impl SideCommand<'_> {
    pub(super) async fn run(&self, cancel: &Arc<AtomicBool>) -> Result<Ended, String> {
        let mut command = crate::tools::commands::shell_command(self.root, self.script)?;
        command.envs(self.env.iter().copied());
        let ended = crate::tools::commands::bounded_output_with_input(
            &mut command,
            self.seconds,
            Some(self.input.as_bytes()),
        );
        let stopped = async {
            while !cancel.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
        };
        let output = tokio::select! {
            ended = ended => ended.map_err(|error| match error.kind() {
                std::io::ErrorKind::TimedOut => format!("It took more than {} s.", self.seconds),
                _ => error.to_string(),
            })?,
            _ = stopped => return Err("Stopped by the user.".into()),
        };
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        Ok(Ended {
            code: output.status.code(),
            stdout: text(&output.stdout),
            stderr: text(&output.stderr),
        })
    }
}
