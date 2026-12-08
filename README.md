# Payguard Remit

**A policy gate for USDC remittances on Stellar.** Every send passes the
sender's own rules — per-transaction cap, daily cap, cooldown, recipient
allowlist — before any token moves. Blocked sends transfer nothing and are
written to an on-chain audit log with the reason, so a sender (or an AI
agent sending on their behalf) can prove afterwards what was allowed, what
was stopped, and why.

Built for the Rise In × Stellar **Build Your Bridge** hackathon,
Payments & Remittances track.

## The problem

Cross-border remittances on Stellar are fast and cheap — which also means
a fat-fingered amount, a compromised key, or an over-eager agent can drain
an account in one transaction, with no undo. Wallets warn; nothing
*enforces*. Payguard Remit puts the owner's rules in a Soroban contract
that sits in front of the transfer itself.

This is an **authorization** layer, not a success-rate preflight: it does
not predict whether a payment can settle, it decides whether a payment
may leave the account under the owner's own policy.

## How it works

1. The sender sets a policy once: `set_policy(per_tx_cap, daily_cap,
   cooldown_secs, require_allowlist)` and optionally allowlists family
   recipients with `set_allowlisted`.
2. `remit(from, to, amount)` checks the policy first:
   - amount must be positive, no self-remit;
   - per-transaction cap and daily cap (UTC day, resets at midnight);
   - cooldown since the last approved send;
   - recipient allowlist when enabled.
3. Approved: the contract transfers USDC through the Stellar token
   contract, updates the daily tally, and appends an `allowed` audit entry.
4. Blocked: nothing moves, a `blocked` audit entry with the typed reason
   is appended, and the error code is returned (not raised — an invocation
   error would roll back the audit entry, which is the whole point).
5. `check_remit` dry-runs the same checks for frontends/agents before
   asking anyone to sign. `get_audit(i)` / `audit_count` read the log.

## Layout

- `contracts/payguard-remit/` — the Soroban contract + unit tests
  (policy checks, caps, cooldown, allowlist, audit log, dry-run).
- `scripts/` — testnet deploy + demo flow (see below).

## Run the tests

```bash
cargo test
```

## Testnet demo (planned flow)

```bash
# 1. Build
stellar contract build
# 2. Deploy + init with the testnet USDC SAC
stellar contract deploy --wasm target/wasm32-unknown-unknown/release/payguard_remit.wasm --network testnet
# 3. Set a policy, allowlist a recipient, remit — then try an over-cap
#    remit and read the blocked audit entry back.
```

## Stellar tools used

Soroban smart contracts (Rust, `soroban-sdk`), the Stellar Asset Contract
interface for USDC transfers, Stellar testnet for the demo deployment.

## Status

Contract + unit tests (9/9 passing) are in place. Testnet deployment and
the demo video follow during the building period (Dec 8–20).
