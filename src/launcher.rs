//! Starting and stopping the ComfyUI container with Docker Compose.
//!
//! The compose file is built into the binary, so that this works from any folder.
//! In the MCP server standard output is the protocol: a child process never
//! inherits it.

use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

/// `docker/compose.yaml`, the same file `mise run comfy:up` uses.
const COMPOSE_YAML: &str = include_str!("../docker/compose.yaml");
/// The image `compose.yaml` names; a test keeps the two together.
const IMAGE: &str = "comfy-draw/comfyui:v0.46.0";
/// How long `up` waits for ComfyUI's health check.
const WAIT_TIMEOUT_SECONDS: &str = "180";
/// How many lines of docker's output an error keeps.
const ERROR_LINES: usize = 15;

#[derive(Debug, thiserror::Error)]
pub(crate) enum LauncherError {
    #[error("no home folder is known: set COMFY_DRAW_DATA")]
    NoHome,
    #[error("could not create {path}: {source}")]
    Folder {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("could not run docker: {0}")]
    Run(std::io::Error),
    #[error(
        "the image {IMAGE} is missing: build it with `mise run comfy:build` in the comfy-draw repository"
    )]
    NoImage,
    #[error("`docker {command}` failed ({status}):\n{detail}")]
    Failed {
        command: String,
        status: std::process::ExitStatus,
        detail: String,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct Launcher {
    /// The weights, ComfyUI's outputs and its user folder.
    data: PathBuf,
}

impl Launcher {
    /// With the data folder in `COMFY_DRAW_DATA`, or `~/.local/share/comfy-draw`.
    pub(crate) fn from_env() -> Result<Self, LauncherError> {
        let data = match std::env::var_os("COMFY_DRAW_DATA") {
            Some(data) => PathBuf::from(data),
            None => std::env::home_dir()
                .ok_or(LauncherError::NoHome)?
                .join(".local/share/comfy-draw"),
        };
        Ok(Self { data })
    }

    /// Starts ComfyUI and waits until it answers. Blocks, for up to a few
    /// minutes. Docker's output is captured.
    pub(crate) fn start(&self) -> Result<(), LauncherError> {
        check_image()?;
        // Docker would create a missing folder as root.
        for folder in ["models", "output", "user"] {
            create(self.data.join(folder))?;
        }
        let up = [
            "up",
            "-d",
            "--wait",
            "--no-build",
            "--wait-timeout",
            WAIT_TIMEOUT_SECONDS,
        ];
        self.compose(&up, Stdio::piped(), Stdio::piped())?;
        Ok(())
    }

    /// Stops ComfyUI and removes its container. Docker's progress goes to
    /// standard error.
    pub(crate) fn stop(&self) -> Result<(), LauncherError> {
        let to_stderr = Stdio::from(std::io::stderr());
        self.compose(&["down"], to_stderr, Stdio::inherit())?;
        Ok(())
    }

    /// Whether the ComfyUI container is running (it may still be starting).
    pub(crate) fn is_running(&self) -> Result<bool, LauncherError> {
        let output = self.compose(&["ps", "-q"], Stdio::piped(), Stdio::piped())?;
        Ok(!output.stdout.trim_ascii().is_empty())
    }

    /// Runs `docker compose` on the built-in file.
    fn compose(
        &self,
        args: &[&str],
        stdout: Stdio,
        stderr: Stdio,
    ) -> Result<Output, LauncherError> {
        create(self.data.clone())?;
        let mut child = Command::new("docker")
            .args(["compose", "-f", "-", "--project-directory"])
            // Not the current folder: compose would read a `.env` there.
            .arg(&self.data)
            .args(args)
            .env("COMFY_DRAW_DATA", &self.data)
            .stdin(Stdio::piped())
            .stdout(stdout)
            .stderr(stderr)
            .spawn()
            .map_err(LauncherError::Run)?;
        // The file is far smaller than a pipe's buffer, so this cannot block on
        // output that nobody reads yet. Dropping the handle ends the input.
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(COMPOSE_YAML.as_bytes())
                .map_err(LauncherError::Run)?;
        }
        let output = child.wait_with_output().map_err(LauncherError::Run)?;
        check(format!("compose {}", args.join(" ")), output)
    }
}

fn create(path: PathBuf) -> Result<(), LauncherError> {
    std::fs::create_dir_all(&path).map_err(|source| LauncherError::Folder { path, source })
}

/// Fails with a readable message when the image was never built, since `up`
/// would try to pull it from a registry.
fn check_image() -> Result<(), LauncherError> {
    let output = Command::new("docker")
        .args(["image", "inspect", "--format", "{{.Id}}", IMAGE])
        .stdin(Stdio::null())
        .output()
        .map_err(LauncherError::Run)?;
    if String::from_utf8_lossy(&output.stderr)
        .to_lowercase()
        .contains("no such image")
    {
        return Err(LauncherError::NoImage);
    }
    check("image inspect".to_owned(), output).map(drop)
}

fn check(command: String, output: Output) -> Result<Output, LauncherError> {
    if output.status.success() {
        return Ok(output);
    }
    Err(LauncherError::Failed {
        command,
        status: output.status,
        detail: last_lines(&String::from_utf8_lossy(&output.stderr)),
    })
}

fn last_lines(text: &str) -> String {
    let lines: Vec<&str> = text.trim_end().lines().collect();
    let skip = lines.len().saturating_sub(ERROR_LINES);
    lines.into_iter().skip(skip).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::{COMPOSE_YAML, IMAGE, Launcher, last_lines};

    #[test]
    fn compose_file_names_the_image_and_stays_on_loopback() {
        assert!(COMPOSE_YAML.contains(&format!("image: {IMAGE}\n")));
        assert!(COMPOSE_YAML.contains("- \"127.0.0.1:8188:8188\"\n"));
    }

    #[test]
    fn an_error_keeps_the_end_of_the_output() {
        let lines: Vec<String> = (1..=40).map(|n| format!("line {n}")).collect();
        let long = lines.join("\n") + "\n";
        let kept = last_lines(&long);
        assert!(kept.starts_with("line 26\n"), "{kept}");
        assert!(kept.ends_with("line 40"), "{kept}");
    }

    /// Stops ComfyUI and starts it again: `cargo test -- --ignored`.
    #[tokio::test]
    #[ignore = "needs Docker, the image and the weights; restarts ComfyUI"]
    async fn stops_and_starts_comfyui() {
        let _only_one = crate::comfy::RUNNING_COMFYUI.lock().await;
        let launcher = Launcher::from_env().unwrap();
        launcher.stop().unwrap();
        assert!(!launcher.is_running().unwrap());

        launcher.start().unwrap();
        assert!(launcher.is_running().unwrap());
        let client = crate::comfy::Client::new("http://127.0.0.1:8188").unwrap();
        client.system_stats().await.unwrap();
    }
}
