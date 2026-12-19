#![no_std]
//! Stability pool (Liquity v1 `StabilityPool`): rUSD depositors absorb the debt of liquidated
//! troves and receive their collateral at a discount.
//!
//! Accounting follows Liquity's product/sum scheme: `P` tracks how much of each initial deposit
//! is left after offsets, `S` (one per epoch) accumulates collateral gains per unit of deposit,
//! and a new epoch starts when an offset empties the pool. Liquity's `scale` factor is left out
//! (the demo stays far from the precision limit).
use soroban_sdk::{
    contract, contractclient, contractevent, contractimpl, contracttype, token::TokenClient,
    Address, Env,
};

/// `MCR` of the vault, in basis points.
const MCR_BPS: i128 = 11_000;

#[allow(dead_code)]
#[contractclient(name = "VaultClient")]
pub trait VaultI {
    fn lowest_icr(env: Env) -> Option<i128>;
}

/// Precision of `P` and `S` (Liquity `DECIMAL_PRECISION`).
const ONE: i128 = 1_000_000_000_000_000_000;
const DAY_LEDGERS: u32 = 17_280;
const TTL: u32 = 30 * DAY_LEDGERS;

#[contracttype]
enum Key {
    Deployer,
    Vault,
    Stable,
    Collateral,
    Total,
    P,
    Epoch,
    S(u32),
    Deposit(Address),
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Deposit {
    pub initial: i128,
    pub p: i128,
    pub s: i128,
    pub epoch: u32,
}

#[contractevent]
pub struct SpDeposit {
    #[topic]
    pub owner: Address,
    pub amount: i128,
}

#[contractevent]
pub struct SpWithdraw {
    #[topic]
    pub owner: Address,
    pub amount: i128,
}

#[contractevent]
pub struct SpGains {
    #[topic]
    pub owner: Address,
    pub amount: i128,
}

#[contractevent]
pub struct Offset {
    pub debt: i128,
    pub coll: i128,
}

#[contract]
pub struct StabilityPool;

fn get<V: soroban_sdk::TryFromVal<Env, soroban_sdk::Val>>(env: &Env, k: &Key) -> V {
    env.storage().instance().get(k).unwrap()
}

fn total(env: &Env) -> i128 {
    env.storage().instance().get(&Key::Total).unwrap_or(0)
}

fn p(env: &Env) -> i128 {
    env.storage().instance().get(&Key::P).unwrap_or(ONE)
}

fn epoch(env: &Env) -> u32 {
    env.storage().instance().get(&Key::Epoch).unwrap_or(0)
}

fn s_of(env: &Env, e: u32) -> i128 {
    env.storage().persistent().get(&Key::S(e)).unwrap_or(0)
}

fn read_deposit(env: &Env, owner: &Address) -> Option<Deposit> {
    let k = Key::Deposit(owner.clone());
    let d: Option<Deposit> = env.storage().persistent().get(&k);
    if d.is_some() {
        env.storage().persistent().extend_ttl(&k, TTL / 2, TTL);
    }
    d
}

fn compounded(env: &Env, d: &Deposit) -> i128 {
    if d.epoch < epoch(env) {
        return 0;
    }
    d.initial * p(env) / d.p
}

fn gain(env: &Env, d: &Deposit) -> i128 {
    d.initial * (s_of(env, d.epoch) - d.s) / d.p
}

fn bump(env: &Env) {
    env.storage().instance().extend_ttl(TTL / 2, TTL);
}

impl StabilityPool {
    /// Pays pending collateral gains, then stores `new_amount` as a fresh deposit.
    fn settle(env: &Env, owner: &Address, new_amount: i128) {
        if let Some(d) = read_deposit(env, owner) {
            let g = gain(env, &d);
            if g > 0 {
                let coll = TokenClient::new(env, &get::<Address>(env, &Key::Collateral));
                let me = env.current_contract_address();
                let g = g.min(coll.balance(&me));
                coll.transfer(&me, owner, &g);
                SpGains {
                    owner: owner.clone(),
                    amount: g,
                }
                .publish(env);
            }
        }
        let k = Key::Deposit(owner.clone());
        if new_amount == 0 {
            env.storage().persistent().remove(&k);
        } else {
            let e = epoch(env);
            let d = Deposit {
                initial: new_amount,
                p: p(env),
                s: s_of(env, e),
                epoch: e,
            };
            env.storage().persistent().set(&k, &d);
            env.storage().persistent().extend_ttl(&k, TTL / 2, TTL);
        }
    }
}

#[contractimpl]
impl StabilityPool {
    pub fn __constructor(env: Env, deployer: Address, stable: Address, collateral: Address) {
        env.storage().instance().set(&Key::Deployer, &deployer);
        env.storage().instance().set(&Key::Stable, &stable);
        env.storage().instance().set(&Key::Collateral, &collateral);
    }

    /// One shot, deployer only: fixes the vault forever.
    pub fn init_vault(env: Env, vault: Address) {
        if env.storage().instance().has(&Key::Vault) {
            panic!("vault already set");
        }
        get::<Address>(&env, &Key::Deployer).require_auth();
        env.storage().instance().set(&Key::Vault, &vault);
        env.storage().instance().remove(&Key::Deployer);
    }

    /// `provideToSP`
    pub fn deposit(env: Env, owner: Address, amount: i128) {
        owner.require_auth();
        if amount <= 0 {
            panic!("amount must be positive");
        }
        bump(&env);
        let current = read_deposit(&env, &owner)
            .map(|d| compounded(&env, &d))
            .unwrap_or(0);
        let stable = TokenClient::new(&env, &get::<Address>(&env, &Key::Stable));
        stable.transfer(&owner, env.current_contract_address(), &amount);
        Self::settle(&env, &owner, current + amount);
        env.storage()
            .instance()
            .set(&Key::Total, &(total(&env) + amount));
        SpDeposit { owner, amount }.publish(&env);
    }

    /// `withdrawFromSP`: withdraws up to `amount` of the compounded deposit and pays gains.
    pub fn withdraw(env: Env, owner: Address, amount: i128) {
        owner.require_auth();
        if amount < 0 {
            panic!("negative amount");
        }
        bump(&env);
        let d = read_deposit(&env, &owner).expect("no deposit");
        let current = compounded(&env, &d);
        let out = amount.min(current);
        if out > 0 {
            // Liquity `_requireNoUnderCollateralizedTroves`: no leaving before a liquidation.
            let vault = VaultClient::new(&env, &get::<Address>(&env, &Key::Vault));
            if vault.lowest_icr().is_some_and(|icr| icr < MCR_BPS) {
                panic!("undercollateralized trove");
            }
        }
        Self::settle(&env, &owner, current - out);
        if out > 0 {
            let stable = TokenClient::new(&env, &get::<Address>(&env, &Key::Stable));
            stable.transfer(&env.current_contract_address(), &owner, &out);
            env.storage()
                .instance()
                .set(&Key::Total, &(total(&env) - out).max(0));
        }
        SpWithdraw { owner, amount: out }.publish(&env);
    }

    /// Sends pending collateral gains, keeps the deposit.
    pub fn claim_gains(env: Env, owner: Address) {
        owner.require_auth();
        bump(&env);
        let d = read_deposit(&env, &owner).expect("no deposit");
        let current = compounded(&env, &d);
        Self::settle(&env, &owner, current);
    }

    /// Vault only (`offset`): the vault has already burned `debt` rUSD held by the pool and sent
    /// `coll` collateral to it; this updates P and S. `debt` must not exceed the pool total.
    pub fn offset(env: Env, debt: i128, coll: i128) {
        get::<Address>(&env, &Key::Vault).require_auth();
        bump(&env);
        let t = total(&env);
        if debt <= 0 || debt > t {
            panic!("invalid offset");
        }
        let e = epoch(&env);
        let p0 = p(&env);
        let s = s_of(&env, e) + coll * p0 / t;
        env.storage().persistent().set(&Key::S(e), &s);
        env.storage()
            .persistent()
            .extend_ttl(&Key::S(e), TTL / 2, TTL);
        if debt == t {
            env.storage().instance().set(&Key::Epoch, &(e + 1));
            env.storage().instance().set(&Key::P, &ONE);
        } else {
            env.storage()
                .instance()
                .set(&Key::P, &(p0 * (t - debt) / t));
        }
        env.storage().instance().set(&Key::Total, &(t - debt));
        Offset { debt, coll }.publish(&env);
    }

    pub fn total(env: Env) -> i128 {
        total(&env)
    }

    pub fn deposit_of(env: Env, owner: Address) -> i128 {
        read_deposit(&env, &owner)
            .map(|d| compounded(&env, &d))
            .unwrap_or(0)
    }

    pub fn gains_of(env: Env, owner: Address) -> i128 {
        read_deposit(&env, &owner)
            .map(|d| gain(&env, &d))
            .unwrap_or(0)
    }

    pub fn vault(env: Env) -> Address {
        get(&env, &Key::Vault)
    }
}

mod test;
