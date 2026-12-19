#!/usr/bin/env bash
# Builds the keeper image, sends it to the k3s server and applies rusd.yaml.
# Usage: SERVER=root@<host> keeper/k8s/deploy.sh
set -euo pipefail
: "${SERVER:?set SERVER=user@host}"
HERE="$(cd "$(dirname "$0")" && pwd)"; ROOT="$HERE/../.."
IMAGE=docker.io/rusd/keeper:0.1.0
CTX=$(mktemp -d); trap 'rm -rf "$CTX"' EXIT
cp "$HERE/Dockerfile" "$(command -v stellar)" "$ROOT/scripts/common.sh" "$ROOT/keeper/keeper.sh" \
   "$ROOT/deployments/testnet.env" "$CTX/"
docker build -q -t "$IMAGE" "$CTX" >/dev/null
docker save "$IMAGE" | gzip -1 | ssh "$SERVER" 'gunzip | k3s ctr -n k8s.io images import - >/dev/null'
ssh "$SERVER" 'kubectl apply -f -' < "$HERE/rusd.yaml"
# The secret goes straight from the local key store to the cluster; it is never printed or written to disk.
python3 - "$HOME/.config/stellar/identity" <<'PY' | ssh "$SERVER" 'kubectl apply -f - >/dev/null' 
import base64, json, sys
d = sys.argv[1]
print(json.dumps({"apiVersion": "v1", "kind": "Secret", "type": "Opaque",
  "metadata": {"name": "stellar-identities", "namespace": "rusd"},
  "data": {f: base64.b64encode(open(f"{d}/{f}", "rb").read()).decode() for f in ("deployer.toml", "keeper.toml")}}))
PY
