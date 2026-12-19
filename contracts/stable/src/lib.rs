#![no_std]
//! `rUSD`: the stablecoin minted against RWA collateral (Liquity v1 `LUSDToken`).
//! SEP-41 token interface. Only the minter (the vault) can mint and burn without allowance.
//! The minter is set once by the deployer right after deployment (the vault address is not
//! known before), then nobody can change it: there is no admin left.
use soroban_sdk::{
    contract, contractevent, contractimpl, contracttype, token::TokenInterface, Address, Env,
    MuxedAddress, String,
};

const DAY_LEDGERS: u32 = 17_280;
const BALANCE_TTL: u32 = 30 * DAY_LEDGERS;

#[contracttype]
enum Key {
    Deployer,
    Minter,
    Balance(Address),
    Allowance(Address, Address),
}

#[contracttype]
#[derive(Clone)]
struct Allowance {
    amount: i128,
    live_until: u32,
}

#[contractevent]
pub struct Transfer {
    #[topic]
    pub from: Address,
    #[topic]
    pub to: Address,
    pub amount: i128,
}

#[contractevent]
pub struct Mint {
    #[topic]
    pub to: Address,
    pub amount: i128,
}

#[contractevent]
pub struct Burn {
    #[topic]
    pub from: Address,
    pub amount: i128,
}

#[contractevent]
pub struct Approve {
    #[topic]
    pub from: Address,
    #[topic]
    pub spender: Address,
    pub amount: i128,
    pub live_until_ledger: u32,
}

#[contract]
pub struct Stable;

fn check_amount(amount: i128) {
    if amount < 0 {
        panic!("negative amount");
    }
}

fn balance_of(env: &Env, id: &Address) -> i128 {
    let key = Key::Balance(id.clone());
    match env.storage().persistent().get::<_, i128>(&key) {
        Some(b) => {
            env.storage()
                .persistent()
                .extend_ttl(&key, BALANCE_TTL / 2, BALANCE_TTL);
            b
        }
        None => 0,
    }
}

fn set_balance(env: &Env, id: &Address, amount: i128) {
    let key = Key::Balance(id.clone());
    env.storage().persistent().set(&key, &amount);
    env.storage()
        .persistent()
        .extend_ttl(&key, BALANCE_TTL / 2, BALANCE_TTL);
}

fn move_funds(env: &Env, from: &Address, to: &Address, amount: i128) {
    check_amount(amount);
    let fb = balance_of(env, from);
    if fb < amount {
        panic!("insufficient balance");
    }
    set_balance(env, from, fb - amount);
    set_balance(env, to, balance_of(env, to) + amount);
}

fn read_allowance(env: &Env, from: &Address, spender: &Address) -> i128 {
    let a: Option<Allowance> = env
        .storage()
        .temporary()
        .get(&Key::Allowance(from.clone(), spender.clone()));
    match a {
        Some(a) if a.live_until >= env.ledger().sequence() => a.amount,
        _ => 0,
    }
}

fn spend_allowance(env: &Env, from: &Address, spender: &Address, amount: i128) {
    let key = Key::Allowance(from.clone(), spender.clone());
    let a: Allowance = env.storage().temporary().get(&key).unwrap_or(Allowance {
        amount: 0,
        live_until: 0,
    });
    if a.live_until < env.ledger().sequence() || a.amount < amount {
        panic!("insufficient allowance");
    }
    env.storage().temporary().set(
        &key,
        &Allowance {
            amount: a.amount - amount,
            live_until: a.live_until,
        },
    );
}

fn burn_balance(env: &Env, from: &Address, amount: i128) {
    check_amount(amount);
    let b = balance_of(env, from);
    if b < amount {
        panic!("insufficient balance");
    }
    set_balance(env, from, b - amount);
    Burn {
        from: from.clone(),
        amount,
    }
    .publish(env);
}

#[contractimpl]
impl Stable {
    pub fn __constructor(env: Env, deployer: Address) {
        env.storage().instance().set(&Key::Deployer, &deployer);
    }

    /// One shot, deployer only: fixes the minter (the vault) forever.
    pub fn init_minter(env: Env, minter: Address) {
        if env.storage().instance().has(&Key::Minter) {
            panic!("minter already set");
        }
        let deployer: Address = env.storage().instance().get(&Key::Deployer).unwrap();
        deployer.require_auth();
        env.storage().instance().set(&Key::Minter, &minter);
        env.storage().instance().remove(&Key::Deployer);
    }

    pub fn minter(env: Env) -> Address {
        env.storage().instance().get(&Key::Minter).unwrap()
    }

    /// Minter only.
    pub fn mint(env: Env, to: Address, amount: i128) {
        Self::minter(env.clone()).require_auth();
        check_amount(amount);
        set_balance(&env, &to, balance_of(&env, &to) + amount);
        Mint { to, amount }.publish(&env);
    }

    /// Minter only: burns from any account without allowance (repayments, stability pool offset).
    pub fn burn_by_minter(env: Env, from: Address, amount: i128) {
        Self::minter(env.clone()).require_auth();
        burn_balance(&env, &from, amount);
    }
}

#[contractimpl]
impl TokenInterface for Stable {
    fn allowance(env: Env, from: Address, spender: Address) -> i128 {
        read_allowance(&env, &from, &spender)
    }

    fn approve(env: Env, from: Address, spender: Address, amount: i128, live_until_ledger: u32) {
        from.require_auth();
        check_amount(amount);
        if amount > 0 && live_until_ledger < env.ledger().sequence() {
            panic!("expired allowance");
        }
        let key = Key::Allowance(from.clone(), spender.clone());
        env.storage().temporary().set(
            &key,
            &Allowance {
                amount,
                live_until: live_until_ledger,
            },
        );
        if amount > 0 {
            let ttl = live_until_ledger - env.ledger().sequence();
            env.storage().temporary().extend_ttl(&key, ttl, ttl);
        }
        Approve {
            from,
            spender,
            amount,
            live_until_ledger,
        }
        .publish(&env);
    }

    fn balance(env: Env, id: Address) -> i128 {
        balance_of(&env, &id)
    }

    fn transfer(env: Env, from: Address, to: MuxedAddress, amount: i128) {
        from.require_auth();
        let to = to.address();
        move_funds(&env, &from, &to, amount);
        Transfer { from, to, amount }.publish(&env);
    }

    fn transfer_from(env: Env, spender: Address, from: Address, to: Address, amount: i128) {
        spender.require_auth();
        spend_allowance(&env, &from, &spender, amount);
        move_funds(&env, &from, &to, amount);
        Transfer { from, to, amount }.publish(&env);
    }

    fn burn(env: Env, from: Address, amount: i128) {
        from.require_auth();
        burn_balance(&env, &from, amount);
    }

    fn burn_from(env: Env, spender: Address, from: Address, amount: i128) {
        spender.require_auth();
        spend_allowance(&env, &from, &spender, amount);
        burn_balance(&env, &from, amount);
    }

    fn decimals(_env: Env) -> u32 {
        7
    }

    fn name(env: Env) -> String {
        String::from_str(&env, "RWA-backed USD")
    }

    fn symbol(env: Env) -> String {
        String::from_str(&env, "rUSD")
    }
}

mod test;
