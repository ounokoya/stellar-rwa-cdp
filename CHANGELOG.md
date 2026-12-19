# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses [Semantic Versioning](https://semver.org/).

## [0.1.0] - 2026-12-18

First release, built for Stellar Hacks: Full Orbit. Runs on Stellar testnet; not audited.

### Added

- `vault` contract: Liquity v1 troves on Soroban. Open, add or withdraw collateral, borrow, repay and close;
  110 % minimum collateral ratio, 0.5 % borrowing fee, 200 rUSD liquidation reserve, 1 800 rUSD minimum net debt.
- Liquidation: by the stability pool when it holds enough rUSD, otherwise redistributed to the other troves; the
  liquidator earns 0.5 % of the collateral plus the 200 rUSD reserve. Surplus collateral can be claimed by the owner.
- Redemption: rUSD for $1 of TBILL minus 0.5 %, taken from the lowest-ratio troves (up to 10 per call, partial
  redemption down to the minimum net debt).
- Sorted trove list (by nominal ratio) kept on chain, up to 200 troves.
- `stable` contract: the rUSD token (SEP-41), minted and burned only by the vault and the stability pool.
- `stability_pool` contract: rUSD deposits that repay liquidated debt and receive its TBILL, with per-depositor gains.
  Withdrawals pause while a trove is under 110 %.
- `price_feed` contract: demo oracle with the Reflector read interface; prices older than 4 hours are refused.
- Scripts: `deploy.sh` (testnet deployment and wiring), `demo.sh` (8-step scenario that checks every number),
  `keeper.sh` (liquidation bot, and `--price` to refresh the demo price) with an hourly systemd timer.
- Web app (Vite + TypeScript): system stats, trove, stability pool and redeem tabs with live previews (fee, total
  debt, liquidation price, new ratio, troves touched by a redemption), wallet connection (Freighter / Varial),
  TBILL trustline, troves list with one-click liquidation, plain-English errors, mobile layout.
- 85 tests (state transitions, errors, security, random sequences) with invariant checks after every action.
- Testnet deployment and demo transactions, listed in the README.
