# comfy-draw

An MCP server in Rust (`rmcp`, stdio) that draws pictures with ComfyUI running
Z-Image-Turbo in Docker. `README.md` covers setup and the tools.

## Commands

```bash
mise run gate        # before a commit: fmt, clippy, cargo-deny, cargo-shear, markdownlint, hadolint, tests
mise run format      # format the Rust in place
mise run comfy:up    # ComfyUI on 127.0.0.1:8188
cargo test -- --ignored   # the tests with the real ComfyUI (one of them restarts it)
```

`mise.toml` holds the tools and tasks; Rust comes from `rust-toolchain.toml`.

- Fix what the gate reports. Don't silence a check to make it pass.
- An exception in `deny.toml` (an ignored advisory or another license) needs a comment
  with the reason; ask the owner before adding one.

## Layout

- `src/workflow.rs` and `src/workflows/*.json`: the ComfyUI graphs in API format, and
  the JSON pointers each request fills in. A test checks that the pointers still land
  on the right nodes, and that the template loads the files in `Z_IMAGE_TURBO_MODELS`.
- `src/comfy.rs`: the HTTP client: `/prompt`, `/history/{id}`, `/view`,
  `/system_stats`, `/models/{folder}`.
- `src/launcher.rs`: `docker compose` on the built-in `docker/compose.yaml`: starts
  ComfyUI for the first picture, stops it for `comfy-draw stop`.
- `src/project.rs`: `comfy-draw add` and `remove`, the entry in a repository's `.mcp.json`.
- `src/output.rs`: where the PNG is saved, and the JPEG preview for Claude.
- `src/server.rs`: the tools and the instructions Claude reads on connecting
  (`INSTRUCTIONS`: how to prompt the model). Tool failures are returned as tool
  errors with a readable message, not as protocol errors.
- `docker/`: the ComfyUI image and `compose.yaml`. `models.txt`: the weights.

## The image

`docker/Dockerfile` sets `TORCH_DISABLE_NATIVE_JIT=1`. Without it, PyTorch 2.14 compiles
Triton kernels on first use and needs a C compiler that the slim image lacks, so encoding
the prompt fails. After an update of torch or ComfyUI, rebuild, start ComfyUI and run
`cargo test -- --ignored`: only a real generation shows a failure like this.

## Rules for the server

- Standard output is the MCP transport. Never print to it; diagnostics go to stderr.
  The one exception is clap's `--help` and `--version`, which end the process before a
  server exists.
  A child process never inherits it either (`src/launcher.rs`).
- The image tag is in `docker/compose.yaml` and in `IMAGE` (`src/launcher.rs`): change
  them together; a test compares them. The binary carries the compose file, so reinstall
  after changing it.
- ComfyUI has no authentication: keep its port on 127.0.0.1 in `compose.yaml`.
- The HTTP client is built with `no_proxy()`, so a system proxy can't intercept
  loopback traffic. Keep it.
- To add a model or a graph: add the weights to `models.txt` (URL at a fixed commit,
  sha256), the API-format JSON to `src/workflows/`, a request type in `workflow.rs`
  with tests, and a tool in `server.rs`.

## Allocator

`src/main.rs` makes `mimalloc` the global allocator. It is Microsoft's own Rust crate,
`contrib/rust` of <https://github.com/microsoft/mimalloc>, built from the C sources of
the same repository.

- Take it from git by the tag of a release, never from crates.io, where Microsoft
  doesn't publish it: the `mimalloc` there is another project.
- The feature `no_thp` turns transparent huge pages off for the whole process on Linux,
  which saves resident memory when the system sets them to `always`.
- `deny.toml` (`[sources].allow-git`) allows this one git repository. Ask the owner
  before allowing another.
- To update, change `tag` in `Cargo.toml` and check that `Cargo.lock` moves both
  `mimalloc` and `mimalloc-sys` to the commit of that tag. The quarantine doesn't cover
  git: check by hand that the release was published at least 2 days ago.

## Lints

`Cargo.toml` (`[lints]`) and `clippy.toml` hold the rules: `clippy::pedantic`, no
`unsafe` code, no unreachable `pub`, no `let _ =` on a `#[must_use]` value, no `dbg!`
or `println!`, and no panics in production code (`panic!`, `todo!`, `unwrap`,
`expect`, indexing, the `assert!` family, ...).

- Fix the code rather than silence a lint. An `#[allow]` or `#[expect]` needs
  `reason = "…"`; ask the owner before adding one to production code.
- Tests may panic: `src/main.rs` has the `cfg_attr(test, allow(…))`, and `clippy.toml`
  allows the rest in tests.

## Dependency quarantine

Nothing less than 2 days old goes in, in any of the places versions come from:

- **Crates.** `.cargo/config.toml` stops Cargo (1.100+) from resolving a version
  published less than 2 days ago. Never bypass it (no
  `CARGO_RESOLVER_INCOMPATIBLE_PUBLISH_AGE=allow`, no loosening the config). Review
  `git diff Cargo.lock` after any command that may resolve dependencies.
- **mise tools.** `minimum_release_age` covers what mise resolves itself, not the exact
  versions in `mise.toml`. Check their publish time before setting one, then run
  `mise lock` and commit `mise.lock`.
- **The Docker image** (`docker/Dockerfile`): the base image by digest, ComfyUI by the
  commit of its tag, torch and torchvision exactly, the rest of ComfyUI's requirements
  by `PYPI_EXCLUDE_NEWER`. Move them together, and check each publish time by hand.
- **Weights** (`models.txt`): a fixed commit of the Hugging Face repository and the
  sha256 of each file.

### `pin-project-lite` 0.2.18 (yanked)

On 2026-12-02 every `pin-project-lite` from 0.2.7 to 0.2.18 was yanked over an
unsoundness in its macro (taiki-e/pin-project-lite#100), and 0.2.19 was published.
`Cargo.lock` holds the yanked 0.2.18 until 0.2.19 is out of quarantine, after
2026-12-04 16:30 UTC; `cargo-deny` warns about it meanwhile. The bug needs code that
misuses `pin_project!`, which our dependencies don't. Then move to 0.2.19 with
`cargo update -p pin-project-lite` and delete this section.
