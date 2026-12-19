#!/usr/bin/env bash
# Deploys the test RWA (TBILL) and the four contracts, then wires them together.
# Usage: scripts/deploy.sh            (NETWORK=testnet by default)
source "$(dirname "$0")/common.sh"

for k in deployer b1 b2 keeper; do
  stellar keys address "$k" >/dev/null 2>&1 || stellar keys generate "$k" --network "$NET" --fund
done
DEP=$(addr deployer)

echo "== build"
(cd "$ROOT" && stellar contract build >/dev/null)

echo "== TBILL: classic asset issued by the deployer, wrapped in its Stellar Asset Contract"
TBILL_ASSET="TBILL:$DEP"
stellar contract asset deploy --network "$NET" --source-account deployer --asset "$TBILL_ASSET" >/dev/null 2>&1 || true
TBILL=$(stellar contract id asset --network "$NET" --asset "$TBILL_ASSET")

deploy() { # deploy <wasm-name> -- <constructor args>
  local name="$1"; shift
  stellar contract deploy --network "$NET" --source-account deployer --wasm "$WASM/$name.wasm" "$@"
}

echo "== contracts"
FEED=$(deploy price_feed -- --admin "$DEP" --decimals 14)
RUSD=$(deploy stable -- --deployer "$DEP")
POOL=$(deploy stability_pool -- --deployer "$DEP" --stable "$RUSD" --collateral "$TBILL")
VAULT=$(deploy vault -- --deployer "$DEP" --collateral "$TBILL" --stable "$RUSD" --price_feed "$FEED" --treasury "$DEP")

echo "== wiring (one-shot calls, then no admin is left on vault, stable, pool)"
invoke deployer "$RUSD" init_minter --minter "$VAULT" >/dev/null
invoke deployer "$POOL" init_vault --vault "$VAULT" >/dev/null
invoke deployer "$VAULT" init_pool --pool "$POOL" >/dev/null

cat > "$DEPLOY_FILE" <<EOV
TBILL_ASSET=$TBILL_ASSET
TBILL=$TBILL
FEED=$FEED
RUSD=$RUSD
POOL=$POOL
VAULT=$VAULT
EOV
echo "== saved to deployments/$NET.env"
cat "$DEPLOY_FILE"

echo "== web/public/config.json"
cat > "$ROOT/web/public/config.json" <<EOJ
{
  "rpcUrl": "${RPC_URL:-https://soroban-testnet.stellar.org}",
  "networkPassphrase": "${NETWORK_PASSPHRASE:-Test SDF Network ; September 2015}",
  "tbillAsset": "$TBILL_ASSET",
  "tbill": "$TBILL",
  "feed": "$FEED",
  "rusd": "$RUSD",
  "pool": "$POOL",
  "vault": "$VAULT"
}
EOJ
