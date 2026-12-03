# syntax=docker/dockerfile:1
#
# ComfyUI with PyTorch for CUDA 13.2, no custom nodes and no ComfyUI-Manager.
# Every version is pinned and was at least two days old when it was set:
#   - the base image, by digest (uv 0.13.10, Python 3.12.16, Debian trixie);
#   - ComfyUI, by the commit of its tag;
#   - torch and torchvision, exactly;
#   - the rest of ComfyUI's requirements, by PYPI_EXCLUDE_NEWER: uv takes no
#     version published after that time. (Not named UV_EXCLUDE_NEWER: an ARG is
#     in the environment of every RUN, and the PyTorch index gives no upload times.)
# To update, move them together and check each one's publish time (CLAUDE.md).

FROM ghcr.io/astral-sh/uv:0.13.10-python3.12-trixie-slim@sha256:a3fdff607889036fef414975e3701d14a2b6734ffec10cbdd5ce60d2b6c8853a

ARG COMFYUI_VERSION=v0.46.0
ARG COMFYUI_COMMIT=a277b5bf213e8a44fa34817b7770b54f86ef4cea
LABEL org.opencontainers.image.title="comfy-draw ComfyUI" \
      org.opencontainers.image.version="${COMFYUI_VERSION}" \
      org.opencontainers.image.revision="${COMFYUI_COMMIT}"
ARG TORCH_INDEX=https://download.pytorch.org/whl/cu132
ARG TORCH_VERSION=2.14.1+cu132
ARG TORCHVISION_VERSION=0.29.1+cu132
ARG PYPI_EXCLUDE_NEWER=2026-12-01T00:00:00Z

# The files on the mounted folders belong to the user who runs ComfyUI: uid 1000,
# the owner of the folders on the host.
ARG UID=1000
ARG GID=1000

ENV VIRTUAL_ENV=/opt/venv \
    PATH=/opt/venv/bin:$PATH \
    UV_LINK_MODE=copy \
    UV_COMPILE_BYTECODE=1 \
    PYTHONUNBUFFERED=1

RUN groupadd --gid "${GID}" comfy \
 && useradd --uid "${UID}" --gid "${GID}" --create-home --shell /usr/sbin/nologin comfy

ADD --keep-git-dir=false "https://github.com/Comfy-Org/ComfyUI.git#${COMFYUI_COMMIT}" /app/ComfyUI

WORKDIR /app/ComfyUI

RUN --mount=type=cache,target=/root/.cache/uv \
    uv venv "${VIRTUAL_ENV}" \
 && uv pip install --index-url "${TORCH_INDEX}" \
      "torch==${TORCH_VERSION}" "torchvision==${TORCHVISION_VERSION}" \
 && UV_EXCLUDE_NEWER="${PYPI_EXCLUDE_NEWER}" uv pip install -r requirements.txt

COPY extra_model_paths.yaml /app/extra_model_paths.yaml

RUN chown -R comfy:comfy /app/ComfyUI \
 && mkdir -p /data/models /data/output /data/user /data/input \
 && chown -R comfy:comfy /data

USER ${UID}:${GID}

# PyTorch 2.14 runs some operations as Triton kernels that it compiles on first
# use, which needs a C compiler the image doesn't have: without this, encoding
# the prompt fails. The switch is PyTorch's own and keeps the built-in kernels.
# Set here, after the large layers, so that changing it doesn't rebuild them.
ENV TORCH_DISABLE_NATIVE_JIT=1

EXPOSE 8188

HEALTHCHECK --interval=10s --timeout=5s --start-period=60s --retries=3 \
  CMD ["python", "-c", "import urllib.request; urllib.request.urlopen('http://127.0.0.1:8188/system_stats', timeout=4)"]

# Inside the container ComfyUI listens on every interface; compose.yaml publishes
# the port on 127.0.0.1 only.
CMD ["python", "main.py", \
     "--listen", "0.0.0.0", "--port", "8188", \
     "--disable-auto-launch", \
     "--extra-model-paths-config", "/app/extra_model_paths.yaml", \
     "--output-directory", "/data/output", \
     "--input-directory", "/data/input", \
     "--user-directory", "/data/user"]
