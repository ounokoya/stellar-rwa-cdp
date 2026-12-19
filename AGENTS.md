# Agent instructions

`rUSD` is Liquity v1 rebuilt as Soroban contracts on Stellar: users lock `TBILL` (a test tokenized T-bill) and
borrow `rUSD`, a dollar stablecoin. The README explains the design; this file says how to build, run and change it.

## Fastest check: the live testnet demo

The contracts are already deployed on testnet (ids in `deployments/testnet.env`, also listed in the README) and
`web/public/config.json` points the web app at them. One command starts the demo:

```sh
cd web && npm install && npm run dev    # http://localhost:5174
```

The same page is published on GitHub Pages (https://ounokoya.github.io/stellar-rwa-cdp/) by
`.github/workflows/pages.yml` on every push to `main`. No wallet is needed to read the system and the troves list. To act (open a trove, deposit, redeem), use Freighter or
Varial set to testnet. Development only: `http://localhost:5174/?as=<G… address>` shows the page as that account
would see it, read-only (nothing can be signed; the production build strips it).

## Requirements

| Tool | Tested with |
|---|---|
| Rust + target `wasm32v1-none` (`rustup target add wasm32v1-none`) | rustc 1.96.0 (1.84+ needed) |
| Stellar CLI (`stellar`) | 30.1.0 |
| Node.js | 26.3 (20+ should work) |
| `jq` | 1.7 |

No environment variable is required. Optional ones:

| Variable | Default | Used by |
|---|---|---|
| `NETWORK` | `testnet` | every script in `scripts/` and `keeper/` |
| `INTERVAL` | `30` (seconds) | `keeper/keeper.sh` loop |
| `PRICE_ADMIN` | `deployer` | `keeper/keeper.sh --price` (the identity allowed to set the price) |
| `P1_SUITES` | `50` | random-sequence test (`p1_`) |

Keys live in the Stellar CLI key store (`stellar keys`), never in this repository. `scripts/deploy.sh` creates the
test identities `deployer`, `b1`, `b2` and `keeper` and funds them with Friendbot (testnet only).

## Layout

```
contracts/
  price-feed/       price_feed: TBILL price, same read interface as the Reflector oracle; the admin pushes the price
  stable/           stable: the rUSD token (SEP-41); only the vault and the pool can mint or burn
  stability-pool/   stability_pool: rUSD deposits that absorb liquidated debt and receive the collateral
  vault/            vault: troves (open, adjust, close), liquidation, redemption; sorted list in src/sorted.rs
scripts/
  common.sh         shared helpers (invoke, view, units); sourced, not run
  deploy.sh         build, deploy TBILL and the 4 contracts, wire them, write deployments/<net>.env and web/public/config.json
  demo.sh           the 8-step demo scenario; checks every expected number, logs tx hashes to deployments/<net>-demo.log
keeper/
  keeper.sh         liquidation bot (loop, --once, or --price: refresh the demo price, then one round)
  systemd/          user timer that runs `keeper.sh --price` every hour
  k8s/              the same as a k3s CronJob (image, namespace `rusd`, deploy.sh); runs the live demo
web/                Vite + TypeScript page, no framework: src/main.ts (logic), src/style.css, index.html
deployments/        contract ids and demo transaction log (public data only)
```

## Build, test, deploy

From the repository root:

```sh
stellar contract build                            # every contract to target/wasm32v1-none/release/*.wasm
cargo test                                        # 85 host tests (about 2 min, mostly vault)
P1_SUITES=300 cargo test --release -p vault p1_   # full random-sequence run
cargo clippy --all-targets                        # expected: no warnings
./scripts/deploy.sh                               # fresh deployment (overwrites deployments/testnet.env and web/public/config.json)
./scripts/demo.sh                                 # run once, on a fresh deployment
./keeper/keeper.sh --once                         # one liquidation round
cd web && npx tsc --noEmit && npm run build
```

Use `stellar contract build`, not `cargo build --target wasm32v1-none`: it applies the flags and metadata the network
expects.

## Rules to keep when changing the code

- **Units.** Token amounts have 7 decimals (`1 rUSD = 10_000_000`). Prices have 14 decimals. Ratios are basis points
  (`11_000` = 110 %).
- **Liquity v1 constants** (top of `contracts/vault/src/lib.rs`): MCR 110 %, borrowing and redemption fee 0.5 %,
  liquidation reserve 200 rUSD, minimum net debt 1 800 rUSD, prices older than 4 hours refused, at most 10 troves per
  redemption, at most 200 troves. The web page repeats these values in `web/src/main.ts` for its previews: change
  both together.
- **Invariants** checked after every action in the tests: rUSD supply equals total debt; the vault holds exactly the
  collateral it owes; the pool holds at least the gains it owes; the sorted list holds exactly the open troves, in
  order. A refused action must leave the state unchanged.
- **Tests are named after the test plan:** `t` state transitions, `x` errors, `s` security, `p` random sequences.
  Add a test with every behaviour change.
- **Errors are panics with a short message** (for example `"ICR below MCR"`). The web page turns these messages into
  sentences in `explain()` in `web/src/main.ts`: keep the strings in sync.
- **The price feed is a demo oracle.** Its admin can move the price, so it can make any trove liquidatable. In
  production the vault would read a real oracle with the same interface (Reflector).

## What not to do

- Do not commit keys, `.stellar/`, `.soroban/`, `target/`, `web/node_modules/` or `web/dist/`.
- Do not run `scripts/demo.sh` twice on the same deployment: it expects fresh contracts.
- Do not deploy to mainnet: this is an unaudited demo.
