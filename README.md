# comfy-draw

An MCP server that lets Claude draw pictures on this machine. It sends a text
prompt to [ComfyUI](https://github.com/Comfy-Org/ComfyUI), which runs
[Z-Image-Turbo](https://huggingface.co/Tongyi-MAI/Z-Image-Turbo) on the GPU, saves the
full-size PNG, and returns a preview to Claude, which looks at it and can draw again.

```text
Claude Code ──MCP (stdio)──► comfy-draw (Rust) ──HTTP 127.0.0.1:8188──► ComfyUI (Docker, GPU)
```

## Requirements

- An NVIDIA GPU with 16 GB of video memory, and the NVIDIA Container Toolkit with CDI
  devices (`docker info` lists `nvidia.com/gpu=all`).
- Docker with Compose.
- [mise](https://mise.jdx.dev) for the tools and tasks, and rustup for Rust.
- About 18 GB of disk for the weights, and about 12 GB for the image.

## Setup

```bash
mise install                # the tools in mise.toml
mise run models:download    # the weights (18.3 GB), checked by sha256
mise run comfy:build        # the ComfyUI image
mise run install            # the server, as ~/.local/bin/comfy-draw
```

Then connect it to the repositories where you want to draw, and only to those. In a
terminal in such a repository (`~/.local/bin` must be in `PATH`):

```bash
comfy-draw add              # writes .mcp.json at the root of the repository
```

Start a new Claude Code session there and approve the `comfy-draw` server when asked:
the session has the tools `generate_image` and `comfy_status`. `.mcp.json` is a file of
the repository; it names `${HOME}/.local/bin/comfy-draw`, no personal path.
`comfy-draw remove` takes the server out again.

## Everyday use

Ask Claude for a picture. If ComfyUI is not running, the first picture starts it in
Docker, which takes up to a couple of minutes with loading the model. When you are done:

```bash
comfy-draw stop             # stop ComfyUI and free the GPU
```

| Command | What it does |
|---|---|
| `comfy-draw status` | Whether ComfyUI runs; its version, the GPU and its free memory, the weights |
| `comfy-draw stop` | Stop ComfyUI; the next picture starts it again |
| `comfy-draw add` / `remove` | Connect the current repository, or disconnect it |
| `comfy-draw` | Serve MCP over stdio: what Claude Code runs |
| `comfy-draw help` / `--version` | The commands, and the version |

ComfyUI never starts on its own after a reboot: only a picture starts it (or
`mise run comfy:up`). It stays up, with about 12 GB of video memory taken, until
`comfy-draw stop`. ComfyUI's own web UI is at <http://127.0.0.1:8188>.

The weights, ComfyUI's outputs and its user folder are in
`~/.local/share/comfy-draw` (`COMFY_DRAW_DATA` in `mise.toml`), outside the repository.

## Tools

| Tool | What it does |
|---|---|
| `generate_image` | Draws a picture from `prompt`, with optional `width`, `height` (512–2048, multiples of 16), `seed`, `steps` and `save_to`. Returns a JPEG preview (at most 1024 px) and the path of the PNG. |
| `comfy_status` | ComfyUI's version, the GPU and its free memory, and whether the weights are in place. |

Pictures go to `~/Pictures/comfy-draw/<date>-<time>-<seed>.png` unless `save_to` names an
absolute path (a `.png` file or a folder). An existing file is never overwritten: the new
picture gets a number in its name (`fox-2.png`). The server reads three variables:

| Variable | Default |
|---|---|
| `COMFY_URL` | `http://127.0.0.1:8188`; with another address the server never starts Docker |
| `COMFY_DRAW_OUTPUT_DIR` | `~/Pictures/comfy-draw` |
| `COMFY_DRAW_DATA` | `~/.local/share/comfy-draw` |

## Tasks

For work on this repository:

| Task | What it does |
|---|---|
| `mise run comfy:up` / `comfy:down` / `comfy:logs` | Start, stop, follow ComfyUI |
| `mise run comfy:free` | Unload the models from video memory; ComfyUI keeps running |
| `mise run install` | Build the server and install it to `~/.local/bin/comfy-draw` |
| `mise run gate` | The checks before a commit |

ComfyUI also keeps its own copy of every picture, in `~/.local/share/comfy-draw/output`,
where its web UI finds it. Delete the files there whenever you like.

## The model

[Z-Image-Turbo](https://huggingface.co/Tongyi-MAI/Z-Image-Turbo) by Tongyi-MAI
(Alibaba), a 6B distilled model that draws in 8 steps, under Apache-2.0. The files are
ComfyUI's repackaging, [Comfy-Org/z_image_turbo](https://huggingface.co/Comfy-Org/z_image_turbo):
the diffusion model in bf16, the Qwen3 4B text encoder in fp8, and the VAE. The graph is
ComfyUI's official template for it, in `src/workflows/z_image_turbo.json`.

## License

MIT. The model and ComfyUI have their own licenses (Apache-2.0 and GPL-3.0); this
repository holds neither, only scripts that fetch them.
