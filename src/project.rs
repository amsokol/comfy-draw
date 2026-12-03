//! `comfy-draw add` and `remove`: the entry in a repository's `.mcp.json` that
//! makes Claude Code start this server there, and only there.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

const FILE: &str = ".mcp.json";
const NAME: &str = "comfy-draw";
/// Claude Code expands `${HOME}`: the file is committed, so it holds no
/// personal path, and the editor's `PATH` does not matter.
const COMMAND: &str = "${HOME}/.local/bin/comfy-draw";

#[derive(Debug, thiserror::Error)]
pub(crate) enum ProjectError {
    #[error("could not read or write {path}: {source}")]
    File {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{path} was left as it is: {detail}")]
    Content { path: PathBuf, detail: String },
}

/// What to do with the file.
#[derive(Debug, PartialEq, Eq)]
enum Change {
    Write(String),
    Delete,
    Nothing,
}

/// Adds the server to the repository around `from`, and says what happened.
pub(crate) fn add(from: &Path) -> Result<String, ProjectError> {
    let path = root(from).join(FILE);
    let done = apply(&path, add_entry)?;
    Ok(if done {
        format!(
            "Added comfy-draw to {}. Start a new Claude Code session there and approve the server.",
            path.display()
        )
    } else {
        format!("comfy-draw is already in {}.", path.display())
    })
}

/// Removes the server from the repository around `from`, and says what happened.
pub(crate) fn remove(from: &Path) -> Result<String, ProjectError> {
    let path = root(from).join(FILE);
    let done = apply(&path, remove_entry)?;
    Ok(if done {
        format!("Removed comfy-draw from {}.", path.display())
    } else {
        format!("comfy-draw is not in {}.", path.display())
    })
}

/// The nearest folder at or above `from` that holds `.git`, or else `from`.
fn root(from: &Path) -> PathBuf {
    from.ancestors()
        .find(|dir| dir.join(".git").exists())
        .unwrap_or(from)
        .to_owned()
}

/// Runs `edit` on the content of the file; `false` when nothing changed.
fn apply(
    path: &Path,
    edit: fn(Option<&str>) -> Result<Change, String>,
) -> Result<bool, ProjectError> {
    let file_error = |source| ProjectError::File {
        path: path.to_owned(),
        source,
    };
    let existing = match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(file_error(error)),
    };
    let change = edit(existing.as_deref()).map_err(|detail| ProjectError::Content {
        path: path.to_owned(),
        detail,
    })?;
    match change {
        Change::Write(text) => std::fs::write(path, text).map_err(file_error)?,
        Change::Delete => std::fs::remove_file(path).map_err(file_error)?,
        Change::Nothing => return Ok(false),
    }
    Ok(true)
}

fn parse(text: &str) -> Result<Map<String, Value>, String> {
    serde_json::from_str(text).map_err(|e| format!("it is not a JSON object ({e})"))
}

fn render(file: &Map<String, Value>) -> Result<Change, String> {
    let text = serde_json::to_string_pretty(file).map_err(|e| e.to_string())?;
    Ok(Change::Write(format!("{text}\n")))
}

/// Puts our server into the file. Other servers, and other settings of our own
/// entry such as `env`, are kept.
fn add_entry(existing: Option<&str>) -> Result<Change, String> {
    let mut file = existing.map(parse).transpose()?.unwrap_or_default();
    let servers = file
        .entry("mcpServers")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or("`mcpServers` is not an object")?;
    let entry = servers
        .entry(NAME)
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or("the `comfy-draw` entry is not an object")?;
    if entry.get("command").and_then(Value::as_str) == Some(COMMAND) {
        return Ok(Change::Nothing);
    }
    entry.insert("command".to_owned(), Value::from(COMMAND));
    render(&file)
}

/// Takes our server out, and deletes a file that holds nothing else.
fn remove_entry(existing: Option<&str>) -> Result<Change, String> {
    let Some(text) = existing else {
        return Ok(Change::Nothing);
    };
    let mut file = parse(text)?;
    let Some(servers) = file.get_mut("mcpServers").and_then(Value::as_object_mut) else {
        return Ok(Change::Nothing);
    };
    if servers.remove(NAME).is_none() {
        return Ok(Change::Nothing);
    }
    if servers.is_empty() && file.len() == 1 {
        return Ok(Change::Delete);
    }
    render(&file)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{COMMAND, Change, add_entry, remove_entry};

    fn written(change: Result<Change, String>) -> Value {
        match change.unwrap() {
            Change::Write(text) => {
                assert!(text.ends_with("}\n"), "{text}");
                serde_json::from_str(&text).unwrap()
            }
            other => panic!("expected a file to write, got {other:?}"),
        }
    }

    #[test]
    fn add_creates_the_file() {
        assert_eq!(
            written(add_entry(None)),
            json!({ "mcpServers": { "comfy-draw": { "command": COMMAND } } })
        );
    }

    #[test]
    fn add_keeps_other_servers_and_settings() {
        let existing = r#"{ "other": 1, "mcpServers": {
            "db": { "command": "db" },
            "comfy-draw": { "command": "/old", "env": { "A": "b" } }
        }}"#;
        assert_eq!(
            written(add_entry(Some(existing))),
            json!({ "other": 1, "mcpServers": {
                "db": { "command": "db" },
                "comfy-draw": { "command": COMMAND, "env": { "A": "b" } }
            }})
        );
    }

    #[test]
    fn add_twice_changes_nothing() {
        let Change::Write(once) = add_entry(None).unwrap() else {
            panic!("expected a file to write");
        };
        assert_eq!(add_entry(Some(&once)).unwrap(), Change::Nothing);
    }

    #[test]
    fn add_leaves_a_file_it_does_not_understand() {
        assert!(add_entry(Some("not json")).is_err());
        assert!(add_entry(Some("[]")).is_err());
        assert!(add_entry(Some(r#"{ "mcpServers": [] }"#)).is_err());
    }

    #[test]
    fn remove_deletes_a_file_that_held_only_our_server() {
        let existing = r#"{ "mcpServers": { "comfy-draw": { "command": "x" } } }"#;
        assert_eq!(remove_entry(Some(existing)).unwrap(), Change::Delete);
    }

    #[test]
    fn remove_keeps_the_rest() {
        let existing = r#"{ "mcpServers": {
            "db": { "command": "db" }, "comfy-draw": { "command": "x" }
        }}"#;
        assert_eq!(
            written(remove_entry(Some(existing))),
            json!({ "mcpServers": { "db": { "command": "db" } } })
        );
    }

    #[test]
    fn remove_without_our_server_changes_nothing() {
        assert_eq!(remove_entry(None).unwrap(), Change::Nothing);
        assert_eq!(remove_entry(Some("{}")).unwrap(), Change::Nothing);
    }
}
