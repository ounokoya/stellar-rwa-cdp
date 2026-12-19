#![no_std]
//! Vault: the core of Liquity v1 (`BorrowerOperations`, `TroveManager`, `ActivePool`,
//! `DefaultPool`, `CollSurplusPool`, `GasPool`) in one Soroban contract (ADR-0005).
//!
//! A trove holds RWA collateral and a rUSD debt. It must stay above 110 % collateral ratio
//! (MCR), otherwise anyone can liquidate it: the stability pool repays what it can and takes
//! the collateral, the rest is redistributed to the other troves. Any rUSD holder can redeem
//! rUSD for $1 of collateral, taken from the least collateralized troves first.
//!
//! Left out on purpose (see README): recovery mode, variable fees (baseRate), LQTY,
//! batch liquidations, hints.
use soroban_sdk::{
    contract, contractclient, contractevent, contractimpl, contracttype, token::TokenClient,
    Address, Env, Symbol, Vec,
};

mod sorted;
mod test;

/// 7 decimals, like Stellar assets.
pub const UNIT: i128 = 10_000_000;
/// `LUSD_GAS_COMPENSATION`: reserve paid to the liquidator.
pub const GAS_COMP: i128 = 200 * UNIT;
/// `MIN_NET_DEBT`, as in Liquity: it also makes filling the bounded trove list expensive
/// (200 troves need about $440 000 of collateral).
pub const MIN_NET_DEBT: i128 = 1_800 * UNIT;
/// Basis points.
pub const BPS: i128 = 10_000;
/// `MCR`: 110 %.
pub const MCR_BPS: i128 = 11_000;
/// `BORROWING_FEE_FLOOR`, used as a fixed fee: 0.5 %.
pub const BORROW_FEE_BPS: i128 = 50;
/// `REDEMPTION_FEE_FLOOR`, used as a fixed fee: 0.5 %.
pub const REDEEM_FEE_BPS: i128 = 50;
/// `PERCENT_DIVISOR`: the liquidator gets 1/200 of the collateral.
pub const COLL_COMP_DIVISOR: i128 = 200;
/// Prices are normalized to 14 decimals (Reflector format).
pub const PRICE_DECIMALS: u32 = 14;
/// `TIMEOUT` of Liquity's PriceFeed: 4 hours.
pub const PRICE_TIMEOUT: u64 = 4 * 3600;
pub const MAX_TROVES: u32 = 200;
pub const MAX_REDEEM_ITERATIONS: u32 = 10;
/// `DECIMAL_PRECISION`.
const ONE: i128 = 1_000_000_000_000_000_000;
/// `NICR_PRECISION`.
const NICR_PRECISION: i128 = 100_000_000_000_000_000_000;
const DAY_LEDGERS: u32 = 17_280;
const TTL: u32 = 30 * DAY_LEDGERS;

// ---- Interfaces of the other contracts ----

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Asset {
    Stellar(Address),
    Other(Symbol),
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PriceData {
    pub price: i128,
    pub timestamp: u64,
}

#[allow(dead_code)]
#[contractclient(name = "FeedClient")]
pub trait Feed {
    fn lastprice(env: Env, asset: Asset) -> Option<PriceData>;
    fn decimals(env: Env) -> u32;
}

#[allow(dead_code)]
#[contractclient(name = "MinterClient")]
pub trait Minter {
    fn mint(env: Env, to: Address, amount: i128);
    fn burn_by_minter(env: Env, from: Address, amount: i128);
}

#[allow(dead_code)]
#[contractclient(name = "PoolClient")]
pub trait Pool {
    fn total(env: Env) -> i128;
    fn offset(env: Env, debt: i128, coll: i128);
}

// ---- Storage ----

#[contracttype]
pub enum Key {
    Deployer,
    Config,
    Totals,
    Trove(Address),
    Surplus(Address),
    Sorted,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Config {
    pub collateral: Address,
    pub stable: Address,
    pub price_feed: Address,
    pub treasury: Address,
    pub pool: Option<Address>,
}

/// One trove. `coll` and `debt` exclude pending redistribution rewards.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Trove {
    pub coll: i128,
    pub debt: i128,
    pub stake: i128,
    pub l_coll: i128,
    pub l_debt: i128,
}

/// System totals. `active_*` = sum of troves' own coll/debt (ActivePool); `default_*` =
/// redistributed amounts not yet applied to troves (DefaultPool); `surplus` = collateral owed
/// to owners of troves closed by redemption (CollSurplusPool).
#[contracttype]
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Totals {
    pub active_coll: i128,
    pub active_debt: i128,
    pub default_coll: i128,
    pub default_debt: i128,
    pub total_stakes: i128,
    pub l_coll: i128,
    pub l_debt: i128,
    pub surplus: i128,
}

/// A trove as seen from outside: pending rewards included.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TroveView {
    pub coll: i128,
    pub debt: i128,
}

// ---- Events ----

#[contractevent]
pub struct TroveUpdated {
    #[topic]
    pub owner: Address,
    pub coll: i128,
    pub debt: i128,
    pub operation: Symbol,
}

#[contractevent]
pub struct Liquidated {
    #[topic]
    pub owner: Address,
    pub debt: i128,
    pub coll: i128,
    pub debt_to_pool: i128,
    pub coll_to_pool: i128,
    pub debt_redistributed: i128,
    pub coll_redistributed: i128,
    pub liquidator: Address,
}

#[contractevent]
pub struct Redeemed {
    #[topic]
    pub redeemer: Address,
    pub rusd_burned: i128,
    pub coll_sent: i128,
    pub fee: i128,
}

// ---- Helpers ----

pub fn bump_persistent(env: &Env, k: &Key) {
    env.storage().persistent().extend_ttl(k, TTL / 2, TTL);
}

fn config(env: &Env) -> Config {
    env.storage().instance().extend_ttl(TTL / 2, TTL);
    env.storage()
        .instance()
        .get(&Key::Config)
        .expect("not initialized")
}

fn pool_of(c: &Config) -> Address {
    c.pool.clone().expect("pool not set")
}

fn totals(env: &Env) -> Totals {
    env.storage()
        .instance()
        .get(&Key::Totals)
        .unwrap_or_default()
}

fn save_totals(env: &Env, t: &Totals) {
    env.storage().instance().set(&Key::Totals, t);
}

fn load_trove(env: &Env, owner: &Address) -> Option<Trove> {
    let k = Key::Trove(owner.clone());
    let t: Option<Trove> = env.storage().persistent().get(&k);
    if t.is_some() {
        bump_persistent(env, &k);
    }
    t
}

fn save_trove(env: &Env, owner: &Address, t: &Trove) {
    let k = Key::Trove(owner.clone());
    env.storage().persistent().set(&k, t);
    bump_persistent(env, &k);
}

/// Current price of the collateral, 14 decimals; fails if missing or older than 4 hours.
fn price(env: &Env, c: &Config) -> i128 {
    let feed = FeedClient::new(env, &c.price_feed);
    let p = feed
        .lastprice(&Asset::Stellar(c.collateral.clone()))
        .expect("no price");
    if env.ledger().timestamp() > p.timestamp + PRICE_TIMEOUT {
        panic!("stale price");
    }
    let d = feed.decimals();
    if d <= PRICE_DECIMALS {
        p.price * 10i128.pow(PRICE_DECIMALS - d)
    } else {
        p.price / 10i128.pow(d - PRICE_DECIMALS)
    }
}

/// Collateral value in rUSD units.
fn value(coll: i128, price: i128) -> i128 {
    coll * price / 10i128.pow(PRICE_DECIMALS)
}

fn icr_bps(coll: i128, debt: i128, price: i128) -> i128 {
    if debt == 0 {
        return i128::MAX;
    }
    value(coll, price) * BPS / debt
}

fn nicr(coll: i128, debt: i128) -> i128 {
    coll * NICR_PRECISION / debt
}

fn pending(t: &Trove, s: &Totals) -> (i128, i128) {
    (
        t.stake * (s.l_coll - t.l_coll) / ONE,
        t.stake * (s.l_debt - t.l_debt) / ONE,
    )
}

/// `_applyPendingRewards`: moves the trove's share of redistributions from default to active.
fn apply_pending(t: &mut Trove, s: &mut Totals) {
    let (pc, pd) = pending(t, s);
    t.coll += pc;
    t.debt += pd;
    s.default_coll -= pc;
    s.default_debt -= pd;
    s.active_coll += pc;
    s.active_debt += pd;
    t.l_coll = s.l_coll;
    t.l_debt = s.l_debt;
}

/// `_updateStakeAndTotalStakes` (stake = collateral).
fn update_stake(t: &mut Trove, s: &mut Totals) {
    s.total_stakes = s.total_stakes - t.stake + t.coll;
    t.stake = t.coll;
}

/// `_redistributeDebtAndColl`: shares `coll` and `debt` between all troves by stake.
fn redistribute(s: &mut Totals, coll: i128, debt: i128) {
    if s.total_stakes <= 0 {
        panic!("no trove to redistribute to");
    }
    s.l_coll += coll * ONE / s.total_stakes;
    s.l_debt += debt * ONE / s.total_stakes;
    s.default_coll += coll;
    s.default_debt += debt;
}

fn borrow_fee(amount: i128) -> i128 {
    amount * BORROW_FEE_BPS / BPS
}

fn emit(env: &Env, owner: &Address, t: &Trove, op: &str) {
    TroveUpdated {
        owner: owner.clone(),
        coll: t.coll,
        debt: t.debt,
        operation: Symbol::new(env, op),
    }
    .publish(env);
}

#[contract]
pub struct Vault;

impl Vault {
    /// `_adjustTrove`: `coll_change` > 0 adds collateral, < 0 withdraws; `debt_change` > 0
    /// borrows (fee added), < 0 repays.
    fn adjust(env: &Env, owner: &Address, coll_change: i128, debt_change: i128, op: &str) {
        owner.require_auth();
        let c = config(env);
        let p = price(env, &c);
        let mut s = totals(env);
        let mut t = load_trove(env, owner).expect("no trove");
        apply_pending(&mut t, &mut s);
        let fee = if debt_change > 0 {
            borrow_fee(debt_change)
        } else {
            0
        };
        let coll = t.coll + coll_change;
        let debt = t.debt + debt_change + fee;
        if coll < 0 {
            panic!("not enough collateral");
        }
        if debt - GAS_COMP < MIN_NET_DEBT {
            panic!("net debt below minimum");
        }
        if icr_bps(coll, debt, p) < MCR_BPS {
            panic!("ICR below MCR");
        }
        let token = TokenClient::new(env, &c.collateral);
        let minter = MinterClient::new(env, &c.stable);
        let me = env.current_contract_address();
        if coll_change > 0 {
            token.transfer(owner, &me, &coll_change);
        } else if coll_change < 0 {
            token.transfer(&me, owner, &(-coll_change));
        }
        if debt_change > 0 {
            minter.mint(owner, &debt_change);
            if fee > 0 {
                minter.mint(&c.treasury, &fee);
            }
        } else if debt_change < 0 {
            minter.burn_by_minter(owner, &(-debt_change));
        }
        s.active_coll += coll - t.coll;
        s.active_debt += debt - t.debt;
        t.coll = coll;
        t.debt = debt;
        update_stake(&mut t, &mut s);
        save_trove(env, owner, &t);
        save_totals(env, &s);
        sorted::upsert(env, owner, nicr(t.coll, t.debt));
        emit(env, owner, &t, op);
    }

    /// Removes a trove from storage, the sorted list and the active totals.
    fn remove_trove(env: &Env, owner: &Address, t: &Trove, s: &mut Totals) {
        s.active_coll -= t.coll;
        s.active_debt -= t.debt;
        s.total_stakes -= t.stake;
        env.storage()
            .persistent()
            .remove(&Key::Trove(owner.clone()));
        sorted::remove(env, owner);
    }
}

#[contractimpl]
impl Vault {
    pub fn __constructor(
        env: Env,
        deployer: Address,
        collateral: Address,
        stable: Address,
        price_feed: Address,
        treasury: Address,
    ) {
        env.storage().instance().set(&Key::Deployer, &deployer);
        let c = Config {
            collateral,
            stable,
            price_feed,
            treasury,
            pool: None,
        };
        env.storage().instance().set(&Key::Config, &c);
    }

    /// One shot, deployer only: fixes the stability pool; afterwards there is no admin
    /// (Liquity `setAddresses` + `_renounceOwnership`).
    pub fn init_pool(env: Env, pool: Address) {
        let mut c = config(&env);
        if c.pool.is_some() {
            panic!("pool already set");
        }
        let deployer: Address = env.storage().instance().get(&Key::Deployer).unwrap();
        deployer.require_auth();
        c.pool = Some(pool);
        env.storage().instance().set(&Key::Config, &c);
        env.storage().instance().remove(&Key::Deployer);
    }

    /// `openTrove`: deposits `coll`, mints `amount` rUSD to the owner. Debt = amount + 0.5 %
    /// fee + 200 reserve.
    pub fn open_trove(env: Env, owner: Address, coll: i128, amount: i128) {
        owner.require_auth();
        let c = config(&env);
        pool_of(&c);
        if load_trove(&env, &owner).is_some() {
            panic!("trove exists");
        }
        if coll <= 0 || amount <= 0 {
            panic!("amounts must be positive");
        }
        let p = price(&env, &c);
        let fee = borrow_fee(amount);
        let debt = amount + fee + GAS_COMP;
        if debt - GAS_COMP < MIN_NET_DEBT {
            panic!("net debt below minimum");
        }
        if icr_bps(coll, debt, p) < MCR_BPS {
            panic!("ICR below MCR");
        }
        let me = env.current_contract_address();
        TokenClient::new(&env, &c.collateral).transfer(&owner, &me, &coll);
        let minter = MinterClient::new(&env, &c.stable);
        minter.mint(&owner, &amount);
        if fee > 0 {
            minter.mint(&c.treasury, &fee);
        }
        minter.mint(&me, &GAS_COMP);
        let mut s = totals(&env);
        let t = Trove {
            coll,
            debt,
            stake: coll,
            l_coll: s.l_coll,
            l_debt: s.l_debt,
        };
        s.active_coll += coll;
        s.active_debt += debt;
        s.total_stakes += coll;
        save_trove(&env, &owner, &t);
        save_totals(&env, &s);
        sorted::upsert(&env, &owner, nicr(coll, debt));
        emit(&env, &owner, &t, "open");
    }

    /// `addColl`
    pub fn add_coll(env: Env, owner: Address, amount: i128) {
        if amount <= 0 {
            panic!("amount must be positive");
        }
        Self::adjust(&env, &owner, amount, 0, "add_coll");
    }

    /// `withdrawColl`
    pub fn withdraw_coll(env: Env, owner: Address, amount: i128) {
        if amount <= 0 {
            panic!("amount must be positive");
        }
        Self::adjust(&env, &owner, -amount, 0, "withdraw_coll");
    }

    /// `withdrawLUSD`
    pub fn borrow(env: Env, owner: Address, amount: i128) {
        if amount <= 0 {
            panic!("amount must be positive");
        }
        Self::adjust(&env, &owner, 0, amount, "borrow");
    }

    /// `repayLUSD`
    pub fn repay(env: Env, owner: Address, amount: i128) {
        if amount <= 0 {
            panic!("amount must be positive");
        }
        Self::adjust(&env, &owner, 0, -amount, "repay");
    }

    /// `closeTrove`: the owner repays the debt minus the reserve, gets the collateral back.
    pub fn close_trove(env: Env, owner: Address) {
        owner.require_auth();
        let c = config(&env);
        if sorted::len(&env) <= 1 {
            panic!("only one trove");
        }
        let mut s = totals(&env);
        let mut t = load_trove(&env, &owner).expect("no trove");
        apply_pending(&mut t, &mut s);
        let me = env.current_contract_address();
        let minter = MinterClient::new(&env, &c.stable);
        minter.burn_by_minter(&owner, &(t.debt - GAS_COMP));
        minter.burn_by_minter(&me, &GAS_COMP);
        TokenClient::new(&env, &c.collateral).transfer(&me, &owner, &t.coll);
        Self::remove_trove(&env, &owner, &t, &mut s);
        save_totals(&env, &s);
        emit(
            &env,
            &owner,
            &Trove {
                coll: 0,
                debt: 0,
                stake: 0,
                l_coll: 0,
                l_debt: 0,
            },
            "close",
        );
    }

    /// `liquidate` (normal mode): the trove must be under 110 %. The stability pool repays
    /// what it can and receives the matching collateral; the rest is redistributed. The
    /// liquidator receives 0.5 % of the collateral and the 200 rUSD reserve.
    pub fn liquidate(env: Env, liquidator: Address, owner: Address) {
        liquidator.require_auth();
        let c = config(&env);
        let pool = pool_of(&c);
        let p = price(&env, &c);
        let mut s = totals(&env);
        let mut t = load_trove(&env, &owner).expect("no trove");
        apply_pending(&mut t, &mut s);
        if icr_bps(t.coll, t.debt, p) >= MCR_BPS {
            panic!("trove not liquidatable");
        }
        if sorted::len(&env) <= 1 {
            panic!("only one trove");
        }
        let comp = t.coll / COLL_COMP_DIVISOR;
        let to_liquidate = t.coll - comp;
        let pool_client = PoolClient::new(&env, &pool);
        let debt_to_pool = t.debt.min(pool_client.total());
        let coll_to_pool = to_liquidate * debt_to_pool / t.debt;
        let debt_redist = t.debt - debt_to_pool;
        let coll_redist = to_liquidate - coll_to_pool;

        Self::remove_trove(&env, &owner, &t, &mut s);
        let me = env.current_contract_address();
        let token = TokenClient::new(&env, &c.collateral);
        if debt_to_pool > 0 {
            MinterClient::new(&env, &c.stable).burn_by_minter(&pool, &debt_to_pool);
            token.transfer(&me, &pool, &coll_to_pool);
            pool_client.offset(&debt_to_pool, &coll_to_pool);
        }
        if debt_redist > 0 || coll_redist > 0 {
            redistribute(&mut s, coll_redist, debt_redist);
            // The redistributed collateral leaves the active pool for the default pool.
        }
        save_totals(&env, &s);
        token.transfer(&me, &liquidator, &comp);
        TokenClient::new(&env, &c.stable).transfer(&me, &liquidator, &GAS_COMP);
        Liquidated {
            owner,
            debt: t.debt,
            coll: t.coll,
            debt_to_pool,
            coll_to_pool,
            debt_redistributed: debt_redist,
            coll_redistributed: coll_redist,
            liquidator,
        }
        .publish(&env);
    }

    /// `redeemCollateral`: burns up to `amount` rUSD and sends $1 of collateral per rUSD,
    /// minus a 0.5 % fee, taken from the least collateralized troves above 110 % (at most
    /// 10 troves per call). A trove whose debt falls to the reserve is closed and its
    /// remaining collateral can be claimed with `claim_surplus`. Returns the rUSD redeemed.
    pub fn redeem(env: Env, redeemer: Address, amount: i128) -> i128 {
        redeemer.require_auth();
        if amount <= 0 {
            panic!("amount must be positive");
        }
        let c = config(&env);
        let p = price(&env, &c);
        let mut s = totals(&env);
        let nodes = sorted::load(&env);
        let mut remaining = amount;
        let mut coll_out = 0i128;
        let me = env.current_contract_address();
        let minter = MinterClient::new(&env, &c.stable);
        for node in nodes.iter().take(MAX_REDEEM_ITERATIONS as usize) {
            let owner = node.owner;
            if remaining == 0 {
                break;
            }
            let mut t = load_trove(&env, &owner).unwrap();
            apply_pending(&mut t, &mut s);
            if icr_bps(t.coll, t.debt, p) < MCR_BPS {
                update_stake(&mut t, &mut s);
                save_trove(&env, &owner, &t);
                continue;
            }
            // Either the whole net debt, or a part that leaves at least the minimum net debt.
            // (Liquity cancels a partial redemption below the minimum and relies on hints;
            // without hints we redeem down to the minimum and move on.)
            let full = t.debt - GAS_COMP;
            let red = if remaining >= full {
                full
            } else {
                remaining.min(full - MIN_NET_DEBT)
            };
            if red <= 0 {
                update_stake(&mut t, &mut s);
                save_trove(&env, &owner, &t);
                continue;
            }
            let coll_lot = red * 10i128.pow(PRICE_DECIMALS) / p;
            let new_debt = t.debt - red;
            let new_coll = t.coll - coll_lot;
            if new_debt == GAS_COMP {
                // `_redeemCloseTrove`: cancel the reserve, keep the rest as surplus.
                minter.burn_by_minter(&me, &GAS_COMP);
                Self::remove_trove(&env, &owner, &t, &mut s);
                let k = Key::Surplus(owner.clone());
                let prev: i128 = env.storage().persistent().get(&k).unwrap_or(0);
                env.storage().persistent().set(&k, &(prev + new_coll));
                bump_persistent(&env, &k);
                s.surplus += new_coll;
                emit(
                    &env,
                    &owner,
                    &Trove {
                        coll: 0,
                        debt: 0,
                        stake: 0,
                        l_coll: 0,
                        l_debt: 0,
                    },
                    "redeemed_close",
                );
            } else {
                s.active_coll -= coll_lot;
                s.active_debt -= red;
                t.coll = new_coll;
                t.debt = new_debt;
                update_stake(&mut t, &mut s);
                save_trove(&env, &owner, &t);
                sorted::upsert(&env, &owner, nicr(t.coll, t.debt));
                emit(&env, &owner, &t, "redeemed");
            }
            remaining -= red;
            coll_out += coll_lot;
        }
        let redeemed = amount - remaining;
        if redeemed == 0 {
            panic!("nothing to redeem");
        }
        let fee = coll_out * REDEEM_FEE_BPS / BPS;
        minter.burn_by_minter(&redeemer, &redeemed);
        let token = TokenClient::new(&env, &c.collateral);
        token.transfer(&me, &redeemer, &(coll_out - fee));
        if fee > 0 {
            if s.total_stakes > 0 {
                // The fee stays in the vault and goes to the remaining troves.
                redistribute(&mut s, fee, 0);
            } else {
                token.transfer(&me, &c.treasury, &fee);
            }
        }
        save_totals(&env, &s);
        Redeemed {
            redeemer,
            rusd_burned: redeemed,
            coll_sent: coll_out - fee,
            fee,
        }
        .publish(&env);
        redeemed
    }

    /// `claimCollateral`: collateral left from a trove closed by redemption.
    pub fn claim_surplus(env: Env, owner: Address) {
        owner.require_auth();
        let c = config(&env);
        let k = Key::Surplus(owner.clone());
        let amount: i128 = env.storage().persistent().get(&k).expect("no surplus");
        env.storage().persistent().remove(&k);
        let mut s = totals(&env);
        s.surplus -= amount;
        save_totals(&env, &s);
        TokenClient::new(&env, &c.collateral).transfer(
            &env.current_contract_address(),
            &owner,
            &amount,
        );
    }

    // ---- Reads ----

    pub fn trove(env: Env, owner: Address) -> Option<TroveView> {
        let s = totals(&env);
        load_trove(&env, &owner).map(|t| {
            let (pc, pd) = pending(&t, &s);
            TroveView {
                coll: t.coll + pc,
                debt: t.debt + pd,
            }
        })
    }

    /// Collateral ratio of a trove in basis points (11 000 = 110 %).
    pub fn icr(env: Env, owner: Address) -> i128 {
        let c = config(&env);
        let v = Self::trove(env.clone(), owner).expect("no trove");
        icr_bps(v.coll, v.debt, price(&env, &c))
    }

    /// Collateral ratio of the whole system in basis points.
    pub fn tcr(env: Env) -> i128 {
        let c = config(&env);
        let s = totals(&env);
        icr_bps(
            s.active_coll + s.default_coll,
            s.active_debt + s.default_debt,
            price(&env, &c),
        )
    }

    /// Owners sorted from the least to the most collateralized.
    pub fn sorted(env: Env, start: u32, n: u32) -> Vec<Address> {
        let list = sorted::load(&env);
        let mut out = Vec::new(&env);
        for (i, node) in list.iter().enumerate() {
            let i = i as u32;
            if i >= start && i < start + n {
                out.push_back(node.owner);
            }
        }
        out
    }

    pub fn totals(env: Env) -> Totals {
        totals(&env)
    }

    /// Ratio (basis points) of the least collateralized trove, or None if there is no trove.
    /// The stability pool refuses withdrawals while it is under 110 %
    /// (`_requireNoUnderCollateralizedTroves`).
    pub fn lowest_icr(env: Env) -> Option<i128> {
        let first = sorted::load(&env).first()?;
        let c = config(&env);
        let v = Self::trove(env.clone(), first.owner)?;
        Some(icr_bps(v.coll, v.debt, price(&env, &c)))
    }

    pub fn surplus_of(env: Env, owner: Address) -> i128 {
        env.storage()
            .persistent()
            .get(&Key::Surplus(owner))
            .unwrap_or(0)
    }

    pub fn config(env: Env) -> Config {
        config(&env)
    }
}
