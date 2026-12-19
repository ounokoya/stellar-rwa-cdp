#![cfg(test)]
//! Stability pool tests, named after the test plan (recette) lines T20-T26, X22-X24, S06, S07, S09.
//! The vault is replaced by a mock that only answers `lowest_icr`.
use super::*;
use soroban_sdk::{
    contract, contractimpl,
    testutils::Address as _,
    token::{StellarAssetClient, TokenClient},
};

const U: i128 = 10_000_000; // 7 decimals

#[contract]
pub struct MockVault;

#[contractimpl]
impl MockVault {
    pub fn set_lowest_icr(env: Env, icr: Option<i128>) {
        env.storage().instance().set(&0u32, &icr);
    }
    pub fn lowest_icr(env: Env) -> Option<i128> {
        env.storage().instance().get(&0u32).unwrap_or(None)
    }
}

struct T<'a> {
    env: Env,
    pool: StabilityPoolClient<'a>,
    stable: StellarAssetClient<'a>,
    coll: StellarAssetClient<'a>,
    vault: MockVaultClient<'a>,
    deployer: Address,
    id: Address,
}

fn setup<'a>() -> T<'a> {
    let env = Env::default();
    env.mock_all_auths();
    let deployer = Address::generate(&env);
    let stable = env
        .register_stellar_asset_contract_v2(deployer.clone())
        .address();
    let coll = env
        .register_stellar_asset_contract_v2(deployer.clone())
        .address();
    let id = env.register(
        StabilityPool,
        (deployer.clone(), stable.clone(), coll.clone()),
    );
    let vault_id = env.register(MockVault, ());
    let pool = StabilityPoolClient::new(&env, &id);
    pool.init_vault(&vault_id);
    T {
        stable: StellarAssetClient::new(&env, &stable),
        coll: StellarAssetClient::new(&env, &coll),
        vault: MockVaultClient::new(&env, &vault_id),
        env,
        pool,
        deployer,
        id,
    }
}

fn depositor(t: &T, amount: i128) -> Address {
    let a = Address::generate(&t.env);
    t.stable.mint(&a, &amount);
    t.pool.deposit(&a, &amount);
    a
}

/// The vault sends the collateral, then calls offset (the burn is the vault's job).
fn offset(t: &T, debt: i128, coll: i128) {
    t.coll.mint(&t.id, &coll);
    t.pool.offset(&debt, &coll);
}

fn rusd(t: &T, a: &Address) -> i128 {
    TokenClient::new(&t.env, &t.stable.address).balance(a)
}

fn tbill(t: &T, a: &Address) -> i128 {
    TokenClient::new(&t.env, &t.coll.address).balance(a)
}

#[test]
fn t20_sp_deposit() {
    let t = setup();
    let a = depositor(&t, 5_000 * U);
    assert_eq!(rusd(&t, &a), 0);
    assert_eq!(rusd(&t, &t.id), 5_000 * U);
    assert_eq!(t.pool.total(), 5_000 * U);
    assert_eq!(t.pool.deposit_of(&a), 5_000 * U);
}

#[test]
fn t21_sp_topup_pays_gains() {
    let t = setup();
    let a = depositor(&t, 5_000 * U);
    let _b = depositor(&t, 5_000 * U);
    offset(&t, 2_000 * U, 20 * U);
    t.stable.mint(&a, &(1_000 * U));
    t.pool.deposit(&a, &(1_000 * U));
    assert_eq!(tbill(&t, &a), 10 * U);
    assert_eq!(t.pool.gains_of(&a), 0);
    assert_eq!(t.pool.deposit_of(&a), 5_000 * U);
}

#[test]
fn t22_sp_offset_pro_rata() {
    let t = setup();
    let a = depositor(&t, 5_000 * U);
    let b = depositor(&t, 3_000 * U);
    offset(&t, 4_000 * U, 50 * U);
    assert_eq!(t.pool.total(), 4_000 * U);
    assert_eq!(t.pool.deposit_of(&a), 2_500 * U);
    assert_eq!(t.pool.deposit_of(&b), 1_500 * U);
    assert_eq!(t.pool.gains_of(&a), 3_125 * U / 100); // 31.25
    assert_eq!(t.pool.gains_of(&b), 1_875 * U / 100); // 18.75
}

#[test]
fn t23_sp_offset_empties_pool() {
    let t = setup();
    let a = depositor(&t, 5_000 * U);
    let b = depositor(&t, 3_000 * U);
    offset(&t, 4_000 * U, 50 * U);
    offset(&t, 4_000 * U, 10 * U);
    assert_eq!(t.pool.total(), 0);
    assert_eq!(t.pool.deposit_of(&a), 0);
    assert_eq!(t.pool.gains_of(&a), 3_750 * U / 100); // 31.25 + 6.25
    assert_eq!(t.pool.gains_of(&b), 2_250 * U / 100); // 18.75 + 3.75
}

#[test]
fn t24_sp_claim_gains() {
    let t = setup();
    let a = depositor(&t, 5_000 * U);
    let _b = depositor(&t, 5_000 * U);
    offset(&t, 2_000 * U, 20 * U);
    t.pool.claim_gains(&a);
    assert_eq!(tbill(&t, &a), 10 * U);
    assert_eq!(t.pool.gains_of(&a), 0);
    assert_eq!(t.pool.deposit_of(&a), 4_000 * U);
    // Claiming again pays nothing more.
    t.pool.claim_gains(&a);
    assert_eq!(tbill(&t, &a), 10 * U);
}

#[test]
fn t25_sp_withdraw_all() {
    let t = setup();
    let a = depositor(&t, 1_000 * U);
    let _b = depositor(&t, 1_000 * U);
    offset(&t, 1_000 * U, 10 * U);
    t.vault.set_lowest_icr(&Some(15_000));
    t.pool.withdraw(&a, &(1_000 * U)); // more than left: capped
    assert_eq!(rusd(&t, &a), 500 * U);
    assert_eq!(tbill(&t, &a), 5 * U);
    assert_eq!(t.pool.deposit_of(&a), 0);
    assert_eq!(t.pool.total(), 500 * U);
}

#[test]
fn t26_sp_new_epoch_clean() {
    let t = setup();
    let _a = depositor(&t, 1_000 * U);
    offset(&t, 1_000 * U, 10 * U);
    let c = depositor(&t, 1_000 * U);
    assert_eq!(t.pool.deposit_of(&c), 1_000 * U);
    assert_eq!(t.pool.gains_of(&c), 0);
    offset(&t, 500 * U, 4 * U);
    assert_eq!(t.pool.gains_of(&c), 4 * U);
}

#[test]
fn x_sp_withdraw_with_liquidable_trove_fails() {
    let t = setup();
    let a = depositor(&t, 1_000 * U);
    t.vault.set_lowest_icr(&Some(10_999));
    assert!(t.pool.try_withdraw(&a, &U).is_err());
    assert_eq!(t.pool.deposit_of(&a), 1_000 * U);
    // Depositing and claiming stay allowed.
    t.stable.mint(&a, &U);
    t.pool.deposit(&a, &U);
    t.pool.claim_gains(&a);
    // At exactly 110 % (or with no trove) the withdrawal goes through.
    t.vault.set_lowest_icr(&Some(11_000));
    t.pool.withdraw(&a, &U);
    t.vault.set_lowest_icr(&None);
    t.pool.withdraw(&a, &U);
    assert_eq!(t.pool.deposit_of(&a), 999 * U);
}

#[test]
fn x23_offset_more_than_pool() {
    let t = setup();
    depositor(&t, 100 * U);
    t.coll.mint(&t.id, &U);
    assert!(t.pool.try_offset(&(101 * U), &U).is_err());
    assert!(t.pool.try_offset(&0, &U).is_err());
    assert_eq!(t.pool.total(), 100 * U);
}

#[test]
fn x24_sp_without_deposit() {
    let t = setup();
    let a = Address::generate(&t.env);
    assert!(t.pool.try_withdraw(&a, &U).is_err());
    assert!(t.pool.try_claim_gains(&a).is_err());
    assert!(t.pool.try_deposit(&a, &0).is_err());
    assert!(t.pool.try_withdraw(&depositor(&t, U), &-1).is_err());
}

#[test]
fn s06_sp_owner_only() {
    let t = setup();
    let a = depositor(&t, 100 * U);
    assert_eq!(t.env.auths()[0].0, a);
    t.vault.set_lowest_icr(&None);
    t.env.set_auths(&[]);
    assert!(t.pool.try_deposit(&a, &U).is_err());
    assert!(t.pool.try_withdraw(&a, &U).is_err());
    assert!(t.pool.try_claim_gains(&a).is_err());
    t.env.mock_all_auths();
    t.pool.withdraw(&a, &U);
    assert_eq!(t.env.auths()[0].0, a);
}

#[test]
fn s07_only_vault_offsets() {
    let t = setup();
    depositor(&t, 100 * U);
    t.coll.mint(&t.id, &U);
    t.env.set_auths(&[]);
    assert!(t.pool.try_offset(&U, &U).is_err());
    t.env.mock_all_auths();
    t.pool.offset(&U, &U);
    assert_eq!(t.env.auths()[0].0, t.pool.vault());
}

#[test]
fn s09_init_once_then_no_admin() {
    let t = setup();
    assert!(t.pool.try_init_vault(&Address::generate(&t.env)).is_err());
    // A fresh pool: the deployer must sign the one-shot call.
    let id = t.env.register(
        StabilityPool,
        (
            t.deployer.clone(),
            t.stable.address.clone(),
            t.coll.address.clone(),
        ),
    );
    let p = StabilityPoolClient::new(&t.env, &id);
    t.env.set_auths(&[]);
    assert!(p.try_init_vault(&t.vault.address).is_err());
    t.env.mock_all_auths();
    p.init_vault(&t.vault.address);
    assert_eq!(t.env.auths()[0].0, t.deployer);
}
