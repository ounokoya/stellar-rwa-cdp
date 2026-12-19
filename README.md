# rUSD: a stablecoin backed by tokenized real-world assets, on Stellar

Stellar holds billions of dollars of tokenized real-world assets (RWA): treasury bills, money-market funds,
bonds. Almost none of it can be used as collateral: holders cannot borrow against it on chain, and only one
collateralized-debt protocol is live on the network.

**rUSD** fills that gap. It rebuilds [Liquity v1](https://github.com/liquity/dev), one of the most battle-tested
stablecoin designs on Ethereum, as Soroban smart contracts. You deposit a tokenized RWA and borrow rUSD against it:

- **Safe:** every position (a *trove*) must stay above **110 %** collateral; below that, anyone can liquidate it.
- **Held at $1:** anyone can always redeem 1 rUSD for $1 of collateral, taken from the riskiest troves first.
- **No admin:** once deployed and wired, nobody controls the vault, the token or the stability pool.

**Live app (testnet):** https://ounokoya.github.io/stellar-rwa-cdp/ · **Demo video (2 min 47):** https://youtu.be/GnW2rmFGElw

> **Testnet demo, not audited.** The collateral is `TBILL`, a test asset, and its price is pushed by a demo oracle.
> Do not use with real funds.

## Who it is for

- **RWA holders** who want liquidity without selling their position.
- **Stablecoin users** who want a dollar backed by real assets, with redemption as a hard floor.
- **Stability-pool depositors**, who earn collateral at a discount when troves are liquidated.
- **Keepers**, paid to liquidate risky troves (0.5 % of the collateral plus a 200 rUSD reserve).

## How it works

```
 borrower ──deposit TBILL──▶ ┌─────────┐ ──mint / burn──▶ rUSD token (SEP-41)
                             │  vault  │ ──offset()────▶ stability pool
 keeper ───liquidate()────▶  │         │ ◀─lastprice()── price feed (Reflector interface)
 rUSD holder ──redeem()───▶  └─────────┘
```

| Contract | Role | Liquity v1 origin |
|---|---|---|
| `vault` | Troves, their rules, the sorted list, collateral reserves | `BorrowerOperations`, `TroveManager`, `SortedTroves`, `ActivePool`, `DefaultPool`, `CollSurplusPool`, `GasPool` |
| `stable` | The rUSD token, mintable only by the vault | `LUSDToken` |
| `stability_pool` | rUSD deposits that absorb liquidated debt | `StabilityPool` |
| `price_feed` | Collateral price, same read interface as the [Reflector](https://github.com/reflector-network/reflector-contract) oracle | `PriceFeed` |

**Rules (from Liquity v1):**

| Rule | Value |
|---|---|
| Minimum collateral ratio (MCR) | 110 % |
| Borrowing fee | 0.5 %, added to the debt |
| Liquidation reserve | 200 rUSD, added to the debt, paid to the liquidator |
| Minimum net debt | 1 800 rUSD |
| Liquidator reward | 0.5 % of the collateral + the 200 rUSD reserve |
| Redemption fee | 0.5 % of the collateral redeemed |
| Price freshness | rejected if older than 4 hours |

**Liquidation:** the stability pool repays the trove's debt and receives its collateral (worth up to 110 % of the
debt, so depositors gain). If the pool is too small, the rest of the debt and collateral is shared between the other
troves, in proportion to their collateral.

**Redemption:** rUSD is burned and the redeemer gets $1 of collateral per rUSD (minus 0.5 %), taken from the
troves with the lowest ratio. This is what holds rUSD at $1.

### Worked example (the testnet demo)

TBILL at $100. B1 deposits 100 TBILL and borrows 7 000 rUSD: debt 7 235 (7 000 + 35 fee + 200 reserve), ratio
138.2 %. B2 deposits 200 TBILL, borrows 5 000 and puts 5 000 rUSD in the stability pool. TBILL drops to $79: B1 is at
109.2 %. The keeper liquidates B1 and gets 0.5 TBILL + 200 rUSD; the pool repays 5 000 and receives 68.76 TBILL
($5 432 of collateral for $5 000 of debt, +8.6 %); the remaining 2 235 rUSD of debt and 30.74 TBILL go to B2. B1
then redeems 1 000 rUSD and gets 12.595 TBILL ($995).

## Live on testnet

| Piece | Contract ID |
|---|---|
| `vault` | `CCDOG4NTVWJZL6MMRXEJO5QWZZGEHN7X3RYK6KSBQ2T7ANRVL4CXJJXF` |
| `stable` (rUSD) | `CDS5XSGKR5FSXFR5NOL5UWOOJEXWNJQ4TI6XGZEVYH5HEAK5JR5ZQ5JY` |
| `stability_pool` | `CBLLUQGSD3KYLVJEPLNPYHMHPE7BCJT7GEGXKBKQDIKZVTDQWDOOL6VB` |
| `price_feed` | `CDEYTMENYOPNCRQM6OTKXK3D3VUZDHMTVHGE4LLHJBX4AQ2YRLC2TSFS` |
| `TBILL` (Stellar Asset Contract) | `CBDN56YURZITBHSQCIXTZJ4W76CJCEETXPV7FPUEJYRBQIM3GICBMRAF` |

Transactions of the demo run (open them on [stellar.expert](https://stellar.expert/explorer/testnet)):

| Step | Transaction |
|---|---|
| B1 opens a trove | `b46e0ad707d65b94006ff7cf741a9d258b4d2331899879bdfcece26ed2957e24` |
| B2 opens a trove | `0eecaa93d834ea4339b5987ec71f6945b483b7e98947bbef754df22ab58bff91` |
| B2 deposits to the stability pool | `e853adda4349bfd24b0da34ebd1218a9b265428092bc7f9fbf9eead590d8d6db` |
| Price drops to $79 | `19b3800ba7260866adf5d2318152aa735ee1a353d2431169911eebdbf491482f` |
| Keeper liquidates B1 | `061c432385baf141471e0da80d9580d23a41c99c266dfa1b1861379d7a04f3f8` |
| B1 redeems 1 000 rUSD | `538de105d871d89e2e77e85909c853e5999886745ffd8584babdc2338858d26b` |
| B2 claims its pool gains | `04305f4cc78ff4e59b8f028722d455c1bbf2acfebfcf1ff890911691a8ff02d9` |

## How to run

Requirements: Rust with the `wasm32v1-none` target, the [Stellar CLI](https://developers.stellar.org/docs/tools/cli)
(tested with 30.1.0), Node.js 20+, `jq`.

```sh
# 1. Tests (85 tests; the random-sequence test runs 50 suites by default)
cargo test
P1_SUITES=300 cargo test --release -p vault p1_   # the full random run (about 1.5 min)

# 2. Deploy to testnet: creates and funds 4 test accounts (deployer, b1, b2, keeper),
#    deploys TBILL and the 4 contracts, wires them, writes deployments/testnet.env and web/public/config.json
./scripts/deploy.sh

# 3. Play the demo scenario: checks every number, prints each transaction hash
./scripts/demo.sh

# 4. Run the liquidation bot (every 30 s; --once for a single round)
./keeper/keeper.sh
#    The vault refuses prices older than 4 hours. --price re-pushes the last price, then runs one round;
#    a systemd user timer (keeper/systemd/) or a k3s CronJob (keeper/k8s/) does that every hour:
sed "s|@REPO@|$PWD|" keeper/systemd/rusd-keeper.service > ~/.config/systemd/user/rusd-keeper.service
cp keeper/systemd/rusd-keeper.timer ~/.config/systemd/user/ && systemctl --user enable --now rusd-keeper.timer
#    or as a k3s CronJob (the live testnet demo runs this way): SERVER=root@<host> keeper/k8s/deploy.sh

# 5. Web app (Freighter/Varial wallet on testnet)
cd web && npm install && npm run dev   # http://localhost:5174 (dev only: ?as=G… shows the page as that account, read-only)
```

## Testing

Every test is named after a line of the test plan: state transitions (`t01`–`t26`), errors (`x01`–`x27`),
security (`s01`–`s20`) and random sequences (`p1`).

- After every successful action, four invariants are checked: rUSD supply equals total debt; the vault holds exactly
  the collateral it owes; the stability pool holds at least the gains it owes; the sorted list holds exactly the
  open troves, in order. Every refused action is checked to leave the state unchanged.
- Authorization: each protected function is called with no signature (must fail), then the required signer is read
  from the recorded authorizations.
- Random sequences: 300 suites of 40 random actions (open, adjust, close, price moves, liquidate, redeem, pool
  deposit/withdraw/claim); no collateral is ever created or lost.
- Line coverage (`cargo llvm-cov`): `price-feed`, `stability-pool`, `stable` 100 %; `vault` 99.6 % (two unreachable
  defensive lines).
- Cost: opening the 200th trove takes 4.9 M instructions, a redemption 5.8 M.

## What is simulated, what is left out

| | |
|---|---|
| Simulated | `TBILL` is a test asset; its price is pushed by the `price_feed` admin. That admin can make any trove liquidable: it is the only admin in the system, and it exists for the demo. In production the vault would point to a real oracle (same interface as Reflector). |
| Left out of Liquity v1 | Recovery mode, variable (decaying) fees, the LQTY token and staking, front-end kickbacks, batch liquidations, multiple collateral types, Tellor fallback oracle, off-chain hints. |
| Different from Liquity v1 | The sorted list is bounded to 200 troves and kept in one storage entry (no hints needed). A partial redemption goes down to the minimum net debt and moves on, instead of being cancelled. The stability pool has no `scale` factor. |

## Security notes

- **Not audited.** Testnet only.
- Each contract has a one-shot wiring call (`init_minter`, `init_vault`, `init_pool`), signed by the deployer; the
  deployer key is then erased from the contract.
- The stability pool refuses withdrawals while any trove is under 110 %, so depositors cannot leave just before a
  liquidation.
- Arithmetic is checked (`overflow-checks = true`); rounding always favours the system.

## Credits and license

Design and rules from [Liquity v1](https://github.com/liquity/dev) (contracts under MIT). Oracle interface from
[Reflector](https://github.com/reflector-network/reflector-contract) (MIT). This code: MIT, see [LICENSE](LICENSE).
