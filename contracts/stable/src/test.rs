#![cfg(test)]
use super::*;
use soroban_sdk::testutils::{Address as _, Ledger};

struct T<'a> {
    env: Env,
    token: StableClient<'a>,
    minter: Address,
}

fn setup<'a>() -> T<'a> {
    let env = Env::default();
    env.mock_all_auths();
    let deployer = Address::generate(&env);
    let minter = Address::generate(&env);
    let id = env.register(Stable, (deployer,));
    let token = StableClient::new(&env, &id);
    token.init_minter(&minter);
    T { env, token, minter }
}

#[test]
fn given_minter_when_mint_then_balance_grows() {
    let t = setup();
    let a = Address::generate(&t.env);
    t.token.mint(&a, &7_000);
    assert_eq!(t.token.balance(&a), 7_000);
    assert_eq!(t.token.minter(), t.minter);
    assert_eq!(t.token.symbol(), String::from_str(&t.env, "rUSD"));
    assert_eq!(t.token.decimals(), 7);
}

#[test]
#[should_panic(expected = "minter already set")]
fn given_minter_set_when_set_again_then_fails() {
    let t = setup();
    t.token.init_minter(&Address::generate(&t.env));
}

#[test]
fn given_balance_when_transfer_then_moves() {
    let t = setup();
    let (a, b) = (Address::generate(&t.env), Address::generate(&t.env));
    t.token.mint(&a, &100);
    t.token.transfer(&a, &b, &40);
    assert_eq!((t.token.balance(&a), t.token.balance(&b)), (60, 40));
}

#[test]
#[should_panic(expected = "insufficient balance")]
fn given_small_balance_when_transfer_more_then_fails() {
    let t = setup();
    let (a, b) = (Address::generate(&t.env), Address::generate(&t.env));
    t.token.mint(&a, &10);
    t.token.transfer(&a, &b, &11);
}

#[test]
fn given_allowance_when_transfer_from_then_allowance_spent() {
    let t = setup();
    let (a, s, b) = (
        Address::generate(&t.env),
        Address::generate(&t.env),
        Address::generate(&t.env),
    );
    t.token.mint(&a, &100);
    t.token.approve(&a, &s, &50, &1_000);
    t.token.transfer_from(&s, &a, &b, &30);
    assert_eq!(t.token.allowance(&a, &s), 20);
    assert_eq!(t.token.balance(&b), 30);
}

#[test]
fn given_minter_when_burn_by_minter_then_burns_without_allowance() {
    let t = setup();
    let a = Address::generate(&t.env);
    t.token.mint(&a, &100);
    t.token.burn_by_minter(&a, &100);
    assert_eq!(t.token.balance(&a), 0);
}

// ---- Test plan (recette) lines S04, S05, S09, X25 ----

#[test]
fn s04_only_vault_mints() {
    let t = setup();
    let a = Address::generate(&t.env);
    t.token.mint(&a, &10);
    assert_eq!(t.env.auths()[0].0, t.minter);
    t.env.set_auths(&[]);
    assert!(t.token.try_mint(&a, &1).is_err());
    assert!(t.token.try_burn_by_minter(&a, &1).is_err());
    assert_eq!(t.token.balance(&a), 10);
}

#[test]
fn s05_token_auth() {
    let t = setup();
    let (a, s, b) = (
        Address::generate(&t.env),
        Address::generate(&t.env),
        Address::generate(&t.env),
    );
    t.token.mint(&a, &100);
    t.token.approve(&a, &s, &50, &1_000);
    t.env.set_auths(&[]);
    assert!(t.token.try_transfer(&a, &b, &1).is_err());
    assert!(t.token.try_burn(&a, &1).is_err());
    assert!(t.token.try_approve(&a, &b, &1, &1_000).is_err());
    assert!(t.token.try_transfer_from(&s, &a, &b, &1).is_err());
    assert!(t.token.try_burn_from(&s, &a, &1).is_err());
    t.env.mock_all_auths();
    t.token.transfer_from(&s, &a, &b, &1);
    assert_eq!(t.env.auths()[0].0, s);
    t.token.burn(&a, &1);
    assert_eq!(t.env.auths()[0].0, a);
    assert_eq!(t.token.balance(&a), 98);
}

#[test]
fn s09_init_minter_once_then_no_admin() {
    let env = Env::default();
    let deployer = Address::generate(&env);
    let id = env.register(Stable, (deployer.clone(),));
    let token = StableClient::new(&env, &id);
    let minter = Address::generate(&env);
    assert!(token.try_init_minter(&minter).is_err()); // deployer did not sign
    env.mock_all_auths();
    token.init_minter(&minter);
    assert_eq!(env.auths()[0].0, deployer);
    assert!(token.try_init_minter(&deployer).is_err());
    assert_eq!(token.minter(), minter);
}

#[test]
fn x25_token_errors() {
    let t = setup();
    let (a, s, b) = (
        Address::generate(&t.env),
        Address::generate(&t.env),
        Address::generate(&t.env),
    );
    t.token.mint(&a, &100);
    assert!(t.token.try_transfer(&a, &b, &101).is_err());
    assert!(t.token.try_transfer(&a, &b, &-1).is_err());
    assert!(t.token.try_mint(&a, &-1).is_err());
    assert!(t.token.try_burn(&a, &101).is_err());
    assert!(t.token.try_transfer_from(&s, &a, &b, &1).is_err()); // no allowance
    t.token.approve(&a, &s, &10, &100);
    assert!(t.token.try_transfer_from(&s, &a, &b, &11).is_err()); // over allowance
    t.env.ledger().set_sequence_number(101);
    assert_eq!(t.token.allowance(&a, &s), 0); // expired
    assert!(t.token.try_transfer_from(&s, &a, &b, &1).is_err());
    assert!(t.token.try_approve(&a, &s, &10, &50).is_err()); // expiry in the past
    t.token.approve(&a, &s, &0, &0); // revoking is always allowed
    assert_eq!(t.token.balance(&a), 100);
    assert_eq!(t.token.name(), String::from_str(&t.env, "RWA-backed USD"));
}
