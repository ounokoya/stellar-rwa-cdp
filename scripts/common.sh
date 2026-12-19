# shellcheck shell=bash disable=SC2034
# Shared settings for the scripts. Source it, don't run it.
set -euo pipefail
NET="${NETWORK:-testnet}"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
WASM="$ROOT/target/wasm32v1-none/release"
DEPLOY_FILE="$ROOT/deployments/$NET.env"
UNIT=10000000              # 7 decimals
PRICE_UNIT=100000000000000 # 14 decimals

addr() { stellar keys address "$1"; }

# invoke <source> <contract-id> <fn> [args...]  -> prints the result
invoke() {
  local src="$1" id="$2"; shift 2
  stellar contract invoke --network "$NET" --source-account "$src" --id "$id" -- "$@"
}

# view <contract-id> <fn> [args...]  -> read-only call, no transaction
view() {
  local id="$1"; shift
  stellar contract invoke --network "$NET" --source-account "${VIEW_AS:-deployer}" --send no --id "$id" -- "$@"
}

load_deployment() {
  [ -f "$DEPLOY_FILE" ] || { echo "Run scripts/deploy.sh first" >&2; exit 1; }
  # shellcheck disable=SC1090
  source "$DEPLOY_FILE"
}
