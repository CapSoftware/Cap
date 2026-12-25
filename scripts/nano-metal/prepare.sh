#!/usr/bin/env bash
set -euo pipefail

if [[ $# != 1 || -z "$1" || -e "$1" || -L "$1" ]]; then
	printf 'Usage: %s NEW_OUTPUT_DIRECTORY\n' "$0" >&2
	exit 1
fi

output="$1"
here="$(cd "$(dirname "$0")" && pwd)"
exporter="57f856fe755ed1e3d35d3cf88006f57107d93221"
revision="5c711e69110b7a9759876fe2e1ad4d831ab7bdc8"
tmp="$(mktemp -d "$(dirname "$output")/.nano-metal.XXXXXXXX")"
trap 'rm -rf -- "$tmp"' EXIT

(
	cd "$tmp"
	for file in export.py requirements.txt; do
		curl -fsSL "https://raw.githubusercontent.com/BradleyFarquharson/cohere-metal/$exporter/tools/$file" -o "$file"
	done
	shasum -a 256 -c <<'SUMS'
b97396ff566e15aeb21b3e1b928f81b2188f3ea54364dafb0eaef561ba9604a5  export.py
6a026f9914a1ab4ead8d628787661a2a34b54a34e8ceda1b4ad2375ec66027db  requirements.txt
SUMS

	uv venv --python 3.13 venv
	uv pip install --python venv/bin/python -r requirements.txt
	snapshot="$(venv/bin/hf download --quiet CohereLabs/cohere-transcribe-2.0-nano \
		--revision "$revision" --include '*.json' --include chat_template.jinja --include model.safetensors)"
	HF_HUB_OFFLINE=1 venv/bin/python export.py --model-dir "$snapshot" \
		--encoder-quant q8 --decoder-quant q4 --out release
	cd release
	cp "$here"/../../apps/desktop-gpui/licenses/cohere-transcribe-2.0-nano/{LICENSE-Apache-2.0.txt,NOTICE.txt} .
	shasum -a 256 LICENSE-Apache-2.0.txt NOTICE.txt alignment.json index.json vocab.json weights.bin > SHA256SUMS
)

mv "$tmp/release" "$output"
cat "$output/SHA256SUMS"
