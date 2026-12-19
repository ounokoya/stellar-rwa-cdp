#!/usr/bin/env bash
# Liquidation bot: every INTERVAL seconds, reads the sorted troves (lowest ratio first) and
# liquidates each one under 110 %. Liquity paid this work with the 200 rUSD reserve and
# 0.5 % of the collateral; so does this vault.
# The demo oracle also needs a fresh price: the vault refuses prices older than 4 hours.
# --price re-pushes the last price with a new timestamp (signed by the feed admin, `deployer`),
# then runs one liquidation round. A systemd timer runs it every hour (keeper/systemd/).
# Usage: keeper/keeper.sh [--once | --price]
source "$(dirname "$0")/../scripts/common.sh"
load_deployment
K=$(addr keeper)
export VIEW_AS=keeper
INTERVAL="${INTERVAL:-30}"
MCR=11000

round() {
  local owners
  owners=$(view "$VAULT" sorted --start 0 --n 50 | tr -d '[]" ' | tr ',' ' ')
  for o in $owners; do
    [ -n "$o" ] || continue
    local icr
    icr=$(view "$VAULT" icr --owner "$o" | tr -d '"')
    if [ "$icr" -lt "$MCR" ]; then
      echo "$(date -u +%FT%TZ) liquidating $o (ICR $icr bps)"
      invoke keeper "$VAULT" liquidate --liquidator "$K" --owner "$o" || echo "  failed"
    else
      break # sorted by nominal ratio: the next ones are healthier
    fi
  done
}

push_price() {
  local asset last
  asset="{\"Stellar\":\"$TBILL\"}"
  last=$(view "$FEED" lastprice --asset "$asset" | jq -r '.price')
  if [ -z "$last" ] || [ "$last" = "null" ]; then echo "no price to refresh" >&2; exit 1; fi
  echo "$(date -u +%FT%TZ) price refreshed: $last"
  invoke "${PRICE_ADMIN:-deployer}" "$FEED" set_price --asset "$asset" --price "$last" >/dev/null
}

case "${1:-}" in
  --once) round; exit 0 ;;
  --price) push_price; round; exit 0 ;;
esac
while true; do round; sleep "$INTERVAL"; done
