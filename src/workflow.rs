//! The ComfyUI graphs the server runs, in ComfyUI's API format, and the values
//! each request fills in.
//!
//! A template is the JSON that ComfyUI's "Export (API)" writes. Each one has a
//! type here that knows which node inputs it sets, so that a changed template
//! fails a test instead of drawing with a stale prompt.

use serde_json::Value;

/// Z-Image-Turbo, text to image: the official ComfyUI template
/// (`image_z_image_turbo.json` of Comfy-Org/workflow_templates) in API format.
const Z_IMAGE_TURBO: &str = include_str!("workflows/z_image_turbo.json");

/// The weights the template loads, by ComfyUI model folder. `comfy_status`
/// checks that ComfyUI sees each of them.
pub(crate) const Z_IMAGE_TURBO_MODELS: [(&str, &str); 3] = [
    ("diffusion_models", "z_image_turbo_bf16.safetensors"),
    ("text_encoders", "qwen_3_4b_fp8_mixed.safetensors"),
    ("vae", "ae.safetensors"),
];

/// The smallest and largest side of a picture, in pixels.
pub(crate) const MIN_SIDE: u32 = 512;
pub(crate) const MAX_SIDE: u32 = 2048;
/// Both sides must be a multiple of this (the latent is 1/8 of the image, and
/// the model works on 2×2 patches of it).
pub(crate) const SIDE_STEP: u32 = 16;
/// Z-Image-Turbo is distilled for 8 steps; more rarely helps.
pub(crate) const DEFAULT_STEPS: u32 = 8;
pub(crate) const MAX_STEPS: u32 = 50;
/// Seeds stay below 2^53, so that every JSON reader keeps them exact.
pub(crate) const SEED_MASK: u64 = (1 << 53) - 1;

#[derive(Debug, thiserror::Error)]
pub(crate) enum WorkflowError {
    #[error("the prompt is empty: describe the picture")]
    EmptyPrompt,
    #[error("width and height must be between {MIN_SIDE} and {MAX_SIDE} pixels (got {0}×{1})")]
    SideOutOfRange(u32, u32),
    #[error("width and height must be multiples of {SIDE_STEP} (got {0}×{1})")]
    SideNotAligned(u32, u32),
    #[error("steps must be between 1 and {MAX_STEPS} (got {0})")]
    Steps(u32),
    #[error("the built-in workflow template is broken: {0}")]
    Template(String),
}

/// One text-to-image request for Z-Image-Turbo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TextToImage {
    pub(crate) prompt: String,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) seed: u64,
    pub(crate) steps: u32,
}

impl TextToImage {
    /// Checks the values that ComfyUI would otherwise reject, or accept and
    /// draw badly.
    pub(crate) fn validate(&self) -> Result<(), WorkflowError> {
        if self.prompt.trim().is_empty() {
            return Err(WorkflowError::EmptyPrompt);
        }
        let (w, h) = (self.width, self.height);
        if !(MIN_SIDE..=MAX_SIDE).contains(&w) || !(MIN_SIDE..=MAX_SIDE).contains(&h) {
            return Err(WorkflowError::SideOutOfRange(w, h));
        }
        if w % SIDE_STEP != 0 || h % SIDE_STEP != 0 {
            return Err(WorkflowError::SideNotAligned(w, h));
        }
        if !(1..=MAX_STEPS).contains(&self.steps) {
            return Err(WorkflowError::Steps(self.steps));
        }
        Ok(())
    }

    /// The graph to send to ComfyUI's `/prompt`.
    pub(crate) fn build(&self) -> Result<Value, WorkflowError> {
        self.validate()?;
        let mut graph: Value = serde_json::from_str(Z_IMAGE_TURBO)
            .map_err(|e| WorkflowError::Template(e.to_string()))?;
        set(
            &mut graph,
            "/5/inputs/text",
            Value::from(self.prompt.as_str()),
        )?;
        set(&mut graph, "/7/inputs/width", Value::from(self.width))?;
        set(&mut graph, "/7/inputs/height", Value::from(self.height))?;
        set(
            &mut graph,
            "/8/inputs/seed",
            Value::from(self.seed & SEED_MASK),
        )?;
        set(&mut graph, "/8/inputs/steps", Value::from(self.steps))?;
        Ok(graph)
    }
}

/// Replaces the value at `pointer`, which the template must already hold.
fn set(graph: &mut Value, pointer: &str, value: Value) -> Result<(), WorkflowError> {
    let slot = graph
        .pointer_mut(pointer)
        .ok_or_else(|| WorkflowError::Template(format!("no input at {pointer}")))?;
    *slot = value;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{TextToImage, WorkflowError};

    fn request() -> TextToImage {
        TextToImage {
            prompt: "a red fox in the snow".to_owned(),
            width: 1280,
            height: 768,
            seed: 42,
            steps: 8,
        }
    }

    #[test]
    fn build_fills_the_request_in() {
        let graph = request().build().unwrap();
        assert_eq!(graph["5"]["class_type"], "CLIPTextEncode");
        assert_eq!(graph["5"]["inputs"]["text"], "a red fox in the snow");
        assert_eq!(graph["7"]["class_type"], "EmptySD3LatentImage");
        assert_eq!(graph["7"]["inputs"]["width"], 1280);
        assert_eq!(graph["7"]["inputs"]["height"], 768);
        assert_eq!(graph["8"]["class_type"], "KSampler");
        assert_eq!(graph["8"]["inputs"]["seed"], 42);
        assert_eq!(graph["8"]["inputs"]["steps"], 8);
    }

    #[test]
    fn build_keeps_the_seed_below_2_pow_53() {
        let graph = TextToImage {
            seed: u64::MAX,
            ..request()
        }
        .build()
        .unwrap();
        assert_eq!(graph["8"]["inputs"]["seed"], (1_u64 << 53) - 1);
    }

    #[test]
    fn the_template_loads_the_listed_models() {
        let graph = request().build().unwrap();
        let loaded = [
            graph["1"]["inputs"]["unet_name"].as_str(),
            graph["2"]["inputs"]["clip_name"].as_str(),
            graph["3"]["inputs"]["vae_name"].as_str(),
        ];
        let listed = super::Z_IMAGE_TURBO_MODELS.map(|(_, file)| Some(file));
        assert_eq!(loaded, listed);
    }

    #[test]
    fn validate_rejects_a_blank_prompt() {
        let blank = TextToImage {
            prompt: " \n ".to_owned(),
            ..request()
        };
        assert!(matches!(blank.validate(), Err(WorkflowError::EmptyPrompt)));
    }

    #[test]
    fn validate_rejects_bad_sizes_and_steps() {
        let small = TextToImage {
            width: 256,
            ..request()
        };
        assert!(matches!(
            small.validate(),
            Err(WorkflowError::SideOutOfRange(256, 768))
        ));

        let odd = TextToImage {
            height: 770,
            ..request()
        };
        assert!(matches!(
            odd.validate(),
            Err(WorkflowError::SideNotAligned(1280, 770))
        ));

        let no_steps = TextToImage {
            steps: 0,
            ..request()
        };
        assert!(matches!(no_steps.validate(), Err(WorkflowError::Steps(0))));

        assert!(request().validate().is_ok());
    }
}
