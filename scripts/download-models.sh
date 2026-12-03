#!/usr/bin/env bash
# Download the weights listed in a models file and check their sha256.
#
#   download-models.sh <models.txt> <models folder>
#
# Safe to run again: a file whose hash matches is skipped, and an interrupted
# download resumes from its .part file.
set -euo pipefail

list=${1:?usage: download-models.sh <models.txt> <models folder>}
root=${2:?usage: download-models.sh <models.txt> <models folder>}

while read -r folder url sha256 rest; do
  [[ -z "${folder}" || "${folder}" == \#* ]] && continue
  if [[ -n "${rest:-}" || -z "${sha256:-}" ]]; then
    echo "bad line in ${list}: ${folder} ${url:-} ${sha256:-} ${rest:-}" >&2
    exit 1
  fi

  dir="${root}/${folder}"
  file="${dir}/$(basename "${url}")"
  mkdir -p "${dir}"

  if [[ -f "${file}" ]]; then
    echo "checking ${file}"
    if echo "${sha256}  ${file}" | sha256sum --check --status; then
      echo "  ok"
      continue
    fi
    echo "  hash differs, downloading again" >&2
    # From the start: resuming would append to the wrong bytes.
    rm -f "${file}" "${file}.part"
  fi

  echo "downloading ${url}"
  curl --fail --location --continue-at - --retry 5 --retry-delay 5 \
    --output "${file}.part" "${url}"

  if ! echo "${sha256}  ${file}.part" | sha256sum --check --status; then
    echo "sha256 mismatch for ${file}.part; delete it and run again" >&2
    exit 1
  fi
  mv "${file}.part" "${file}"
  echo "  ok"
done < "${list}"
