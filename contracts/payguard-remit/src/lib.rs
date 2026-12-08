//! Payguard Remit — a policy gate for USDC remittances on Stellar.
//!
//! Every remittance passes a sender-owned policy before any token moves:
//! a per-transaction cap, a daily cap, a cooldown between sends, and an
//! optional recipient allowlist. Approved sends transfer through the
//! configured Stellar token contract; rejected sends move nothing and
//! return a typed error. Both outcomes are appended to an on-chain audit
//! log, so a sender (or an AI agent acting for them) can prove afterwards
//! exactly what was allowed, what was blocked, and why.
//!
//! This is an authorization layer, not a success-rate preflight: it does
//! not predict whether a payment *can* settle, it decides whether a
//! payment *may* leave the account under the owner's own rules.

#![no_std]

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, symbol_short, token, Address, Env,
};

#[derive(Clone)]
#[contracttype]
pub struct Policy {
    /// Maximum amount for a single remittance (token base units). 0 = unset.
    pub per_tx_cap: i128,
    /// Maximum total per UTC day. 0 = unset.
    pub daily_cap: i128,
    /// Minimum seconds between two approved sends. 0 = no cooldown.
    pub cooldown_secs: u64,
    /// When true, recipients must be on the sender's allowlist.
    pub require_allowlist: bool,
}

#[derive(Clone)]
#[contracttype]
pub struct AuditEntry {
    pub from: Address,
    pub to: Address,
    pub amount: i128,
    pub timestamp: u64,
    pub allowed: bool,
    /// 0 = allowed; otherwise the Error code that blocked the send.
    pub reason: u32,
}

#[derive(Clone)]
#[contracttype]
enum DataKey {
    Admin,
    Token,
    Policy(Address),
    Allow(Address, Address),
    /// (day_index, amount_spent_that_day)
    Spent(Address),
    LastSend(Address),
    AuditCount,
    Audit(u64),
}

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    NotInitialized = 1,
    AlreadyInitialized = 2,
    InvalidAmount = 3,
    NoPolicy = 4,
    PerTxCapExceeded = 5,
    DailyCapExceeded = 6,
    CooldownActive = 7,
    RecipientNotAllowlisted = 8,
    SelfRemit = 9,
}

const DAY_SECS: u64 = 86_400;

#[contract]
pub struct PayguardRemit;

#[contractimpl]
impl PayguardRemit {
    /// One-time setup: record the admin and the token contract (USDC SAC)
    /// that approved remittances move through.
    pub fn init(env: Env, admin: Address, token: Address) -> Result<(), Error> {
        if env.storage().instance().has(&DataKey::Admin) {
            return Err(Error::AlreadyInitialized);
        }
        admin.require_auth();
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage().instance().set(&DataKey::Token, &token);
        env.storage().instance().set(&DataKey::AuditCount, &0u64);
        Ok(())
    }

    /// Set (or replace) the caller's own remittance policy.
    pub fn set_policy(env: Env, owner: Address, policy: Policy) -> Result<(), Error> {
        Self::require_init(&env)?;
        owner.require_auth();
        if policy.per_tx_cap < 0 || policy.daily_cap < 0 {
            return Err(Error::InvalidAmount);
        }
        env.storage()
            .persistent()
            .set(&DataKey::Policy(owner.clone()), &policy);
        env.events()
            .publish((symbol_short!("policy"), owner), policy.per_tx_cap);
        Ok(())
    }

    pub fn get_policy(env: Env, owner: Address) -> Option<Policy> {
        env.storage().persistent().get(&DataKey::Policy(owner))
    }

    /// Add or remove a recipient on the caller's allowlist.
    pub fn set_allowlisted(env: Env, owner: Address, recipient: Address, allowed: bool) {
        owner.require_auth();
        let key = DataKey::Allow(owner, recipient);
        if allowed {
            env.storage().persistent().set(&key, &true);
        } else {
            env.storage().persistent().remove(&key);
        }
    }

    pub fn is_allowlisted(env: Env, owner: Address, recipient: Address) -> bool {
        env.storage()
            .persistent()
            .get(&DataKey::Allow(owner, recipient))
            .unwrap_or(false)
    }

    /// Attempt a remittance. Policy is checked before any token moves.
    /// Returns 0 when the send was approved and transferred, or the
    /// Error code that blocked it. Blocked sends deliberately return a
    /// code instead of Err: an Err would fail the invocation and roll
    /// back the rejected audit entry this contract exists to keep.
    pub fn remit(env: Env, from: Address, to: Address, amount: i128) -> Result<u32, Error> {
        let token_addr = Self::require_init(&env)?;
        from.require_auth();

        let verdict = Self::check(&env, &from, &to, amount);
        match verdict {
            Ok(()) => {
                token::Client::new(&env, &token_addr).transfer(&from, &to, &amount);
                let now = env.ledger().timestamp();
                let day = now / DAY_SECS;
                let (_, spent) = Self::spent_today(&env, &from, day);
                env.storage()
                    .persistent()
                    .set(&DataKey::Spent(from.clone()), &(day, spent + amount));
                env.storage()
                    .persistent()
                    .set(&DataKey::LastSend(from.clone()), &now);
                Self::append_audit(&env, &from, &to, amount, true, 0);
                env.events()
                    .publish((symbol_short!("remit"), from, to), amount);
                Ok(0)
            }
            Err(e) => {
                Self::append_audit(&env, &from, &to, amount, false, e as u32);
                env.events()
                    .publish((symbol_short!("blocked"), from, to), e as u32);
                Ok(e as u32)
            }
        }
    }

    /// Dry-run the policy check without moving funds or writing audit.
    /// Frontends and agents call this before asking the user to sign.
    pub fn check_remit(env: Env, from: Address, to: Address, amount: i128) -> Result<(), Error> {
        Self::require_init(&env)?;
        Self::check(&env, &from, &to, amount)
    }

    pub fn audit_count(env: Env) -> u64 {
        env.storage()
            .instance()
            .get(&DataKey::AuditCount)
            .unwrap_or(0)
    }

    pub fn get_audit(env: Env, index: u64) -> Option<AuditEntry> {
        env.storage().persistent().get(&DataKey::Audit(index))
    }

    /// Amount the sender has already remitted in the current UTC day.
    pub fn spent_today_amount(env: Env, owner: Address) -> i128 {
        let day = env.ledger().timestamp() / DAY_SECS;
        Self::spent_today(&env, &owner, day).1
    }

    fn require_init(env: &Env) -> Result<Address, Error> {
        env.storage()
            .instance()
            .get(&DataKey::Token)
            .ok_or(Error::NotInitialized)
    }

    fn spent_today(env: &Env, owner: &Address, day: u64) -> (u64, i128) {
        let stored: Option<(u64, i128)> =
            env.storage().persistent().get(&DataKey::Spent(owner.clone()));
        match stored {
            Some((d, amt)) if d == day => (d, amt),
            _ => (day, 0),
        }
    }

    fn check(env: &Env, from: &Address, to: &Address, amount: i128) -> Result<(), Error> {
        if amount <= 0 {
            return Err(Error::InvalidAmount);
        }
        if from == to {
            return Err(Error::SelfRemit);
        }
        let policy: Policy = env
            .storage()
            .persistent()
            .get(&DataKey::Policy(from.clone()))
            .ok_or(Error::NoPolicy)?;

        if policy.per_tx_cap > 0 && amount > policy.per_tx_cap {
            return Err(Error::PerTxCapExceeded);
        }
        if policy.require_allowlist && !Self::is_allowlisted(env.clone(), from.clone(), to.clone())
        {
            return Err(Error::RecipientNotAllowlisted);
        }
        let now = env.ledger().timestamp();
        if policy.cooldown_secs > 0 {
            let last: u64 = env
                .storage()
                .persistent()
                .get(&DataKey::LastSend(from.clone()))
                .unwrap_or(0);
            if last > 0 && now < last + policy.cooldown_secs {
                return Err(Error::CooldownActive);
            }
        }
        if policy.daily_cap > 0 {
            let day = now / DAY_SECS;
            let (_, spent) = Self::spent_today(env, from, day);
            if spent + amount > policy.daily_cap {
                return Err(Error::DailyCapExceeded);
            }
        }
        Ok(())
    }

    fn append_audit(
        env: &Env,
        from: &Address,
        to: &Address,
        amount: i128,
        allowed: bool,
        reason: u32,
    ) {
        let count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::AuditCount)
            .unwrap_or(0);
        let entry = AuditEntry {
            from: from.clone(),
            to: to.clone(),
            amount,
            timestamp: env.ledger().timestamp(),
            allowed,
            reason,
        };
        env.storage().persistent().set(&DataKey::Audit(count), &entry);
        env.storage()
            .instance()
            .set(&DataKey::AuditCount, &(count + 1));
    }
}

mod test;
