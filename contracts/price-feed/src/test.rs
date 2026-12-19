#![cfg(test)]
use super::*;
use soroban_sdk::testutils::{Address as _, Ledger};

fn setup(env: &Env) -> (PriceFeedClient<'_>, Address) {
    let admin = Address::generate(env);
    let id = env.register(PriceFeed, (admin.clone(), 14u32));
    (PriceFeedClient::new(env, &id), admin)
}

#[test]
fn given_no_price_when_read_then_none() {
    let env = Env::default();
    let (feed, _) = setup(&env);
    let asset = Asset::Other(Symbol::new(&env, "TBILL"));
    assert_eq!(feed.lastprice(&asset), None);
    assert_eq!(feed.decimals(), 14);
}

#[test]
fn given_admin_when_set_price_then_lastprice_returns_it_with_time() {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_timestamp(1_000);
    let (feed, _) = setup(&env);
    let asset = Asset::Stellar(Address::generate(&env));
    feed.set_price(&asset, &(100 * 10i128.pow(14)));
    let p = feed.lastprice(&asset).unwrap();
    assert_eq!(p.price, 100 * 10i128.pow(14));
    assert_eq!(p.timestamp, 1_000);
}

#[test]
#[should_panic]
fn given_no_admin_auth_when_set_price_then_fails() {
    let env = Env::default();
    let (feed, _) = setup(&env);
    feed.set_price(&Asset::Other(Symbol::new(&env, "TBILL")), &1);
}

// ---- Test plan (recette) lines S08, X26 ----

#[test]
fn s08_only_admin_sets_price() {
    let env = Env::default();
    env.mock_all_auths();
    let (feed, admin) = setup(&env);
    let asset = Asset::Other(Symbol::new(&env, "TBILL"));
    feed.set_price(&asset, &5);
    assert_eq!(env.auths()[0].0, admin);
    assert_eq!(feed.admin(), admin);
    env.set_auths(&[]);
    assert!(feed.try_set_price(&asset, &6).is_err());
    assert_eq!(feed.lastprice(&asset).unwrap().price, 5);
}

#[test]
fn x26_zero_price() {
    let env = Env::default();
    env.mock_all_auths();
    let (feed, _) = setup(&env);
    let asset = Asset::Other(Symbol::new(&env, "TBILL"));
    assert!(feed.try_set_price(&asset, &0).is_err());
    assert!(feed.try_set_price(&asset, &-1).is_err());
    assert_eq!(feed.lastprice(&asset), None);
}
