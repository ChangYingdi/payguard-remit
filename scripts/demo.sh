#!/usr/bin/env bash
# Payguard Remit — testnet deploy + demo flow.
# Prereqs: stellar CLI, a funded testnet identity named "payguard".
#   stellar keys generate payguard --network testnet --fund
# Usage: CONTRACT_ID=<id> bash scripts/demo.sh   (after deploy+init)
set -euo pipefail

NETWORK=testnet
SOURCE=payguard
# Testnet USDC Stellar Asset Contract (verify before use):
USDC_SAC="${USDC_SAC:-CBIELTK6YBZJU5UP2WWQEUCYKLPU6AUNZ2BQ4WWFEIE3USCIHMXQDAMA}"
CONTRACT_ID="${CONTRACT_ID:?set CONTRACT_ID to the deployed Payguard Remit contract}"

SENDER=$(stellar keys address "$SOURCE")
echo "sender: $SENDER"

# Policy: max 100 USDC per send, 250 USDC/day, 60s cooldown, allowlist on.
# Amounts are in stroops (7 decimals): 100 USDC = 1000000000.
stellar contract invoke --id "$CONTRACT_ID" --source "$SOURCE" --network "$NETWORK" -- \
  set_policy --owner "$SENDER" \
  --policy '{"per_tx_cap":"1000000000","daily_cap":"2500000000","cooldown_secs":60,"require_allowlist":true}'

echo "Next: set_allowlisted for the recipient, then remit an approved amount,"
echo "then remit an over-cap amount and read get_audit back to show the block."
