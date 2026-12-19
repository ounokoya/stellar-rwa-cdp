//! Troves sorted by nominal ICR (collateral / debt, price-free), lowest first (Liquity
//! `SortedTroves`). Bounded to `MAX_TROVES` entries and kept in one storage entry, so an
//! insertion costs one read and one write whatever the position (ADR-0006).
use soroban_sdk::{contracttype, Address, Env, Vec};

use crate::{bump_persistent, Key, MAX_TROVES};

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Node {
    pub owner: Address,
    pub nicr: i128,
}

pub fn load(env: &Env) -> Vec<Node> {
    let k = Key::Sorted;
    let v: Option<Vec<Node>> = env.storage().persistent().get(&k);
    match v {
        Some(v) => {
            bump_persistent(env, &k);
            v
        }
        None => Vec::new(env),
    }
}

fn save(env: &Env, list: &Vec<Node>) {
    env.storage().persistent().set(&Key::Sorted, list);
    bump_persistent(env, &Key::Sorted);
}

pub fn len(env: &Env) -> u32 {
    load(env).len()
}

pub fn remove(env: &Env, owner: &Address) {
    let mut list = load(env);
    if let Some(i) = list.iter().position(|n| &n.owner == owner) {
        list.remove(i as u32);
    }
    save(env, &list);
}

/// Inserts or moves `owner` to its place for `nicr`.
pub fn upsert(env: &Env, owner: &Address, nicr: i128) {
    let mut list = load(env);
    if let Some(i) = list.iter().position(|n| &n.owner == owner) {
        list.remove(i as u32);
    } else if list.len() >= MAX_TROVES {
        panic!("too many troves");
    }
    let at = list
        .iter()
        .position(|n| n.nicr > nicr)
        .map(|i| i as u32)
        .unwrap_or(list.len());
    list.insert(
        at,
        Node {
            owner: owner.clone(),
            nicr,
        },
    );
    save(env, &list);
}
