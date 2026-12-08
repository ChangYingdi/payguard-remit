#![cfg(test)]

use super::*;
use soroban_sdk::{
    testutils::{Address as _, Ledger},
    token, Address, Env,
};

const USDC: i128 = 10_000_000; // 1 USDC in stroops (7 decimals)

struct Fixture {
    env: Env,
    client: PayguardRemitClient<'static>,
    token: token::Client<'static>,
    sender: Address,
    family: Address,
    stranger: Address,
}

fn setup() -> Fixture {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_timestamp(1_800_000_000);

    let admin = Address::generate(&env);
    let sender = Address::generate(&env);
    let family = Address::generate(&env);
    let stranger = Address::generate(&env);

    let token_id = env.register_stellar_asset_contract_v2(admin.clone());
    let token = token::Client::new(&env, &token_id.address());
    token::StellarAssetClient::new(&env, &token_id.address()).mint(&sender, &(1_000 * USDC));

    let contract_id = env.register(PayguardRemit, ());
    let client = PayguardRemitClient::new(&env, &contract_id);
    client.init(&admin, &token_id.address());

    Fixture {
        env,
        client,
        token,
        sender,
        family,
        stranger,
    }
}

fn policy(per_tx: i128, daily: i128, cooldown: u64, allowlist: bool) -> Policy {
    Policy {
        per_tx_cap: per_tx,
        daily_cap: daily,
        cooldown_secs: cooldown,
        require_allowlist: allowlist,
    }
}

#[test]
fn approved_remit_moves_funds_and_audits() {
    let f = setup();
    f.client
        .set_policy(&f.sender, &policy(100 * USDC, 250 * USDC, 0, true));
    f.client.set_allowlisted(&f.sender, &f.family, &true);

    let code = f.client.remit(&f.sender, &f.family, &(40 * USDC));
    assert_eq!(code, 0);
    assert_eq!(f.token.balance(&f.family), 40 * USDC);
    assert_eq!(f.client.spent_today_amount(&f.sender), 40 * USDC);
    assert_eq!(f.client.audit_count(), 1);
    let entry = f.client.get_audit(&0).unwrap();
    assert!(entry.allowed);
    assert_eq!(entry.reason, 0);
}

#[test]
fn per_tx_cap_blocks_and_records_rejection() {
    let f = setup();
    f.client
        .set_policy(&f.sender, &policy(100 * USDC, 0, 0, false));

    let code = f.client.remit(&f.sender, &f.family, &(150 * USDC));
    assert_eq!(code, Error::PerTxCapExceeded as u32);
    assert_eq!(f.token.balance(&f.family), 0);
    let entry = f.client.get_audit(&0).unwrap();
    assert!(!entry.allowed);
    assert_eq!(entry.reason, Error::PerTxCapExceeded as u32);
}

#[test]
fn daily_cap_accumulates_across_sends() {
    let f = setup();
    f.client
        .set_policy(&f.sender, &policy(0, 100 * USDC, 0, false));

    assert_eq!(f.client.remit(&f.sender, &f.family, &(60 * USDC)), 0);
    let code = f.client.remit(&f.sender, &f.family, &(50 * USDC));
    assert_eq!(code, Error::DailyCapExceeded as u32);
    assert_eq!(f.token.balance(&f.family), 60 * USDC);
}

#[test]
fn daily_tally_resets_next_day() {
    let f = setup();
    f.client
        .set_policy(&f.sender, &policy(0, 100 * USDC, 0, false));
    assert_eq!(f.client.remit(&f.sender, &f.family, &(100 * USDC)), 0);

    f.env.ledger().set_timestamp(1_800_000_000 + DAY_SECS);
    assert_eq!(f.client.spent_today_amount(&f.sender), 0);
    assert_eq!(f.client.remit(&f.sender, &f.family, &(100 * USDC)), 0);
}

#[test]
fn allowlist_blocks_strangers() {
    let f = setup();
    f.client
        .set_policy(&f.sender, &policy(0, 0, 0, true));
    f.client.set_allowlisted(&f.sender, &f.family, &true);

    let code = f.client.remit(&f.sender, &f.stranger, &(10 * USDC));
    assert_eq!(code, Error::RecipientNotAllowlisted as u32);
    assert_eq!(f.token.balance(&f.stranger), 0);

    // Removing from the allowlist revokes immediately.
    f.client.set_allowlisted(&f.sender, &f.family, &false);
    let code = f.client.remit(&f.sender, &f.family, &(10 * USDC));
    assert_eq!(code, Error::RecipientNotAllowlisted as u32);
}

#[test]
fn cooldown_spaces_out_sends() {
    let f = setup();
    f.client
        .set_policy(&f.sender, &policy(0, 0, 3600, false));
    assert_eq!(f.client.remit(&f.sender, &f.family, &(10 * USDC)), 0);

    f.env.ledger().set_timestamp(1_800_000_000 + 600);
    let code = f.client.remit(&f.sender, &f.family, &(10 * USDC));
    assert_eq!(code, Error::CooldownActive as u32);

    f.env.ledger().set_timestamp(1_800_000_000 + 3600);
    assert_eq!(f.client.remit(&f.sender, &f.family, &(10 * USDC)), 0);
}

#[test]
fn no_policy_means_no_remit() {
    let f = setup();
    let code = f.client.remit(&f.sender, &f.family, &(10 * USDC));
    assert_eq!(code, Error::NoPolicy as u32);
    assert_eq!(f.token.balance(&f.family), 0);
}

#[test]
fn invalid_amounts_and_self_remit_blocked() {
    let f = setup();
    f.client
        .set_policy(&f.sender, &policy(0, 0, 0, false));
    assert_eq!(
        f.client.remit(&f.sender, &f.family, &0),
        Error::InvalidAmount as u32
    );
    assert_eq!(
        f.client.remit(&f.sender, &f.family, &-5),
        Error::InvalidAmount as u32
    );
    assert_eq!(
        f.client.remit(&f.sender, &f.sender, &(10 * USDC)),
        Error::SelfRemit as u32
    );
    assert_eq!(f.client.audit_count(), 3);
}

#[test]
fn check_remit_dry_runs_without_side_effects() {
    let f = setup();
    f.client
        .set_policy(&f.sender, &policy(100 * USDC, 0, 0, false));
    f.client.check_remit(&f.sender, &f.family, &(50 * USDC));
    assert_eq!(
        f.client
            .try_check_remit(&f.sender, &f.family, &(500 * USDC))
            .unwrap_err()
            .unwrap(),
        Error::PerTxCapExceeded
    );
    assert_eq!(f.client.audit_count(), 0);
    assert_eq!(f.token.balance(&f.family), 0);
}
