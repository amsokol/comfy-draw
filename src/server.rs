//! The MCP server: the tools Claude calls.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::tool::ToolCallContext;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CacheScope, CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock,
    Implementation, ListToolsResult, PaginatedRequestParams, ProtocolVersion, ServerCapabilities,
    ServerConfig, Tool,
};
use rmcp::service::{MaybeSendFuture, RequestContext};
use rmcp::{ErrorData, RoleServer, ServerHandler, tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::Mutex;

use crate::comfy::{Client, ComfyError};
use crate::launcher::Launcher;
use crate::output;
use crate::workflow::{DEFAULT_STEPS, SEED_MASK, TextToImage, Z_IMAGE_TURBO_MODELS};

/// The longest a picture may take, the first one included, which loads about
/// 18 GB of weights from disk.
const JOB_TIMEOUT: Duration = Duration::from_secs(300);
const DEFAULT_SIDE: u32 = 1024;
/// How long a client may cache the tool list. It changes only with a new binary.
const TOOL_LIST_TTL_MS: u64 = 24 * 60 * 60 * 1000;

/// What Claude reads when it connects: how to write prompts for the model.
const INSTRUCTIONS: &str = "\
comfy-draw draws pictures with Z-Image-Turbo, a local text-to-image model run by ComfyUI. \
Use `generate_image` whenever a real picture is wanted: an illustration, a photo-like scene, \
artwork, a poster, an icon. Use code (SVG, a plotting library) instead for diagrams, charts \
and anything that must be exact.

Writing the prompt:
- Describe the picture in full sentences of natural English: the subject, what it does, the \
setting, the composition and framing, the style or medium, the lighting, the colours. \
Concrete detail beats adjectives; 40–120 words is a good length.
- For a photo, name the shot and the camera (\"close-up, 85 mm lens, shallow depth of \
field\"). For art, name the medium (\"watercolour on rough paper\", \"flat vector \
illustration\", \"3D render\").
- Text that must appear in the picture goes in double quotes, with where it goes: \
a sign reading \"OPEN\". Keep it short.
- There is no negative prompt and no (word:1.2) weight syntax: say what you want, not what \
you don't.
- Choose the shape with width and height (multiples of 16): 1024×1024 square, 1344×768 \
wide, 768×1344 tall.

The tool returns a preview of the picture, so look at it: if something is wrong (hands, \
text, composition), change the prompt and draw again. To change one thing and keep the \
rest, reuse the seed it reports. The full-size PNG stays on disk at the path it reports. \
ComfyUI starts by itself with the first picture, which then takes up to a couple of minutes. \
If a call fails, `comfy_status` tells what is missing. When the user is done drawing, \
`comfy-draw stop` in a terminal frees the GPU.";

#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct GenerateImageArgs {
    /// The description of the picture, in English (see the server instructions).
    prompt: String,
    /// Width in pixels: 512–2048, a multiple of 16. Default 1024.
    width: Option<u32>,
    /// Height in pixels: 512–2048, a multiple of 16. Default 1024.
    height: Option<u32>,
    /// The seed. The same seed and prompt draw the same picture. Random when left out.
    seed: Option<u64>,
    /// Sampling steps, 1–50. Default 8, which the model is made for.
    steps: Option<u32>,
    /// Where to save the full-size PNG: an absolute path to a `.png` file, or to a folder.
    /// Default: ~/Pictures/comfy-draw. An existing file is kept: the new one gets a number
    /// in its name.
    save_to: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct ComfyDraw {
    comfy: Client,
    output_dir: PathBuf,
    /// Starts ComfyUI when it does not answer; `None` leaves that to the user.
    launcher: Option<Launcher>,
    /// Held while checking and starting, so that two calls start it once.
    starting: Arc<Mutex<()>>,
    tool_router: ToolRouter<Self>,
}

#[tool_router(router = tool_router)]
impl ComfyDraw {
    pub(crate) fn new(comfy: Client, output_dir: PathBuf, launcher: Option<Launcher>) -> Self {
        Self {
            comfy,
            output_dir,
            launcher,
            starting: Arc::new(Mutex::new(())),
            tool_router: Self::tool_router(),
        }
    }

    #[tool(
        name = "generate_image",
        description = "Draw a picture from a text description with the local Z-Image-Turbo \
                       model. Returns a preview of the picture and the path of the full-size \
                       PNG. Takes a few seconds. The first picture also starts ComfyUI if \
                       it is not running and loads the model: up to a couple of minutes.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    async fn generate_image(
        &self,
        Parameters(args): Parameters<GenerateImageArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        Ok(match self.draw(args).await {
            Ok(content) => CallToolResult::success(content),
            Err(message) => CallToolResult::error(vec![ContentBlock::text(message)]),
        })
    }

    #[tool(
        name = "comfy_status",
        description = "Check whether ComfyUI is running and sees the model's weights: its \
                       version, the GPU and its free memory, and any missing file. Use it \
                       when generate_image fails.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn comfy_status(&self) -> Result<CallToolResult, ErrorData> {
        Ok(match self.status().await {
            Ok(report) => CallToolResult::success(vec![ContentBlock::text(report)]),
            Err(message) => CallToolResult::error(vec![ContentBlock::text(message)]),
        })
    }
}

impl ComfyDraw {
    async fn draw(&self, args: GenerateImageArgs) -> Result<Vec<ContentBlock>, String> {
        let seed = match args.seed {
            Some(seed) => seed & SEED_MASK,
            None => getrandom::u64().map_err(|e| format!("no random seed: {e}"))? & SEED_MASK,
        };
        let request = TextToImage {
            prompt: args.prompt,
            width: args.width.unwrap_or(DEFAULT_SIDE),
            height: args.height.unwrap_or(DEFAULT_SIDE),
            seed,
            steps: args.steps.unwrap_or(DEFAULT_STEPS),
        };
        let graph = request.build().map_err(|e| e.to_string())?;
        let save_to = args.save_to.as_deref().map(Path::new);
        let path =
            output::target_path(save_to, &self.output_dir, seed).map_err(|e| e.to_string())?;

        let start_took = self.ensure_running().await?;

        let started = Instant::now();
        let prompt_id = self.comfy.queue(&graph).await.map_err(|e| e.to_string())?;
        let images = self
            .comfy
            .wait(&prompt_id, JOB_TIMEOUT)
            .await
            .map_err(|e| e.to_string())?;
        let first = images
            .first()
            .ok_or_else(|| "the job finished without saving a picture".to_owned())?;
        let png = self.comfy.fetch(first).await.map_err(|e| e.to_string())?;
        let elapsed = started.elapsed();

        let path = output::save(&path, &png).await.map_err(|e| e.to_string())?;
        // Decoding and encoding are CPU work: off the async worker threads.
        let (jpeg, (width, height)) = tokio::task::spawn_blocking(move || output::preview(&png))
            .await
            .map_err(|e| format!("the preview task failed: {e}"))?
            .map_err(|e| e.to_string())?;

        let mut summary = format!(
            "Saved {width}×{height} PNG to {}\nseed {seed}, {} steps, {:.1} s",
            path.display(),
            request.steps,
            elapsed.as_secs_f64(),
        );
        if let Some(took) = start_took {
            summary = format!(
                "{summary}\nComfyUI was not running: started it in {:.0} s",
                took.as_secs_f64()
            );
        }
        Ok(vec![
            ContentBlock::image(BASE64.encode(jpeg), "image/jpeg"),
            ContentBlock::text(summary),
        ])
    }

    /// Starts ComfyUI when it does not answer, and returns how long that took.
    async fn ensure_running(&self) -> Result<Option<Duration>, String> {
        let Some(launcher) = self.launcher.clone() else {
            return Ok(None);
        };
        let _only_one = self.starting.lock().await;
        // Any other answer is left for the job itself to report.
        if !matches!(
            self.comfy.system_stats().await,
            Err(ComfyError::Unreachable { .. })
        ) {
            return Ok(None);
        }
        let started = Instant::now();
        // Docker is waited for in a blocking call.
        tokio::task::spawn_blocking(move || launcher.start())
            .await
            .map_err(|e| format!("the task starting ComfyUI failed: {e}"))?
            .map_err(|e| format!("could not start ComfyUI: {e}"))?;
        Ok(Some(started.elapsed()))
    }

    /// The report of `comfy_status` and of `comfy-draw status`.
    pub(crate) async fn status(&self) -> Result<String, String> {
        let stats = match self.comfy.system_stats().await {
            Ok(stats) => stats,
            Err(ComfyError::Unreachable { .. }) if self.launcher.is_some() => {
                return Ok("ComfyUI is not running; generate_image starts it.".to_owned());
            }
            Err(error) => return Err(error.to_string()),
        };
        let mut lines = vec![format!("ComfyUI at {}", self.comfy.base_url())];
        lines.extend(describe_stats(&stats));

        let mut missing = Vec::new();
        for (folder, file) in Z_IMAGE_TURBO_MODELS {
            let files = self.comfy.models(folder).await.map_err(|e| e.to_string())?;
            if !files.iter().any(|f| f == file) {
                missing.push(format!("{folder}/{file}"));
            }
        }
        lines.push(if missing.is_empty() {
            "Weights: all present".to_owned()
        } else {
            format!(
                "Weights missing: {}. Download them with `mise run models:download` in the \
                 comfy-draw project.",
                missing.join(", ")
            )
        });
        lines.push(format!(
            "Pictures are saved to {} unless save_to says otherwise.",
            self.output_dir.display()
        ));
        Ok(lines.join("\n"))
    }
}

/// The versions and the devices from `/system_stats`, one line each.
fn describe_stats(stats: &Value) -> Vec<String> {
    let text = |pointer: &str| {
        stats
            .pointer(pointer)
            .and_then(Value::as_str)
            .unwrap_or("?")
            .to_owned()
    };
    let python = text("/system/python_version");
    let python = python.split_whitespace().next().unwrap_or("?");
    let mut lines = vec![format!(
        "Version {}, PyTorch {}, Python {python}",
        text("/system/comfyui_version"),
        text("/system/pytorch_version"),
    )];
    let devices = stats.get("devices").and_then(Value::as_array);
    for device in devices.into_iter().flatten() {
        // A size in GiB with one decimal, in integers: no float casts.
        let gib = |field: &str| {
            let bytes = device.get(field).and_then(Value::as_u64).unwrap_or(0);
            let tenths = (u128::from(bytes) * 10 + (1 << 29)) >> 30;
            format!("{}.{}", tenths / 10, tenths % 10)
        };
        let name = device.get("name").and_then(Value::as_str).unwrap_or("?");
        lines.push(format!(
            "Device {name}: {} of {} GiB free",
            gib("vram_free"),
            gib("vram_total"),
        ));
    }
    lines
}

impl ServerHandler for ComfyDraw {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                env!("CARGO_PKG_NAME"),
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(INSTRUCTIONS)
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let call = ToolCallContext::new(self, request, context);
        self.tool_router.call(call).await
    }

    // What `#[tool_handler]` would write, without an `async fn` that never awaits.
    fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<ListToolsResult, ErrorData>> + MaybeSendFuture + '_ {
        let mut result = ListToolsResult::with_all_items(self.tool_router.list_all());
        // Clients of the 2026-07-28 revision may cache the list: it never changes.
        let cache_hints = context
            .protocol_version()
            .is_some_and(|version| version >= ProtocolVersion::V_2026_07_28);
        if cache_hints {
            result = result
                .with_ttl_ms(TOOL_LIST_TTL_MS)
                .with_cache_scope(CacheScope::Public);
        }
        std::future::ready(Ok(result))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.tool_router.get(name).cloned()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::describe_stats;

    #[test]
    fn describe_stats_reports_versions_and_free_memory() {
        let stats = json!({
            "system": {
                "comfyui_version": "0.46.0",
                "pytorch_version": "2.14.1+cu132",
                "python_version": "3.12.16 (main, Nov 24 2026) [GCC 14.2.0]"
            },
            "devices": [{
                "name": "cuda:0 NVIDIA GeForce RTX 4090 Laptop GPU : cudaMallocAsync",
                "vram_total": 17_171_480_576_u64,
                "vram_free": 16_106_127_360_u64
            }]
        });
        assert_eq!(
            describe_stats(&stats),
            [
                "Version 0.46.0, PyTorch 2.14.1+cu132, Python 3.12.16",
                "Device cuda:0 NVIDIA GeForce RTX 4090 Laptop GPU : cudaMallocAsync: \
                 15.0 of 16.0 GiB free",
            ]
        );
    }
}
