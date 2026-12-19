#![cfg(test)]
//! Vault tests, named after the test plan (recette) lines: transitions T01-T17, errors X01-X27,
//! security S01-S20, random sequences P1-P2. They run the four real contracts together.
//!
//! After every successful action a test calls `check_invariants` (I1-I4); every refused action
//! goes through `refused`, which also checks that nothing changed.
extern crate std;
use super::*;
use core::cell::RefCell;
use soroban_sdk::{
    testutils::{Address as _, Events, Ledger},
    token::{StellarAssetClient, TokenClient},
};
use std::vec::Vec as StdVec;

const U: i128 = UNIT;

struct T<'a> {
    env: Env,
    vault: VaultClient<'a>,
    vault_id: Address,
    deployer: Address,
    feed: price_feed::PriceFeedClient<'a>,
    feed_decimals: u32,
    rusd: TokenClient<'a>,
    tbill: TokenClient<'a>,
    tbill_admin: StellarAssetClient<'a>,
    pool: stability_pool::StabilityPoolClient<'a>,
    pool_id: Address,
    treasury: Address,
    actors: RefCell<StdVec<Address>>,
}

fn setup<'a>() -> T<'a> {
    setup_with(14)
}

fn setup_with<'a>(feed_decimals: u32) -> T<'a> {
    let env = Env::default();
    env.mock_all_auths();
    env.cost_estimate().budget().reset_unlimited();
    env.ledger().set_timestamp(1_000_000);
    let deployer = Address::generate(&env);
    let treasury = Address::generate(&env);
    let tbill = env
        .register_stellar_asset_contract_v2(deployer.clone())
        .address();
    let feed_id = env.register(price_feed::PriceFeed, (deployer.clone(), feed_decimals));
    let rusd_id = env.register(stable::Stable, (deployer.clone(),));
    let pool_id = env.register(
        stability_pool::StabilityPool,
        (deployer.clone(), rusd_id.clone(), tbill.clone()),
    );
    let vault_id = env.register(
        Vault,
        (
            deployer.clone(),
            tbill.clone(),
            rusd_id.clone(),
            feed_id.clone(),
            treasury.clone(),
        ),
    );
    stable::StableClient::new(&env, &rusd_id).init_minter(&vault_id);
    let pool = stability_pool::StabilityPoolClient::new(&env, &pool_id);
    pool.init_vault(&vault_id);
    let vault = VaultClient::new(&env, &vault_id);
    vault.init_pool(&pool_id);
    let t = T {
        feed: price_feed::PriceFeedClient::new(&env, &feed_id),
        feed_decimals,
        rusd: TokenClient::new(&env, &rusd_id),
        tbill: TokenClient::new(&env, &tbill),
        tbill_admin: StellarAssetClient::new(&env, &tbill),
        vault,
        vault_id,
        deployer,
        pool,
        pool_id,
        treasury,
        actors: RefCell::new(StdVec::new()),
        env,
    };
    set_price(&t, 100);
    t
}

/// Price in whole dollars, written with the feed's own number of decimals.
fn set_price(t: &T, dollars: i128) {
    let p = dollars * 10i128.pow(t.feed_decimals);
    t.feed
        .set_price(&price_feed::Asset::Stellar(t.tbill.address.clone()), &p);
}

fn actor(t: &T) -> Address {
    let a = Address::generate(&t.env);
    t.actors.borrow_mut().push(a.clone());
    a
}

/// A new account holding `tbill` TBILL.
fn borrower(t: &T, tbill: i128) -> Address {
    let a = actor(t);
    if tbill > 0 {
        t.tbill_admin.mint(&a, &(tbill * U));
    }
    a
}

/// A new account with a trove of `coll` TBILL and `amount` rUSD borrowed.
fn open(t: &T, coll: i128, amount: i128) -> Address {
    let a = borrower(t, coll);
    t.vault.open_trove(&a, &(coll * U), &(amount * U));
    check_invariants(t);
    a
}

fn vault_emitted(t: &T) -> bool {
    !t.env
        .events()
        .all()
        .filter_by_contract(&t.vault_id)
        .events()
        .is_empty()
}

fn sorted_nodes(t: &T) -> StdVec<sorted::Node> {
    t.env
        .as_contract(&t.vault_id, || sorted::load(&t.env))
        .iter()
        .collect()
}

fn system_addresses(t: &T) -> StdVec<Address> {
    let mut v = t.actors.borrow().clone();
    v.extend([
        t.vault_id.clone(),
        t.pool_id.clone(),
        t.treasury.clone(),
        t.deployer.clone(),
    ]);
    v
}

/// I1 (rUSD supply = debts), I2 (vault TBILL), I3 (pool TBILL covers gains), I4 (sorted list).
fn check_invariants(t: &T) {
    let s = t.vault.totals();
    let supply: i128 = system_addresses(t).iter().map(|a| t.rusd.balance(a)).sum();
    assert_eq!(s.active_debt + s.default_debt, supply, "I1");
    assert_eq!(
        t.tbill.balance(&t.vault_id),
        s.active_coll + s.default_coll + s.surplus,
        "I2"
    );
    let gains: i128 = t.actors.borrow().iter().map(|a| t.pool.gains_of(a)).sum();
    assert!(t.tbill.balance(&t.pool_id) >= gains, "I3");
    let nodes = sorted_nodes(t);
    let mut prev = 0i128;
    for n in &nodes {
        assert!(n.nicr >= prev, "I4 order");
        assert!(t.vault.trove(&n.owner).is_some(), "I4 open");
        prev = n.nicr;
    }
    let open = t
        .actors
        .borrow()
        .iter()
        .filter(|a| t.vault.trove(a).is_some())
        .count();
    assert_eq!(open, nodes.len(), "I4 count");
}

#[derive(Debug, PartialEq)]
struct Snap {
    totals: Totals,
    sorted: StdVec<sorted::Node>,
    rows: StdVec<(i128, i128, Option<TroveView>, i128, i128, i128)>,
    pool_total: i128,
}

fn snap(t: &T) -> Snap {
    Snap {
        totals: t.vault.totals(),
        sorted: sorted_nodes(t),
        rows: system_addresses(t)
            .iter()
            .map(|a| {
                (
                    t.tbill.balance(a),
                    t.rusd.balance(a),
                    t.vault.trove(a),
                    t.pool.deposit_of(a),
                    t.pool.gains_of(a),
                    t.vault.surplus_of(a),
                )
            })
            .collect(),
        pool_total: t.pool.total(),
    }
}

/// The call must fail and leave everything as it was.
fn refused(t: &T, call: impl FnOnce() -> bool) {
    let before = snap(t);
    assert!(call(), "the call should have failed");
    assert_eq!(before, snap(t), "a refused call changed the state");
}

// ======================= T · transitions of a trove =======================

#[test]
fn t01_open_trove() {
    let t = setup();
    let b = borrower(&t, 100);
    t.vault.open_trove(&b, &(100 * U), &(7_000 * U));
    assert!(vault_emitted(&t));
    assert_eq!(
        t.vault.trove(&b).unwrap(),
        TroveView {
            coll: 100 * U,
            debt: 7_235 * U
        }
    );
    assert_eq!(t.vault.icr(&b), 13_821);
    assert_eq!(t.tbill.balance(&b), 0);
    assert_eq!(t.rusd.balance(&b), 7_000 * U);
    assert_eq!(t.rusd.balance(&t.treasury), 35 * U);
    assert_eq!(t.rusd.balance(&t.vault_id), 200 * U);
    assert_eq!(
        t.vault.sorted(&0, &10),
        soroban_sdk::vec![&t.env, b.clone()]
    );
    assert_eq!(t.vault.tcr(), 13_821);
    check_invariants(&t);
}

#[test]
fn t02_add_coll() {
    let t = setup();
    let b = open(&t, 100, 7_000);
    let nicr0 = sorted_nodes(&t)[0].nicr;
    t.tbill_admin.mint(&b, &(10 * U));
    t.vault.add_coll(&b, &(10 * U));
    assert!(vault_emitted(&t));
    assert_eq!(t.vault.trove(&b).unwrap().coll, 110 * U);
    assert_eq!(t.vault.icr(&b), 15_203);
    assert!(sorted_nodes(&t)[0].nicr > nicr0);
    check_invariants(&t);
}

#[test]
fn t03_withdraw_coll() {
    let t = setup();
    let b = open(&t, 100, 7_000);
    t.vault.withdraw_coll(&b, &(10 * U));
    assert_eq!(t.vault.trove(&b).unwrap().coll, 90 * U);
    assert_eq!(t.tbill.balance(&b), 10 * U);
    assert_eq!(t.vault.icr(&b), 12_439);
    check_invariants(&t);
}

#[test]
fn t04_borrow() {
    let t = setup();
    let b = open(&t, 100, 3_000);
    t.vault.borrow(&b, &(1_000 * U));
    assert_eq!(t.vault.trove(&b).unwrap().debt, (3_215 + 1_005) * U);
    assert_eq!(t.rusd.balance(&b), 4_000 * U);
    assert_eq!(t.rusd.balance(&t.treasury), 20 * U);
    check_invariants(&t);
}

#[test]
fn t05_repay() {
    let t = setup();
    let b = open(&t, 100, 3_000);
    t.vault.repay(&b, &(500 * U));
    assert_eq!(t.vault.trove(&b).unwrap().debt, 2_715 * U);
    assert_eq!(t.rusd.balance(&b), 2_500 * U);
    check_invariants(&t);
}

#[test]
fn t06_close_trove() {
    let t = setup();
    let b1 = open(&t, 100, 3_000);
    let b2 = open(&t, 100, 3_000);
    // B1 must hand back debt - 200 = 3 015; it holds 3 000, B2 sends 15.
    t.rusd.transfer(&b2, &b1, &(15 * U));
    t.vault.close_trove(&b1);
    assert!(vault_emitted(&t));
    assert!(t.vault.trove(&b1).is_none());
    assert_eq!(t.tbill.balance(&b1), 100 * U);
    assert_eq!(t.rusd.balance(&b1), 0);
    assert_eq!(t.rusd.balance(&t.vault_id), 200 * U); // only B2's reserve left
    assert_eq!(
        t.vault.sorted(&0, &10),
        soroban_sdk::vec![&t.env, b2.clone()]
    );
    check_invariants(&t);
}

#[test]
fn t07_price_drop_makes_liquidable() {
    let t = setup();
    let b = open(&t, 100, 7_000);
    let before = snap(&t);
    set_price(&t, 79);
    assert_eq!(t.vault.icr(&b), 10_919);
    assert_eq!(before, snap(&t)); // no balance or trove moved
    assert_eq!(t.vault.lowest_icr(), Some(10_919));
}

#[test]
fn t08_redistribution_can_make_liquidable() {
    let t = setup();
    let b1 = open(&t, 100, 7_000); // debt 7 235
    let b2 = open(&t, 100, 6_935); // debt 7 169.675
    let _b3 = open(&t, 300, 2_000);
    set_price(&t, 79);
    assert!(t.vault.icr(&b2) >= MCR_BPS); // 110.18 %
    t.vault.liquidate(&actor(&t), &b1); // empty pool: all redistributed, 1/4 to B2
    assert!(t.vault.icr(&b2) < MCR_BPS); // 109.88 %
    check_invariants(&t);
}

#[test]
fn t09_price_up_heals() {
    let t = setup();
    let b = open(&t, 100, 7_000);
    set_price(&t, 79);
    assert!(t.vault.icr(&b) < MCR_BPS);
    set_price(&t, 100);
    assert_eq!(t.vault.icr(&b), 13_821);
}

#[test]
fn t10_liquidate_pool_covers_all() {
    let t = setup();
    let b1 = open(&t, 100, 7_000);
    let b2 = open(&t, 300, 8_000);
    t.pool.deposit(&b2, &(8_000 * U));
    set_price(&t, 79);
    let k = actor(&t);
    t.vault.liquidate(&k, &b1);
    assert!(vault_emitted(&t));
    assert!(t.vault.trove(&b1).is_none());
    assert_eq!(t.tbill.balance(&k), U / 2);
    assert_eq!(t.rusd.balance(&k), 200 * U);
    assert_eq!(t.pool.total(), 765 * U);
    assert_eq!(t.pool.gains_of(&b2), 995 * U / 10); // 99.5 TBILL
    assert_eq!(t.vault.trove(&b2).unwrap().debt, 8_240 * U); // nothing redistributed
    assert_eq!(t.vault.totals().default_debt, 0);
    check_invariants(&t);
}

/// The Phase 6 scenario (spec § 5): the pool covers 5 000 of 7 235, the rest is redistributed.
#[test]
fn t11_liquidate_pool_partial() {
    let t = setup();
    let b1 = open(&t, 100, 7_000);
    assert_eq!(t.vault.icr(&b1), 13_821);
    let b2 = open(&t, 200, 5_000);
    assert_eq!(t.vault.trove(&b2).unwrap().debt, 5_225 * U);
    assert_eq!(t.vault.icr(&b2), 38_277);
    t.pool.deposit(&b2, &(5_000 * U));
    set_price(&t, 79);
    assert_eq!(t.vault.icr(&b1), 10_919);
    let k = actor(&t);
    t.vault.liquidate(&k, &b1);
    assert_eq!(t.tbill.balance(&k), U / 2);
    assert_eq!(t.rusd.balance(&k), 200 * U);
    assert_eq!(t.pool.total(), 0);
    assert_eq!(t.pool.gains_of(&b2), 687_629_578); // 68.76 TBILL
    let v2 = t.vault.trove(&b2).unwrap();
    assert_eq!(v2.debt, 7_460 * U); // + 2 235
    assert!((v2.coll - (200 * U + 307_370_422)).abs() <= 1); // + 30.74 TBILL
    check_invariants(&t);
    assert_eq!(t.vault.redeem(&b1, &(1_000 * U)), 1_000 * U);
    assert_eq!(t.tbill.balance(&b1), 125_949_367); // 12.595 TBILL
    assert_eq!(t.vault.trove(&b2).unwrap().debt, 6_460 * U);
    check_invariants(&t);
    t.pool.claim_gains(&b2);
    assert_eq!(t.tbill.balance(&b2), 687_629_578);
    check_invariants(&t);
}

#[test]
fn t12_liquidate_pool_empty() {
    let t = setup();
    let b1 = open(&t, 100, 7_000);
    let b2 = open(&t, 100, 2_000);
    let b3 = open(&t, 300, 2_000);
    set_price(&t, 79);
    t.vault.liquidate(&actor(&t), &b1);
    // 99.5 TBILL and 7 235 rUSD shared 1:3 between B2 and B3
    let v2 = t.vault.trove(&b2).unwrap();
    let v3 = t.vault.trove(&b3).unwrap();
    assert!((v2.coll - (100 * U + 248_750_000)).abs() <= 1);
    assert!((v3.coll - (300 * U + 746_250_000)).abs() <= 1);
    assert!((v2.debt - (2_210 * U + 18_087_500_000)).abs() <= 1);
    assert!((v3.debt - (2_210 * U + 54_262_500_000)).abs() <= 1);
    check_invariants(&t);
}

#[test]
fn t13_redeem_partial() {
    let t = setup();
    let b1 = open(&t, 100, 3_000); // debt 3 215: lowest ratio
    let b2 = open(&t, 100, 2_000); // debt 2 210
    let r = actor(&t);
    t.rusd.transfer(&b2, &r, &(1_000 * U));
    assert_eq!(t.vault.redeem(&r, &(1_000 * U)), 1_000 * U);
    assert!(vault_emitted(&t));
    assert_eq!(t.tbill.balance(&r), 99_500_000); // 10 TBILL - 0.5 %
    let v1 = t.vault.trove(&b1).unwrap();
    assert_eq!(v1.debt, 2_215 * U);
    // 90 TBILL left, plus its share of the 0.05 TBILL fee (90 / 190)
    assert!((v1.coll - (90 * U + 500_000 * 90 / 190)).abs() <= 1);
    check_invariants(&t);
}

#[test]
fn t13b_redeem_stops_at_min_net_debt() {
    let t = setup();
    let b1 = open(&t, 100, 3_000); // net 3 015
    let b2 = open(&t, 100, 2_000); // net 2 010
    let r = actor(&t);
    t.rusd.transfer(&b1, &r, &(2_000 * U));
    // 1 215 from B1 (down to 1 800 net), then 210 from B2 (down to 1 800 net)
    assert_eq!(t.vault.redeem(&r, &(2_000 * U)), 1_425 * U);
    assert_eq!(t.vault.trove(&b1).unwrap().debt, 2_000 * U);
    assert_eq!(t.vault.trove(&b2).unwrap().debt, 2_000 * U);
    assert_eq!(t.rusd.balance(&r), 575 * U); // the rest is not burned
    check_invariants(&t);
    // Both troves now sit at the minimum: nothing more can be redeemed.
    refused(&t, || t.vault.try_redeem(&r, &(100 * U)).is_err());
}

#[test]
fn t14_redeem_closes_trove() {
    let t = setup();
    let b1 = open(&t, 100, 2_000); // debt 2 210: lowest ratio
    let b2 = open(&t, 200, 2_000);
    let r = actor(&t);
    t.rusd.transfer(&b1, &r, &(2_000 * U));
    t.rusd.transfer(&b2, &r, &(10 * U));
    assert_eq!(t.vault.redeem(&r, &(2_010 * U)), 2_010 * U);
    assert!(t.vault.trove(&b1).is_none());
    assert_eq!(t.vault.surplus_of(&b1), 799_000_000); // 100 - 20.10 = 79.90 TBILL
    assert_eq!(t.tbill.balance(&r), 199_995_000); // 20.10 - 0.5 %
    assert_eq!(t.rusd.balance(&t.vault_id), 200 * U); // B1's reserve burned
    assert_eq!(
        t.vault.sorted(&0, &10),
        soroban_sdk::vec![&t.env, b2.clone()]
    );
    check_invariants(&t);
}

/// Redeeming the last trove closes it; with no trove left the fee goes to the treasury.
#[test]
fn t14b_redeem_last_trove_fee_to_treasury() {
    let t = setup();
    let b = open(&t, 100, 2_000);
    t.rusd.transfer(&t.treasury, &b, &(10 * U));
    t.vault.redeem(&b, &(2_010 * U));
    assert!(t.vault.trove(&b).is_none());
    assert_eq!(t.tbill.balance(&t.treasury), 1_005_000); // 0.5 % of 20.10 TBILL = 0.1005
    assert_eq!(t.vault.config().treasury, t.treasury);
    check_invariants(&t);
}

#[test]
fn t15_claim_surplus() {
    let t = setup();
    let b1 = open(&t, 100, 2_000);
    let b2 = open(&t, 200, 2_000);
    t.rusd.transfer(&b2, &b1, &(10 * U));
    t.vault.redeem(&b1, &(2_010 * U));
    t.vault.claim_surplus(&b1);
    assert_eq!(t.tbill.balance(&b1), 799_000_000 + 199_995_000);
    assert_eq!(t.vault.surplus_of(&b1), 0);
    assert_eq!(t.vault.totals().surplus, 0);
    check_invariants(&t);
    refused(&t, || t.vault.try_claim_surplus(&b1).is_err());
}

#[test]
fn t16_reopen_after_close() {
    let t = setup();
    let b1 = open(&t, 100, 3_000);
    let _b2 = open(&t, 100, 3_000);
    t.rusd.transfer(&_b2, &b1, &(15 * U));
    t.vault.close_trove(&b1);
    t.vault.open_trove(&b1, &(100 * U), &(2_000 * U));
    assert_eq!(t.vault.trove(&b1).unwrap().debt, 2_210 * U);
    check_invariants(&t);
}

#[test]
fn t17_pending_applied_on_next_action() {
    let t = setup();
    let b1 = open(&t, 100, 7_000);
    let b2 = open(&t, 100, 2_000);
    let _b3 = open(&t, 300, 2_000);
    set_price(&t, 79);
    t.vault.liquidate(&actor(&t), &b1);
    let before = t.vault.totals();
    let view = t.vault.trove(&b2).unwrap();
    t.tbill_admin.mint(&b2, &U);
    t.vault.add_coll(&b2, &U);
    let after = t.vault.totals();
    assert!((before.default_debt - after.default_debt - 18_087_500_000).abs() <= 1);
    assert!((before.default_coll - after.default_coll - 248_750_000).abs() <= 1);
    let stored = t
        .env
        .as_contract(&t.vault_id, || load_trove(&t.env, &b2).unwrap());
    assert_eq!(stored.coll, view.coll + U);
    assert_eq!(stored.debt, view.debt);
    assert_eq!(stored.l_coll, after.l_coll);
    check_invariants(&t);
}

// ======================= X · errors =======================

#[test]
fn x01_open_below_mcr() {
    let t = setup();
    let b = borrower(&t, 100);
    // debt = 8 900 + 44.5 + 200 = 9 144.5 ; ratio 109.4 %
    refused(&t, || {
        t.vault
            .try_open_trove(&b, &(100 * U), &(8_900 * U))
            .is_err()
    });
}

#[test]
fn x02_open_below_min_debt() {
    let t = setup();
    let b = borrower(&t, 100);
    // net debt 1 790 + 8.95 = 1 798.95 < 1 800
    refused(&t, || {
        t.vault
            .try_open_trove(&b, &(100 * U), &(1_790 * U))
            .is_err()
    });
    t.vault.open_trove(&b, &(100 * U), &(1_792 * U)); // 1 800.96: accepted
}

#[test]
fn x03_open_twice() {
    let t = setup();
    let b = open(&t, 100, 2_000);
    t.tbill_admin.mint(&b, &(100 * U));
    refused(&t, || {
        t.vault
            .try_open_trove(&b, &(100 * U), &(2_000 * U))
            .is_err()
    });
}

#[test]
fn x04_open_zero_or_negative() {
    let t = setup();
    let b = borrower(&t, 100);
    refused(&t, || t.vault.try_open_trove(&b, &0, &(2_000 * U)).is_err());
    refused(&t, || t.vault.try_open_trove(&b, &(100 * U), &0).is_err());
    refused(&t, || {
        t.vault.try_open_trove(&b, &-1, &(2_000 * U)).is_err()
    });
}

#[test]
fn x05_open_without_collateral() {
    let t = setup();
    let b = borrower(&t, 10);
    refused(&t, || {
        t.vault
            .try_open_trove(&b, &(100 * U), &(2_000 * U))
            .is_err()
    });
}

#[test]
fn x06_open_when_full() {
    let t = setup();
    fill(&t, MAX_TROVES);
    let b = borrower(&t, 100);
    refused(&t, || {
        t.vault
            .try_open_trove(&b, &(100 * U), &(2_000 * U))
            .is_err()
    });
}

#[test]
fn x07_withdraw_below_mcr() {
    let t = setup();
    let b = open(&t, 100, 7_000);
    refused(&t, || t.vault.try_withdraw_coll(&b, &(30 * U)).is_err());
}

#[test]
fn x08_withdraw_more_than_coll() {
    let t = setup();
    let b = open(&t, 100, 2_000);
    refused(&t, || t.vault.try_withdraw_coll(&b, &(101 * U)).is_err());
}

#[test]
fn x09_repay_below_min() {
    let t = setup();
    let b = open(&t, 100, 2_000); // net 2 010
    refused(&t, || t.vault.try_repay(&b, &(300 * U)).is_err());
}

#[test]
fn x10_borrow_below_mcr() {
    let t = setup();
    let b = open(&t, 100, 7_000);
    refused(&t, || t.vault.try_borrow(&b, &(2_000 * U)).is_err());
}

#[test]
fn x11_actions_without_trove() {
    let t = setup();
    let _b = open(&t, 100, 2_000);
    let s = borrower(&t, 10);
    refused(&t, || t.vault.try_add_coll(&s, &U).is_err());
    refused(&t, || t.vault.try_withdraw_coll(&s, &U).is_err());
    refused(&t, || t.vault.try_borrow(&s, &U).is_err());
    refused(&t, || t.vault.try_repay(&s, &U).is_err());
    refused(&t, || t.vault.try_close_trove(&s).is_err());
    refused(&t, || t.vault.try_claim_surplus(&s).is_err());
    assert!(t.vault.try_icr(&s).is_err());
}

#[test]
fn x12_close_last_trove() {
    let t = setup();
    let b = open(&t, 100, 2_000);
    t.rusd.transfer(&t.treasury, &b, &(10 * U));
    refused(&t, || t.vault.try_close_trove(&b).is_err());
}

#[test]
fn x13_close_without_rusd() {
    let t = setup();
    let b1 = open(&t, 100, 2_000);
    let b2 = open(&t, 100, 2_000);
    t.rusd.transfer(&b1, &b2, &(2_000 * U));
    refused(&t, || t.vault.try_close_trove(&b1).is_err());
}

#[test]
fn x14_liquidate_healthy() {
    let t = setup();
    let b1 = open(&t, 100, 5_000);
    let _b2 = open(&t, 100, 5_000);
    let k = actor(&t);
    refused(&t, || t.vault.try_liquidate(&k, &b1).is_err());
}

#[test]
fn x15_liquidate_last() {
    let t = setup();
    let b = open(&t, 100, 7_000);
    set_price(&t, 70);
    let k = actor(&t);
    refused(&t, || t.vault.try_liquidate(&k, &b).is_err());
}

#[test]
fn x16_liquidate_missing() {
    let t = setup();
    let _b = open(&t, 100, 2_000);
    let (k, s) = (actor(&t), actor(&t));
    refused(&t, || t.vault.try_liquidate(&k, &s).is_err());
}

#[test]
fn x17_redeem_zero() {
    let t = setup();
    let b = open(&t, 100, 2_000);
    refused(&t, || t.vault.try_redeem(&b, &0).is_err());
    refused(&t, || t.vault.try_redeem(&b, &-1).is_err());
}

#[test]
fn x18_redeem_without_rusd() {
    let t = setup();
    let _b = open(&t, 100, 3_000);
    let r = actor(&t);
    refused(&t, || t.vault.try_redeem(&r, &(100 * U)).is_err());
}

#[test]
fn x19_redeem_nothing_healthy() {
    let t = setup();
    let b1 = open(&t, 100, 7_000);
    let _b2 = open(&t, 100, 7_000);
    set_price(&t, 79);
    refused(&t, || t.vault.try_redeem(&b1, &(100 * U)).is_err());
}

#[test]
fn s18_redeem_skips_unhealthy() {
    let t = setup();
    let b1 = open(&t, 100, 7_000);
    let b2 = open(&t, 100, 3_000);
    set_price(&t, 79); // B1 under 110 %
    t.vault.redeem(&b1, &(1_000 * U));
    assert_eq!(t.vault.trove(&b1).unwrap().debt, 7_235 * U);
    assert_eq!(t.vault.trove(&b2).unwrap().debt, 2_215 * U);
    check_invariants(&t);
}

#[test]
fn x20_stale_price_blocks() {
    let t = setup();
    let b1 = open(&t, 100, 3_000);
    let b2 = open(&t, 100, 7_000);
    t.tbill_admin.mint(&b1, &U);
    t.env.ledger().set_timestamp(1_000_000 + PRICE_TIMEOUT + 1);
    let k = actor(&t);
    let c = borrower(&t, 100);
    refused(&t, || {
        t.vault
            .try_open_trove(&c, &(100 * U), &(2_000 * U))
            .is_err()
    });
    refused(&t, || t.vault.try_add_coll(&b1, &U).is_err());
    refused(&t, || t.vault.try_withdraw_coll(&b1, &U).is_err());
    refused(&t, || t.vault.try_borrow(&b1, &U).is_err());
    refused(&t, || t.vault.try_repay(&b1, &U).is_err());
    refused(&t, || t.vault.try_liquidate(&k, &b2).is_err());
    refused(&t, || t.vault.try_redeem(&b1, &U).is_err());
    assert!(t.vault.try_icr(&b1).is_err());
    assert!(t.vault.try_tcr().is_err());
    assert!(t.vault.try_lowest_icr().is_err());
    // Reads that need no price still work; at exactly 4 h the price is still accepted.
    assert!(t.vault.trove(&b1).is_some());
    t.env.ledger().set_timestamp(1_000_000 + PRICE_TIMEOUT);
    t.vault.add_coll(&b1, &U);
}

#[test]
fn x21_missing_price_blocks() {
    let t = setup();
    // A second collateral feed key: the vault asks for its own TBILL, never priced here.
    let env = &t.env;
    let other_feed = env.register(price_feed::PriceFeed, (t.deployer.clone(), 14u32));
    let v = env.register(
        Vault,
        (
            t.deployer.clone(),
            t.tbill.address.clone(),
            t.rusd.address.clone(),
            other_feed,
            t.treasury.clone(),
        ),
    );
    let vault = VaultClient::new(env, &v);
    vault.init_pool(&t.pool_id);
    let b = borrower(&t, 100);
    assert!(vault.try_open_trove(&b, &(100 * U), &(2_000 * U)).is_err());
    assert_eq!(t.tbill.balance(&b), 100 * U);
}

#[test]
fn x22_sp_withdraw_with_liquidable_trove_fails() {
    let t = setup();
    let b1 = open(&t, 100, 7_000);
    let b2 = open(&t, 200, 5_000);
    t.pool.deposit(&b2, &(5_000 * U));
    assert_eq!(t.vault.lowest_icr(), Some(13_821));
    set_price(&t, 79);
    refused(&t, || t.pool.try_withdraw(&b2, &(5_000 * U)).is_err());
    t.vault.liquidate(&actor(&t), &b1);
    t.pool.withdraw(&b2, &0); // nothing left to withdraw, gains paid
    assert_eq!(t.tbill.balance(&b2), 687_629_578);
    check_invariants(&t);
}

#[test]
fn x27_use_before_wiring() {
    let t = setup();
    let v = t.env.register(
        Vault,
        (
            t.deployer.clone(),
            t.tbill.address.clone(),
            t.rusd.address.clone(),
            t.feed.address.clone(),
            t.treasury.clone(),
        ),
    );
    let vault = VaultClient::new(&t.env, &v);
    let b = borrower(&t, 100);
    assert!(vault.try_open_trove(&b, &(100 * U), &(2_000 * U)).is_err());
    assert_eq!(t.tbill.balance(&b), 100 * U);
}

// ======================= S · security =======================

#[test]
fn s01_vault_owner_only() {
    let t = setup();
    let b = borrower(&t, 100);
    t.vault.open_trove(&b, &(100 * U), &(3_000 * U));
    assert_eq!(t.env.auths()[0].0, b);
    let c = borrower(&t, 100);
    t.tbill_admin.mint(&b, &U);
    t.env.set_auths(&[]);
    refused(&t, || {
        t.vault
            .try_open_trove(&c, &(100 * U), &(2_000 * U))
            .is_err()
    });
    refused(&t, || t.vault.try_add_coll(&b, &U).is_err());
    refused(&t, || t.vault.try_withdraw_coll(&b, &U).is_err());
    refused(&t, || t.vault.try_borrow(&b, &U).is_err());
    refused(&t, || t.vault.try_repay(&b, &U).is_err());
    refused(&t, || t.vault.try_close_trove(&b).is_err());
    refused(&t, || t.vault.try_claim_surplus(&b).is_err());
    t.env.mock_all_auths();
    t.vault.add_coll(&b, &U);
    assert_eq!(t.env.auths()[0].0, b);
    t.vault.withdraw_coll(&b, &U);
    assert_eq!(t.env.auths()[0].0, b);
    t.vault.borrow(&b, &U);
    assert_eq!(t.env.auths()[0].0, b);
    t.vault.repay(&b, &U);
    assert_eq!(t.env.auths()[0].0, b);
}

#[test]
fn s02_liquidator_signs() {
    let t = setup();
    let b1 = open(&t, 100, 7_000);
    let _b2 = open(&t, 100, 2_000);
    set_price(&t, 79);
    let k = actor(&t);
    t.env.set_auths(&[]);
    refused(&t, || t.vault.try_liquidate(&k, &b1).is_err());
    t.env.mock_all_auths();
    t.vault.liquidate(&k, &b1);
    assert_eq!(t.env.auths()[0].0, k);
}

#[test]
fn s03_redeemer_signs() {
    let t = setup();
    let b1 = open(&t, 100, 3_000);
    let _b2 = open(&t, 100, 3_000);
    t.env.set_auths(&[]);
    refused(&t, || t.vault.try_redeem(&b1, &(100 * U)).is_err());
    t.env.mock_all_auths();
    t.vault.redeem(&b1, &(100 * U));
    assert_eq!(t.env.auths()[0].0, b1);
}

#[test]
fn s09_init_pool_once_then_no_admin() {
    let t = setup();
    assert!(t.vault.try_init_pool(&t.pool_id).is_err()); // already wired
    let v = t.env.register(
        Vault,
        (
            t.deployer.clone(),
            t.tbill.address.clone(),
            t.rusd.address.clone(),
            t.feed.address.clone(),
            t.treasury.clone(),
        ),
    );
    let vault = VaultClient::new(&t.env, &v);
    t.env.set_auths(&[]);
    assert!(vault.try_init_pool(&t.pool_id).is_err());
    t.env.mock_all_auths();
    vault.init_pool(&t.pool_id);
    assert_eq!(t.env.auths()[0].0, t.deployer);
    let has_deployer = t
        .env
        .as_contract(&v, || t.env.storage().instance().has(&Key::Deployer));
    assert!(!has_deployer);
}

#[test]
fn s10_negative_amounts() {
    let t = setup();
    let b = open(&t, 100, 3_000);
    refused(&t, || t.vault.try_add_coll(&b, &-U).is_err());
    refused(&t, || t.vault.try_withdraw_coll(&b, &-U).is_err());
    refused(&t, || t.vault.try_borrow(&b, &-U).is_err());
    refused(&t, || t.vault.try_repay(&b, &-U).is_err());
    refused(&t, || t.vault.try_add_coll(&b, &0).is_err());
    refused(&t, || t.pool.try_deposit(&b, &-U).is_err());
}

#[test]
fn s11_large_values_no_silent_overflow() {
    let t = setup();
    // 1e12 TBILL at $1 000 000: collateral × price overflows i128.
    set_price(&t, 1_000_000);
    let b = actor(&t);
    let huge = 1_000_000_000_000 * U;
    t.tbill_admin.mint(&b, &huge);
    let r = t.vault.try_open_trove(&b, &huge, &(2_000 * U));
    match r {
        Ok(_) => assert_eq!(t.vault.trove(&b).unwrap().coll, huge),
        Err(_) => assert_eq!(t.tbill.balance(&b), huge),
    }
    // A large but sane position is exact: 1e9 TBILL at $100, 1e10 rUSD.
    set_price(&t, 100);
    let c = borrower(&t, 1_000_000_000);
    t.vault
        .open_trove(&c, &(1_000_000_000 * U), &(10_000_000_000 * U));
    assert_eq!(t.vault.trove(&c).unwrap().debt, (10_050_000_000 + 200) * U);
    assert_eq!(t.vault.icr(&c), 99_502); // 1e11 / 1.00500002e10
}

#[test]
fn s12_rounding_favours_system() {
    let t = setup();
    let mut owners = StdVec::new();
    for i in 0..12i128 {
        let b = borrower(&t, 1_000);
        t.vault
            .open_trove(&b, &(97 * U + 13 * i + 7), &(6_900 * U + 3_333 * i + 1));
        owners.push(b);
    }
    let d = borrower(&t, 0);
    t.rusd.transfer(&owners[11], &d, &(6_000 * U + 7));
    t.pool.deposit(&d, &(6_000 * U + 7));
    set_price(&t, 79);
    for b in owners.iter().take(8) {
        if t.vault.icr(b) < MCR_BPS && t.vault.sorted(&0, &50).len() > 1 {
            t.vault.liquidate(&actor(&t), b);
            check_invariants(&t);
        }
    }
    set_price(&t, 120);
    for (i, b) in owners.iter().enumerate().skip(8) {
        let bal = t.rusd.balance(b);
        if bal > 0 {
            let _ = t.vault.try_redeem(b, &(bal / (i as i128 + 2) + 3));
            check_invariants(&t);
        }
    }
    // Everybody claims: the contracts never pay out more TBILL than they hold.
    t.pool.claim_gains(&d);
    for b in &owners {
        let _ = t.vault.try_claim_surplus(b);
    }
    check_invariants(&t);
    assert!(t.tbill.balance(&t.pool_id) >= 0);
}

#[test]
fn s13_oracle_decimals_normalized() {
    for dec in [7u32, 14, 18] {
        let t = setup_with(dec);
        let b = open(&t, 100, 7_000);
        assert_eq!(t.vault.icr(&b), 13_821, "decimals {dec}");
    }
}

/// F1: the smallest possible trove needs a debt of 1 800 + 200 and 110 % of it in collateral.
#[test]
fn s_fill_list_costs_at_least_100k() {
    let t = setup();
    // At $100, 2 000 debt (1 791.0447762 borrowed + 8.9552238 fee + 200) needs 22 TBILL ($2 200).
    let amount = 17_910_447_762;
    let b = borrower(&t, 22);
    refused(&t, || {
        t.vault.try_open_trove(&b, &(21 * U), &amount).is_err()
    });
    t.vault.open_trove(&b, &(22 * U), &amount);
    assert_eq!(t.vault.trove(&b).unwrap().debt, 2_000 * U);
    let min_value_per_trove: i128 = 2_200;
    assert!(min_value_per_trove * MAX_TROVES as i128 >= 100_000);
}

fn fill(t: &T, n: u32) {
    for i in 0..n {
        let b = borrower(t, 100);
        t.vault
            .open_trove(&b, &(100 * U), &((2_000 + i as i128 * 10) * U));
    }
}

#[test]
fn s_insert_200th_within_10pct_budget() {
    let t = setup();
    fill(&t, MAX_TROVES - 1);
    // The last insertion goes to the end of a 199-entry list: the worst case.
    let b = borrower(&t, 100);
    t.env.cost_estimate().budget().reset_default();
    t.vault.open_trove(&b, &(100 * U), &(4_500 * U));
    let r = t.env.cost_estimate().resources();
    std::println!("open_trove #{MAX_TROVES}: {r:?}");
    assert!(
        r.instructions < 10_000_000,
        "{} instructions",
        r.instructions
    );
    // A redemption over 10 troves.
    t.env.cost_estimate().budget().reset_unlimited();
    let red = actor(&t);
    t.rusd.transfer(&b, &red, &(4_500 * U));
    t.env.cost_estimate().budget().reset_default();
    t.vault.redeem(&red, &(4_500 * U));
    let r = t.env.cost_estimate().resources();
    std::println!("redeem: {r:?}");
    assert!(
        r.instructions < 10_000_000,
        "{} instructions",
        r.instructions
    );
    t.env.cost_estimate().budget().reset_unlimited();
    check_invariants(&t);
}

/// Self-liquidation is allowed (as in Liquity) but closing pays the owner more.
#[test]
fn s17_self_liquidation_not_profitable() {
    let worth = |t: &T, a: &Address| t.tbill.balance(a) * 79 + t.rusd.balance(a);
    // Case A: the owner closes the trove at $79 (buys the missing 35 rUSD).
    let a = setup();
    let b = open(&a, 100, 7_000);
    let o = open(&a, 300, 3_000);
    a.rusd.transfer(&o, &b, &(35 * U));
    set_price(&a, 79);
    a.vault.close_trove(&b);
    let closed = worth(&a, &b) - 35 * U;
    // Case B: the owner liquidates itself.
    let c = setup();
    let b2 = open(&c, 100, 7_000);
    let _o2 = open(&c, 300, 3_000);
    set_price(&c, 79);
    c.vault.liquidate(&b2, &b2);
    let liquidated = worth(&c, &b2);
    assert!(
        liquidated < closed,
        "liquidated {liquidated} vs closed {closed}"
    );
}

#[test]
fn s19_redeem_max_10_troves() {
    let t = setup();
    let mut owners = StdVec::new();
    for _ in 0..12 {
        owners.push(open(&t, 100, 2_000));
    }
    let r = actor(&t);
    for b in &owners {
        t.rusd.transfer(b, &r, &(2_000 * U));
    }
    assert_eq!(t.vault.redeem(&r, &(24_000 * U)), 10 * 2_010 * U);
    let left = owners.iter().filter(|b| t.vault.trove(b).is_some()).count();
    assert_eq!(left, 2);
    check_invariants(&t);
}

/// Known limit, written in the README: the demo price admin can make any trove liquidable.
#[test]
fn s20_price_admin_power_documented() {
    let t = setup();
    let b1 = open(&t, 100, 2_000);
    let _b2 = open(&t, 100, 2_000);
    set_price(&t, 1);
    t.vault.liquidate(&actor(&t), &b1);
    assert!(t.vault.trove(&b1).is_none());
}

// ======================= P · random sequences =======================

/// xorshift64*: small, deterministic, no dependency.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn range(&mut self, lo: i128, hi: i128) -> i128 {
        lo + (self.next() % ((hi - lo) as u64 + 1)) as i128
    }
}

fn total_tbill(t: &T) -> i128 {
    system_addresses(t).iter().map(|a| t.tbill.balance(a)).sum()
}

/// P1: I1-I4 hold after every action; a refused action changes nothing. P2: TBILL conserved.
/// A whale trove funds everybody with rUSD so that closing, depositing and redeeming can
/// succeed. 50 suites on every `cargo test`; the Phase 6 report runs `P1_SUITES=300`.
#[test]
fn p1_random_sequences_keep_invariants() {
    let suites: u64 = std::env::var("P1_SUITES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(50);
    let mut ok = [0u32; 13];
    let mut ko = [0u32; 13];
    for seed in 1..=suites {
        let t = setup();
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let whale = open(&t, 20_000, 300_000);
        let people: StdVec<Address> = (0..5).map(|_| borrower(&t, 2_000)).collect();
        for p in &people {
            t.rusd.transfer(&whale, p, &(20_000 * U));
        }
        let minted = total_tbill(&t);
        let mut price: i128 = 100;
        for _ in 0..40 {
            let p = &people[rng.below(5) as usize];
            let q = &people[rng.below(5) as usize];
            let before = snap(&t);
            let action = rng.below(13) as usize;
            let failed = match action {
                0 => {
                    // Borrow between 30 % and 95 % of what 110 % allows.
                    let coll = rng.range(30, 400);
                    let max = coll * price * 100 / 110 - 210;
                    let amount = (max * rng.range(30, 95) / 100).max(1_800);
                    t.vault
                        .try_open_trove(p, &(coll * U), &(amount * U))
                        .is_err()
                }
                1 => t.vault.try_add_coll(p, &(rng.range(1, 50) * U)).is_err(),
                2 => t
                    .vault
                    .try_withdraw_coll(p, &(rng.range(1, 50) * U))
                    .is_err(),
                3 => t.vault.try_borrow(p, &(rng.range(1, 3_000) * U)).is_err(),
                4 => t.vault.try_repay(p, &(rng.range(1, 3_000) * U)).is_err(),
                5 => t.vault.try_close_trove(p).is_err(),
                6 => {
                    price = rng.range(60, 130);
                    set_price(&t, price);
                    false
                }
                7 => {
                    // Liquidate the least collateralized trove, as a keeper would.
                    let first = t.vault.sorted(&0, &1).get(0);
                    match first {
                        Some(o) => t.vault.try_liquidate(q, &o).is_err(),
                        None => true,
                    }
                }
                8 => t.vault.try_redeem(p, &(rng.range(1, 12_000) * U)).is_err(),
                9 => t.pool.try_deposit(p, &(rng.range(1, 6_000) * U)).is_err(),
                10 => t.pool.try_withdraw(p, &(rng.range(1, 6_000) * U)).is_err(),
                11 => t.pool.try_claim_gains(p).is_err(),
                _ => t.vault.try_claim_surplus(p).is_err(),
            };
            if failed {
                ko[action] += 1;
                assert_eq!(
                    before,
                    snap(&t),
                    "seed {seed}: a refused call changed the state"
                );
            } else {
                ok[action] += 1;
                check_invariants(&t);
            }
            assert_eq!(
                total_tbill(&t),
                minted,
                "seed {seed}: P2 TBILL not conserved"
            );
        }
    }
    std::println!(
        "P1 {suites} suites, per action (ok, refused): {:?}",
        ok.iter().zip(ko.iter()).collect::<StdVec<_>>()
    );
    // Every kind of action must have succeeded, or the test proves little.
    if suites >= 50 {
        for (i, n) in ok.iter().enumerate() {
            assert!(*n > 0, "action {i} never succeeded");
        }
    }
}
