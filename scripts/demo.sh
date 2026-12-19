#!/usr/bin/env bash
# Plays the Phase 6 scenario on the network, checks every expected number and stops at the
# first difference. Each transaction hash goes to deployments/<network>-demo.log.
#   1 TBILL to B1 (100) and B2 (200), price $100
#   2 B1 opens a trove: 100 TBILL, borrows 7 000 rUSD   -> debt 7 235, ratio 138.21 %
#   3 B2 opens a trove: 200 TBILL, borrows 5 000 rUSD   -> debt 5 225, ratio 382.77 %
#   4 B2 deposits 5 000 rUSD in the stability pool
#   5 price drops to $79                                -> B1 at 109.19 %
#   6 the keeper liquidates B1                          -> pool pays 5 000, gets 68.76 TBILL
#   7 B1 redeems 1 000 rUSD                             -> 12.595 TBILL
#   8 B2 claims its pool gains                          -> 68.76 TBILL
# Run it once on fresh contracts (scripts/deploy.sh first).
source "$(dirname "$0")/common.sh"
load_deployment
B1=$(addr b1); B2=$(addr b2); K=$(addr keeper)
ASSET="{\"Stellar\":\"$TBILL\"}"
LOG="$ROOT/deployments/$NET-demo.log"
: > "$LOG"

step() { # step <title> <source> <contract> <fn> [args...]
  local title="$1"; shift
  echo "== $title"
  local out hash
  out=$(invoke "$@" 2>&1) || { echo "$out"; exit 1; }
  hash=$(grep -oE '[0-9a-f]{64}' <<<"$out" | head -1 || true)
  echo "   tx ${hash:-?}"
  echo "$title | ${hash:-?}" >> "$LOG"
}

expect() { # expect <label> <actual> <expected>
  local actual
  actual=$(tr -d '"' <<<"$2")
  if [ "$actual" = "$3" ]; then
    echo "   ok  $1 = $3"
  else
    echo "   FAIL $1: got $actual, expected $3" >&2
    exit 1
  fi
}

field() { jq -r ".$2" <<<"$1"; } # field <json> <name>

echo "== B01 wiring is one-shot"
if invoke deployer "$VAULT" init_pool --pool "$POOL" >/dev/null 2>&1; then
  echo "   FAIL a second init_pool went through" >&2; exit 1
fi
echo "   ok  second init_pool refused"

echo "== trustlines for TBILL"
for k in b1 b2 keeper; do
  stellar tx new change-trust --network "$NET" --source-account "$k" --line "$TBILL_ASSET" >/dev/null 2>&1 || true
done
step "1a mint 100 TBILL to B1" deployer "$TBILL" mint --to "$B1" --amount $((100 * UNIT))
step "1b mint 200 TBILL to B2" deployer "$TBILL" mint --to "$B2" --amount $((200 * UNIT))
step "1c price \$100" deployer "$FEED" set_price --asset "$ASSET" --price $((100 * PRICE_UNIT))

step "B02 B1 opens a trove" b1 "$VAULT" open_trove --owner "$B1" --coll $((100 * UNIT)) --amount $((7000 * UNIT))
expect "B1 debt" "$(field "$(view "$VAULT" trove --owner "$B1")" debt)" $((7235 * UNIT))
expect "B1 ratio (bps)" "$(view "$VAULT" icr --owner "$B1")" 13821

step "B03 B2 opens a trove" b2 "$VAULT" open_trove --owner "$B2" --coll $((200 * UNIT)) --amount $((5000 * UNIT))
expect "B2 debt" "$(field "$(view "$VAULT" trove --owner "$B2")" debt)" $((5225 * UNIT))
expect "B2 ratio (bps)" "$(view "$VAULT" icr --owner "$B2")" 38277

step "B04 B2 deposits to the stability pool" b2 "$POOL" deposit --owner "$B2" --amount $((5000 * UNIT))
expect "pool total" "$(view "$POOL" total)" $((5000 * UNIT))

step "B05 price \$79" deployer "$FEED" set_price --asset "$ASSET" --price $((79 * PRICE_UNIT))
expect "B1 ratio (bps)" "$(view "$VAULT" icr --owner "$B1")" 10919

echo "== B06 keeper liquidates B1"
out=$("$ROOT/keeper/keeper.sh" --once 2>&1) || { echo "$out"; exit 1; }
hash=$(grep -oE '[0-9a-f]{64}' <<<"$out" | head -1 || true)
echo "   tx ${hash:-?}"
echo "B06 keeper liquidates B1 | ${hash:-?}" >> "$LOG"
expect "B1 trove" "$(view "$VAULT" trove --owner "$B1")" "null"
expect "keeper TBILL" "$(view "$TBILL" balance --id "$K")" 5000000
expect "keeper rUSD" "$(view "$RUSD" balance --id "$K")" $((200 * UNIT))
expect "B2 pool gains" "$(view "$POOL" gains_of --owner "$B2")" 687629578
expect "B2 debt" "$(field "$(view "$VAULT" trove --owner "$B2")" debt)" $((7460 * UNIT))

step "B07 B1 redeems 1 000 rUSD" b1 "$VAULT" redeem --redeemer "$B1" --amount $((1000 * UNIT))
expect "B1 TBILL" "$(view "$TBILL" balance --id "$B1")" 125949367
expect "B2 debt" "$(field "$(view "$VAULT" trove --owner "$B2")" debt)" $((6460 * UNIT))

step "B08 B2 claims its pool gains" b2 "$POOL" claim_gains --owner "$B2"
expect "B2 TBILL" "$(view "$TBILL" balance --id "$B2")" 687629578

echo "== all checks passed; hashes in deployments/$NET-demo.log"
