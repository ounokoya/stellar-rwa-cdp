#![no_std]
//! Demo price feed exposing the read interface of the Reflector oracle
//! (`reflector-network/reflector-contract`, MIT): `lastprice(Asset) -> Option<PriceData>` and
//! `decimals()`. An admin pushes prices so the demo can move the RWA price on demand; in
//! production the vault would point to the real Reflector contract instead (ADR-0007).
use soroban_sdk::{contract, contractevent, contractimpl, contracttype, Address, Env, Symbol};

/// Same shape as Reflector's `Asset`.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Asset {
    Stellar(Address),
    Other(Symbol),
}

/// Same shape as Reflector's `PriceData`.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PriceData {
    pub price: i128,
    pub timestamp: u64,
}

#[contracttype]
enum Key {
    Admin,
    Decimals,
    Price(Asset),
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PriceSet {
    #[topic]
    pub asset: Asset,
    pub price: i128,
    pub timestamp: u64,
}

#[contract]
pub struct PriceFeed;

#[contractimpl]
impl PriceFeed {
    pub fn __constructor(env: Env, admin: Address, decimals: u32) {
        env.storage().instance().set(&Key::Admin, &admin);
        env.storage().instance().set(&Key::Decimals, &decimals);
    }

    /// Admin only: records `price` for `asset` at the current ledger time.
    pub fn set_price(env: Env, asset: Asset, price: i128) {
        let admin: Address = env.storage().instance().get(&Key::Admin).unwrap();
        admin.require_auth();
        if price <= 0 {
            panic!("price must be positive");
        }
        let data = PriceData {
            price,
            timestamp: env.ledger().timestamp(),
        };
        env.storage()
            .persistent()
            .set(&Key::Price(asset.clone()), &data);
        PriceSet {
            asset,
            price,
            timestamp: data.timestamp,
        }
        .publish(&env);
    }

    pub fn lastprice(env: Env, asset: Asset) -> Option<PriceData> {
        env.storage().persistent().get(&Key::Price(asset))
    }

    pub fn decimals(env: Env) -> u32 {
        env.storage().instance().get(&Key::Decimals).unwrap()
    }

    pub fn admin(env: Env) -> Address {
        env.storage().instance().get(&Key::Admin).unwrap()
    }
}

mod test;
