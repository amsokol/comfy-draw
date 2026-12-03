//! A client for the HTTP API of ComfyUI: queue a graph, wait for it, fetch the
//! pictures it saved.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

/// How often `/history` is asked whether a job has finished.
const POLL_INTERVAL: Duration = Duration::from_millis(500);
/// The limit of one HTTP request. Loading the weights happens inside a job, not
/// a request, so this stays short.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// The name this client gives ComfyUI, which shows it in its queue.
const CLIENT_ID: &str = "comfy-draw";

/// Held by each test that uses the real ComfyUI: one of them restarts it.
#[cfg(test)]
pub(crate) static RUNNING_COMFYUI: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Debug, thiserror::Error)]
pub(crate) enum ComfyError {
    #[error("ComfyUI does not answer at {url}: {source}")]
    Unreachable { url: String, source: reqwest::Error },
    #[error("ComfyUI answered {status} to {what}: {body}")]
    Status {
        what: &'static str,
        status: reqwest::StatusCode,
        body: String,
    },
    #[error("ComfyUI sent an answer to {what} that could not be read: {detail}")]
    Decode { what: &'static str, detail: String },
    #[error("ComfyUI failed to run the job: {0}")]
    Execution(String),
    #[error("the job {prompt_id} did not finish in {seconds} s; ComfyUI was asked to cancel it")]
    Timeout { prompt_id: String, seconds: u64 },
    #[error("the job finished without saving a picture")]
    NoImage,
}

/// A picture that ComfyUI saved: what `/view` needs to send it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct ImageRef {
    pub(crate) filename: String,
    #[serde(default)]
    pub(crate) subfolder: String,
    #[serde(rename = "type", default = "output_type")]
    pub(crate) kind: String,
}

fn output_type() -> String {
    "output".to_owned()
}

#[derive(Debug, Clone)]
pub(crate) struct Client {
    http: reqwest::Client,
    base: String,
}

impl Client {
    pub(crate) fn new(base_url: &str) -> Result<Self, ComfyError> {
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|source| ComfyError::Unreachable {
                url: base_url.to_owned(),
                source,
            })?;
        Ok(Self {
            http,
            base: base_url.trim_end_matches('/').to_owned(),
        })
    }

    pub(crate) fn base_url(&self) -> &str {
        &self.base
    }

    /// Queues `graph` and returns the id of the job.
    pub(crate) async fn queue(&self, graph: &Value) -> Result<String, ComfyError> {
        #[derive(Deserialize)]
        struct Queued {
            prompt_id: String,
        }
        let body = json!({ "prompt": graph, "client_id": CLIENT_ID });
        let request = self.http.post(self.url("/prompt")).json(&body);
        let queued: Queued = self.send_json("/prompt", request).await?;
        Ok(queued.prompt_id)
    }

    /// Waits until the job ends, and returns the pictures it saved. A job that
    /// takes longer than `timeout` is cancelled.
    pub(crate) async fn wait(
        &self,
        prompt_id: &str,
        timeout: Duration,
    ) -> Result<Vec<ImageRef>, ComfyError> {
        let started = Instant::now();
        let path = format!("/history/{prompt_id}");
        loop {
            let request = self.http.get(self.url(&path));
            let history: Value = self.send_json("/history", request).await?;
            if let Some(images) = parse_history(&history, prompt_id)? {
                return Ok(images);
            }
            if started.elapsed() >= timeout {
                self.cancel(prompt_id).await;
                return Err(ComfyError::Timeout {
                    prompt_id: prompt_id.to_owned(),
                    seconds: timeout.as_secs(),
                });
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }

    /// Takes the job out of the queue, or stops it if it is running, so that it
    /// does not hold the GPU. Best effort: the caller already has an error to
    /// report, so a failure here only goes to standard error.
    async fn cancel(&self, prompt_id: &str) {
        let delete = self
            .http
            .post(self.url("/queue"))
            .json(&json!({ "delete": [prompt_id] }));
        // With a `prompt_id`, ComfyUI stops this job only, not another one.
        let interrupt = self
            .http
            .post(self.url("/interrupt"))
            .json(&json!({ "prompt_id": prompt_id }));
        for (what, request) in [("/queue", delete), ("/interrupt", interrupt)] {
            if let Err(error) = self.send(what, request).await {
                eprintln!("comfy-draw: could not cancel the job {prompt_id}: {error}");
            }
        }
    }

    /// The bytes of a saved picture (PNG).
    pub(crate) async fn fetch(&self, image: &ImageRef) -> Result<Vec<u8>, ComfyError> {
        let request = self.http.get(self.url("/view")).query(&[
            ("filename", image.filename.as_str()),
            ("subfolder", image.subfolder.as_str()),
            ("type", image.kind.as_str()),
        ]);
        let response = self.send("/view", request).await?;
        let bytes = response.bytes().await.map_err(|e| ComfyError::Decode {
            what: "/view",
            detail: e.to_string(),
        })?;
        Ok(bytes.to_vec())
    }

    /// ComfyUI's `/system_stats`: its version, Python, and the devices.
    pub(crate) async fn system_stats(&self) -> Result<Value, ComfyError> {
        let request = self.http.get(self.url("/system_stats"));
        self.send_json("/system_stats", request).await
    }

    /// The files ComfyUI sees in one of its model folders.
    pub(crate) async fn models(&self, folder: &str) -> Result<Vec<String>, ComfyError> {
        let request = self.http.get(self.url(&format!("/models/{folder}")));
        self.send_json("/models", request).await
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    async fn send(
        &self,
        what: &'static str,
        request: reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, ComfyError> {
        let response = request
            .send()
            .await
            .map_err(|source| ComfyError::Unreachable {
                url: self.base.clone(),
                source,
            })?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let body = response.text().await.unwrap_or_default();
        Err(ComfyError::Status { what, status, body })
    }

    async fn send_json<T: serde::de::DeserializeOwned>(
        &self,
        what: &'static str,
        request: reqwest::RequestBuilder,
    ) -> Result<T, ComfyError> {
        let response = self.send(what, request).await?;
        response.json().await.map_err(|e| ComfyError::Decode {
            what,
            detail: e.to_string(),
        })
    }
}

/// Reads ComfyUI's answer to `/history/{prompt_id}`: `None` while the job is
/// queued or running, the saved pictures once it has succeeded.
fn parse_history(history: &Value, prompt_id: &str) -> Result<Option<Vec<ImageRef>>, ComfyError> {
    #[derive(Deserialize)]
    struct Entry {
        #[serde(default)]
        outputs: BTreeMap<String, NodeOutput>,
        status: Option<Status>,
    }
    #[derive(Deserialize)]
    struct NodeOutput {
        #[serde(default)]
        images: Vec<ImageRef>,
    }
    #[derive(Deserialize)]
    struct Status {
        #[serde(rename = "status_str", default)]
        outcome: String,
        #[serde(default)]
        completed: bool,
        #[serde(default)]
        messages: Vec<(String, Value)>,
    }

    // The job is missing from the history until it has finished.
    let Some(entry) = history.get(prompt_id) else {
        return Ok(None);
    };
    let entry: Entry = serde_json::from_value(entry.clone()).map_err(|e| ComfyError::Decode {
        what: "/history",
        detail: e.to_string(),
    })?;
    let Some(status) = entry.status else {
        return Ok(None);
    };

    if status.outcome == "error" {
        let interrupted = status
            .messages
            .iter()
            .any(|(kind, _)| kind == "execution_interrupted");
        if interrupted {
            return Err(ComfyError::Execution(
                "the job was interrupted in ComfyUI".to_owned(),
            ));
        }
        let detail = status
            .messages
            .iter()
            .find(|(kind, _)| kind == "execution_error")
            .map_or_else(
                || "no details in the history".to_owned(),
                |(_, data)| describe_execution_error(data),
            );
        return Err(ComfyError::Execution(detail));
    }
    if !status.completed {
        return Ok(None);
    }

    let images: Vec<ImageRef> = entry
        .outputs
        .into_values()
        .flat_map(|output| output.images)
        .filter(|image| image.kind == "output")
        .collect();
    if images.is_empty() {
        return Err(ComfyError::NoImage);
    }
    Ok(Some(images))
}

fn describe_execution_error(data: &Value) -> String {
    let field = |name: &str| data.get(name).and_then(Value::as_str).unwrap_or("?");
    format!(
        "{} in node {} ({}): {}",
        field("exception_type"),
        field("node_id"),
        field("node_type"),
        field("exception_message").trim()
    )
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::json;

    use super::{Client, ComfyError, ImageRef, parse_history};
    use crate::workflow::TextToImage;

    #[test]
    fn history_without_the_job_is_pending() {
        assert_eq!(parse_history(&json!({}), "abc").unwrap(), None);
    }

    #[test]
    fn history_of_a_running_job_is_pending() {
        let history = json!({ "abc": {
            "outputs": {},
            "status": { "status_str": "success", "completed": false, "messages": [] }
        }});
        assert_eq!(parse_history(&history, "abc").unwrap(), None);
    }

    #[test]
    fn history_of_a_finished_job_lists_its_output_images() {
        let history = json!({ "abc": {
            "outputs": {
                "10": { "images": [
                    { "filename": "comfy-draw_00001_.png", "subfolder": "", "type": "output" }
                ]},
                "11": { "images": [
                    { "filename": "preview.png", "subfolder": "", "type": "temp" }
                ]}
            },
            "status": { "status_str": "success", "completed": true, "messages": [] }
        }});
        assert_eq!(
            parse_history(&history, "abc").unwrap(),
            Some(vec![ImageRef {
                filename: "comfy-draw_00001_.png".to_owned(),
                subfolder: String::new(),
                kind: "output".to_owned(),
            }])
        );
    }

    #[test]
    fn history_of_a_failed_job_is_an_error_with_the_reason() {
        let history = json!({ "abc": {
            "outputs": {},
            "status": {
                "status_str": "error",
                "completed": false,
                "messages": [
                    ["execution_start", { "prompt_id": "abc" }],
                    ["execution_error", {
                        "node_id": "1",
                        "node_type": "UNETLoader",
                        "exception_type": "FileNotFoundError",
                        "exception_message": "z_image_turbo_bf16.safetensors\n"
                    }]
                ]
            }
        }});
        let error = parse_history(&history, "abc").unwrap_err();
        assert_eq!(
            error.to_string(),
            "ComfyUI failed to run the job: FileNotFoundError in node 1 (UNETLoader): \
             z_image_turbo_bf16.safetensors"
        );
    }

    #[test]
    fn history_of_an_interrupted_job_says_so() {
        let history = json!({ "abc": {
            "outputs": {},
            "status": {
                "status_str": "error",
                "completed": false,
                "messages": [["execution_interrupted", { "prompt_id": "abc" }]]
            }
        }});
        assert_eq!(
            parse_history(&history, "abc").unwrap_err().to_string(),
            "ComfyUI failed to run the job: the job was interrupted in ComfyUI"
        );
    }

    #[test]
    fn history_of_a_job_without_images_is_an_error() {
        let history = json!({ "abc": {
            "outputs": {},
            "status": { "status_str": "success", "completed": true, "messages": [] }
        }});
        assert!(matches!(
            parse_history(&history, "abc"),
            Err(ComfyError::NoImage)
        ));
    }

    /// Draws a small picture with the ComfyUI at `COMFY_URL` (by default
    /// 127.0.0.1:8188): `cargo test -- --ignored`.
    #[tokio::test]
    #[ignore = "needs a running ComfyUI with the weights"]
    async fn draws_with_a_running_comfyui() {
        let _only_one = super::RUNNING_COMFYUI.lock().await;
        let url = std::env::var("COMFY_URL").unwrap_or_else(|_| "http://127.0.0.1:8188".into());
        let client = Client::new(&url).unwrap();
        let graph = TextToImage {
            prompt: "a small red cube on a white table, studio light".to_owned(),
            width: 512,
            height: 512,
            seed: 1,
            steps: 8,
        }
        .build()
        .unwrap();
        let prompt_id = client.queue(&graph).await.unwrap();
        let images = client
            .wait(&prompt_id, Duration::from_secs(300))
            .await
            .unwrap();
        let png = client.fetch(&images[0]).await.unwrap();
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    }

    /// A job that runs out of time must not stay in ComfyUI.
    #[tokio::test]
    #[ignore = "needs a running ComfyUI with the weights"]
    async fn cancels_a_job_that_times_out() {
        let _only_one = super::RUNNING_COMFYUI.lock().await;
        let url = std::env::var("COMFY_URL").unwrap_or_else(|_| "http://127.0.0.1:8188".into());
        let client = Client::new(&url).unwrap();
        let graph = TextToImage {
            prompt: "a large blue sphere in a desert".to_owned(),
            width: 1024,
            height: 1024,
            // A new seed each run, so that ComfyUI cannot answer from its cache.
            seed: getrandom::u64().unwrap(),
            steps: 50,
        }
        .build()
        .unwrap();
        let prompt_id = client.queue(&graph).await.unwrap();
        let first = client.wait(&prompt_id, Duration::ZERO).await;
        assert!(
            matches!(first, Err(ComfyError::Timeout { .. })),
            "{first:?}"
        );

        // A job removed from the queue never reaches the history (a timeout
        // again); a stopped one is there as interrupted. It must not succeed.
        let after = client.wait(&prompt_id, Duration::from_secs(60)).await;
        assert!(after.is_err(), "{after:?}");
        let queue: serde_json::Value = client
            .send_json("/queue", client.http.get(client.url("/queue")))
            .await
            .unwrap();
        assert!(!queue.to_string().contains(&prompt_id), "{queue}");
    }
}
