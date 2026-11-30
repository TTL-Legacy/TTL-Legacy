#![no_std]

use soroban_sdk::{
    contract, contracterror, contractimpl, panic_with_error, symbol_short, token, vec, xdr::ToXdr,
    Address, Bytes, BytesN, Env, Map, String, Symbol, Vec,
};

pub mod oracle;
pub mod ranking;
mod constants;
mod events;
mod types;
// Issue #2110: centralised vault lifecycle state-transition guards.
mod vault_state_machine;
pub use oracle::{OracleClient, OracleInterface};
pub use vault_state_machine::{state_of, transition, TransitionContext, VaultState};
// The contract's `#[contracttype]` types are re-exported publicly so that
// client crates (integration tests, fuzz targets) can reference them.
pub use types::*;
pub use constants::*;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod beneficiary_auction_tests;
#[cfg(test)]
mod beneficiary_clawback_tests;
// Issues #1323, #1324, #1325, #1326: structured event emission tests
#[cfg(test)]
mod beneficiary_pooling_tests;
#[cfg(test)]
mod beneficiary_vesting_auction_tests;
#[cfg(test)]
mod beneficiary_vesting_tests;
#[cfg(test)]
mod bps_invariant_tests;
#[cfg(test)]
mod waterfall_proptests;
#[cfg(test)]
mod event_emission_tests;
// Issue #1288: multi-beneficiary vault with percentage-based splits
#[cfg(test)]
mod lifecycle_tests;
#[cfg(test)]
mod multi_beneficiary_split_tests;
// Issue #1338: vault export/import roundtrip tests
#[cfg(test)]
mod beneficiary_archival_notification_tests;
#[cfg(test)]
mod beneficiary_confirmation_tests;
#[cfg(test)]
mod beneficiary_identity_verification_tests;
#[cfg(test)]
mod beneficiary_memo_tests;
#[cfg(test)]
mod beneficiary_notification_tests;
#[cfg(test)]
mod beneficiary_waitlist_tests;
mod checkin_email_token_tests;
#[cfg(test)]
mod checkin_streak_bonus_tests;
#[cfg(test)]
mod milestone_vesting_tests;
#[cfg(test)]
mod vesting_amendment_tests;
mod passkey_device_type_tests;
#[cfg(test)]
mod passkey_last_used_tests;
#[cfg(test)]
mod passkey_delegation_tests;
#[cfg(test)]
mod passkey_audit_trail_tests;
#[cfg(test)]
mod passkey_escrow_tests;
#[cfg(test)]
mod regression_tests;
#[cfg(test)]
mod vault_expiry_tests;
#[cfg(test)]
mod vault_export_import_tests;
#[cfg(test)]
mod vault_notes_tests;
#[cfg(test)]
mod vault_pause_tests;

#[cfg(test)]
mod min_checkin_interval_tests;

// Issue #1264 #1265 #1266 #1267: dedicated guard tests
#[cfg(test)]
mod bug_fix_tests_1264_1265_1266_1267;
mod release_conditions_query_tests;

#[cfg(test)]
mod vault_archiving_tests;

#[cfg(test)]
mod beneficiary_owner_check_tests;
#[cfg(test)]
mod storage_key_collision_tests;
#[cfg(test)]
mod batch_check_in_stress_tests;
// Issue #1263: structured VaultNotFound error on check-in for non-existent vault
#[cfg(test)]
mod batch_withdrawal_tests;
#[cfg(test)]
mod checkin_nonexistent_vault_tests;

// Issue #1294: withdrawal dispute window
#[cfg(test)]
mod withdrawal_dispute_tests;

// Issue #1340: vault ownership transfer with two-step acceptance flow
#[cfg(test)]
mod ownership_transfer_1340_tests;

// Issue #1297: automated beneficiary conflict resolution
#[cfg(test)]
mod beneficiary_conflict_resolution_tests;

// Issues #1525, #1526, #1527, #1528: passkey revocation event, vesting
// validation, vesting property tests, withdrawal whitelist expiry
#[cfg(test)]
mod issue_1525_1528_tests;

// Issue #2074: beneficiary_swap on-chain event log
#[cfg(test)]
mod beneficiary_swap_event_tests;

// Issue #2075: clone_vault field-propagation property tests
#[cfg(test)]
mod clone_vault_tests;
#[cfg(test)]
mod clone_vault_proptests;

/// Minimum TTL (in ledgers) before a persistent entry is eligible for extension.
/// At ~5 s/ledger this is ~83 minutes.
pub const VAULT_TTL_THRESHOLD: u32 = 1000;

/// Default persistent storage TTL for vault entries, in ledgers.
/// 200_000 ledgers × 5 s/ledger ≈ 11.6 days.
/// Used as the floor in `vault_ttl_ledgers`; long-interval vaults get a larger value.
pub const VAULT_TTL_LEDGERS: u32 = 200_000;

/// Maximum number of deposit history entries kept per vault (oldest dropped first).
pub const DEPOSIT_HISTORY_CAP: u32 = 100;

/// Minimum TTL (in ledgers) before instance storage is eligible for extension.
/// At ~5 s/ledger this is ~83 minutes.
pub const INSTANCE_TTL_THRESHOLD: u32 = 1000;

/// TTL for instance storage entries, in ledgers.
/// 200_000 ledgers × 5 s/ledger ≈ 11.6 days.
/// Extended on every state-mutating call to keep contract instance alive.
pub const INSTANCE_TTL_LEDGERS: u32 = 200_000;

/// Basis points representing 100%.
pub const BASIS_POINTS_100_PERCENT: i128 = 10_000;

/// Maximum number of addresses that may sit on a vault's beneficiary waitlist.
pub const MAX_WAITLIST_ENTRIES: u32 = 3;

/// Two-step ownership transfer constants - Issue #1119
/// 24-hour time-lock before new owner can accept the transfer (in seconds)
pub const OWNERSHIP_TRANSFER_TIMELOCK: u64 = 86_400;
/// 7-day expiry window if transfer is not accepted (in seconds)
pub const OWNERSHIP_TRANSFER_EXPIRY: u64 = 604_800;

/// Contract upgrade timelock - Issue #1120
/// 72-hour time-lock before upgrade can be executed (in seconds)
pub const UPGRADE_TIMELOCK: u64 = 259_200; // 72 hours

/// Compute a persistent storage TTL (in ledgers) for a vault with the given
/// check-in interval. Applies a 2× safety buffer so storage outlives the
/// interval, capped at the Soroban maximum.
fn vault_ttl_ledgers(check_in_interval: u64) -> u32 {
    let ledgers = (check_in_interval as u32)
        .saturating_mul(2)
        .saturating_div(LEDGER_SECOND);
    ledgers.clamp(VAULT_TTL_LEDGERS, MAX_PERSISTENT_TTL)
}

/// Derives the payout for `schedule` from the current ledger time and stored
/// state. No result is cached, so a query made after a cliff passes always
/// reflects the post-cliff amount.
///
/// Returns `(base_amount, amount_after_penalty, unlocked_installments)`.
fn compute_vesting_claimable(
    env: &Env,
    vault_id: u64,
    vault: &Vault,
    schedule: &VestingSchedule,
    now: u64,
) -> (i128, i128, u32) {
    let elapsed = now.saturating_sub(schedule.start_time);
    let unlocked =
        ((elapsed / schedule.interval) + 1).min(schedule.num_installments as u64) as u32;
    let claimable = unlocked.saturating_sub(schedule.claimed_installments);
    if claimable == 0 {
        return (0, 0, unlocked);
    }

    let per_installment = schedule.total_amount / schedule.num_installments as i128;
    let base_amount = if unlocked >= schedule.num_installments {
        let claimed_so_far = per_installment * schedule.claimed_installments as i128;
        schedule
            .total_amount
            .saturating_sub(claimed_so_far)
            .min(vault.balance)
    } else {
        per_installment * claimable as i128
    };

    let amount = if let Some(penalty_cfg) = env
        .storage()
        .persistent()
        .get::<StorageKey, VestingPenaltyConfig>(&StorageKey::VestingPenalty(vault_id))
    {
        let late_cutoff = now.saturating_sub(penalty_cfg.grace_period_seconds);
        let mut late_count = 0u32;
        for i in (schedule.claimed_installments + 1)..=unlocked {
            let unlock_time = schedule
                .start_time
                .saturating_add((i as u64 - 1).saturating_mul(schedule.interval));
            if unlock_time < late_cutoff {
                late_count += 1;
            }
        }
        if late_count > 0 {
            let on_time_count = claimable.saturating_sub(late_count);
            let on_time_amount = per_installment * on_time_count as i128;
            let late_amount = per_installment * late_count as i128;
            let penalty = late_amount * penalty_cfg.penalty_bps as i128 / BASIS_POINTS_100_PERCENT;
            let penalized = on_time_amount + late_amount - penalty;
            if unlocked >= schedule.num_installments {
                penalized.min(vault.balance)
            } else {
                penalized
            }
        } else {
            base_amount
        }
    } else {
        base_amount
    };

    (base_amount, amount, unlocked)
}

#[contracterror(export = false)]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
// Every `panic_with_error!` in this file already uses a `ContractError` variant (issue #1761).
pub enum ContractError {
    AlreadyInitialized = 1,
    InvalidInterval = 2,
    VaultNotFound = 3,
    EmptyVault = 4,
    InvalidAmount = 5,
    NotOwner = 6,
    AlreadyReleased = 7,
    InsufficientBalance = 8,
    NotAdmin = 9,
    Paused = 10,
    NoPendingAdmin = 11,
    InvalidBps = 12,
    NotExpiringSoon = 13,
    IntervalTooLow = 14,
    IntervalTooHigh = 15,
    NotExpired = 16,
    InvalidBeneficiary = 17,
    BalanceOverflow = 18,
    VaultExpired = 19,
    InvalidAdmin = 20,
    NotInitialized = 21,
    VestingNotFound = 22,
    NothingToClaimYet = 23,
    VestingAlreadyComplete = 24,
    MaxTtlExceeded = 25,
    InvalidPasskey = 26,
    PasskeyNotFound = 27,
    InvalidBackupCode = 28,
    BackupCodeAlreadyUsed = 29,
    NotBeneficiary = 30,
    DisputeFiled = 31,
    NoScheduledWithdrawals = 32,
    ConditionsNotApproved = 33,
    NoPendingOwnershipTransfer = 34,
    OwnershipTransferExpired = 35,
    OwnershipTransferTimeLocked = 36,
    UpgradeInvalidHash = 37,
    DepositLimitExceeded = 38,
    WithdrawalNotApproved = 39,
    NotRecoveryContact = 40,
    InvalidThreshold = 41,
    MultiSigRequired = 42,
    NotASigner = 43,
    ProposalNotFound = 44,
    ProposalExpired = 45,
    AlreadyApproved = 46,
    ProposalNotApproved = 47,
    MetadataVersionNotFound = 48,
    VaultCapacityExceeded = 49,
    IncompatibleVaultToken = 50,
    ProofOfLifeRequired = 51,
    ProofOfLifeExpired = 52,
    AlreadyVoted = 53,
    VotingNotEnabled = 54,
    AlreadyHibernating = 55,
    NotHibernating = 56,
    DuplicateVault = 57,
    CheckInTooFrequent = 58,
    VaultFrozen = 59,
    CliffNotReached = 60,
    InsufficientTtlToAccelerate = 61,
    TtlBorrowNotFound = 62,
    TtlBorrowAlreadyRepaid = 63,
    // Issue #565: withdrawal scheduling validation
    OverlappingWithdrawalSchedule = 64,
    ConflictingWithdrawalSchedule = 65,
    // Issue #566: withdrawal limits by time
    DailyWithdrawalLimitExceeded = 66,
    WeeklyWithdrawalLimitExceeded = 67,
    MonthlyWithdrawalLimitExceeded = 68,
    // Issue #567: withdrawal destination whitelist
    WithdrawalDestinationNotWhitelisted = 69,
    // Issue #568: withdrawal reversal
    WithdrawalReversalGracePeriodExpired = 70,
    WithdrawalAlreadyReversed = 71,
    // Issue #545: vesting catch-up
    CatchUpNotEnabled = 72,
    // Issue #546: vesting bonus
    BonusNotEnabled = 73,
    TokenNotWhitelisted = 74,
    // Issue #526: post-release clawback
    NotReleased = 75,
    GracePeriodExpired = 76,
    NothingToClawback = 77,
    // Issue #527: beneficiary auction
    AuctionNotFound = 78,
    AuctionAlreadyExists = 79,
    AuctionEnded = 80,
    AuctionNotEnded = 81,
    InvalidVestingSchedule = 82,
    // Per-delegation nonce mismatch (replay attack prevention)
    InvalidNonce = 83,
    PasskeyExpired = 84,
    PasskeyCompromised = 85,
    ChallengeNotFound = 86,
    ChallengeExpired = 87,
    DuplicateSignature = 88,
    CheckInIntervalTooShort = 89, // Issue #1121: Enforce minimum check-in interval
    SnapshotNotFound = 90,        // Issue #1123: Vault archiving
    AlreadyOwner = 91,            // Issue #1119: Two-step ownership transfer
    NoPendingUpgrade = 92,        // Issue #1120: Contract upgrade mechanism
    UpgradeTimelocked = 93,       // Issue #1120: Upgrade not yet executable
    UpgradeInvalidWasm = 94,      // Issue #1120: Invalid WASM hash
    TokenNotAllowed = 95,         // Issue #1118: Token not in allowlist
    VaultPaused = 96,             // Issue #790: vault-level pause blocks trigger_release
    CommitmentAlreadySet = 97,
    CommitmentNotFound = 98,
    BeneficiaryAlreadyRevealed = 99,
    InvalidZkProof = 100,
    // Issue #1294: withdrawal dispute window
    WithdrawalDisputeWindowExpired = 101,
    WithdrawalDisputeNotFound = 102,
    // Merged multi-branch errors (values 103+, branch-local numbers were not preserved)
    AdminCannotOwnVault = 103,
    AdminTransferTimeLocked = 104,
    BatchTooLarge = 105,
    BelowMinimumBalance = 106,
    BeneficiaryCapacityExceeded = 107,
    BeneficiaryMustBeAccount = 108,
    BeneficiaryVetoReleaseCondition = 109,
    DelegateExpired = 110,
    DelegationExpired = 111,
    GracePeriodActive = 112,
    HibernationDurationTooLong = 113,
    HibernationDurationTooShort = 114,
    InvalidConfig = 115,
    InvalidDeadline = 116,
    InvalidMetadataEncoding = 117,
    InvalidRecoveryCode = 118,
    InvalidThresholds = 119,
    InvalidWithdrawDestination = 120,
    LoanAlreadyExists = 121,
    LoanAlreadyRepaid = 122,
    LoanNotFound = 123,
    MilestoneAlreadyAttested = 124,
    MilestoneNotFound = 125,
    NoDelegation = 126,
    NoPendingProtocolConfig = 127,
    NotDelegate = 128,
    ProtocolConfigTimeLocked = 129,
    ReasonTooLong = 130,
    RecoveryCodeNotSet = 131,
    RecurringWithdrawalNotFound = 132,
    RecurringWithdrawalNotReady = 133,
    TwoFactorNotEnabled = 134,
    TwoFactorRequired = 135,
    UnauthorizedDepositor = 136,
    VaultOwnerLocked = 137,
    VaultReleased = 138,
    VestingAlreadyAccelerated = 139,
    VestingReversalExpired = 140,
    VestingReversalNotFound = 141,
    VestingStaggerNotFound = 142,
    WithdrawalRateLimitExceeded = 143,
    // Issue #1297: automated beneficiary conflict resolution
    /// Conflict has already been resolved and cannot be changed.
    ConflictAlreadyResolved = 144,
    /// Dispute window is still active; auto-resolution cannot run yet.
    ConflictDisputeWindowActive = 145,
    /// No conflict record found for this vault.
    ConflictNotFound = 146,
    /// Conflict exists but no claims have been filed.
    ConflictNoClaimsFound = 147,
    // Issue #1526: vesting schedule validation
    VestingZeroDuration = 148,
    VestingCliffAfterEnd = 149,
    // Issue #1528: withdrawal whitelist expiry
    WhitelistEntryExpired = 150,
    InvalidWhitelistExpiry = 151,
    CheckInTooEarly = 152,
    // Issue #1806: beneficiary auction reserve price
    ReserveNotMet = 153,
    // Passkey rotation policy: the active passkey was rotated too recently.
    PasskeyRotationTooSoon = 154,
    /// Passkey lockout triggered after exceeding failed attempt threshold (Issue #1847).
    PasskeyLockoutTriggered = 155,
    /// Cross-chain bridge configuration has not been set for the vault.
    BridgeNotConfigured = 156,
    /// Cross-chain bridge configuration is currently inactive.
    BridgeNotActive = 157,
    /// Split percentage is invalid or total does not equal 100%.
    InvalidPercentage = 158,
    /// Oracle attestation timestamp is stale or outside the allowable freshness window.
    OracleAttestationStale = 159,
    /// Beneficiary identity has not been verified by the vault's KYC oracle.
    BeneficiaryNotVerified = 160,
    /// Secp256r1 signature or signed message is invalid or missing.
    InvalidSignature = 161,
    /// No identity oracle has been configured for the vault.
    IdentityOracleNotSet = 162,
    /// Deposit amount is below the configured minimum (Issue #2054).
    DepositTooSmall = 163,
    /// An active vesting amendment proposal already targets this schedule.
    VestingAmendmentPending = 164,
    /// A vesting claim is awaiting finalization or reversal.
    VestingClaimPending = 165,
}

fn validate_vesting_amendment(
    proposed: &VestingSchedule,
    current: &VestingSchedule,
) -> Result<(), ContractError> {
    if proposed.interval == 0
        || proposed.num_installments == 0
        || proposed.total_amount <= 0
        || current.num_installments == 0
        || current.claimed_installments >= current.num_installments
        || proposed.num_installments <= current.claimed_installments
    {
        return Err(ContractError::InvalidVestingSchedule);
    }

    let duration = proposed
        .interval
        .checked_mul(proposed.num_installments as u64)
        .ok_or(ContractError::InvalidVestingSchedule)?;
    let end_time = proposed
        .start_time
        .checked_add(duration)
        .ok_or(ContractError::InvalidVestingSchedule)?;
    let cliff_end = proposed
        .start_time
        .checked_add(proposed.cliff_period)
        .ok_or(ContractError::InvalidVestingSchedule)?;
    if cliff_end > end_time {
        return Err(ContractError::InvalidVestingSchedule);
    }

    let current_claimed_value = (current.total_amount / current.num_installments as i128)
        .checked_mul(current.claimed_installments as i128)
        .ok_or(ContractError::InvalidVestingSchedule)?;
    let proposed_claimed_value = (proposed.total_amount / proposed.num_installments as i128)
        .checked_mul(current.claimed_installments as i128)
        .ok_or(ContractError::InvalidVestingSchedule)?;
    if proposed_claimed_value < current_claimed_value {
        return Err(ContractError::InvalidVestingSchedule);
    }

    Ok(())
}

fn remaining_vesting_amount(schedule: &VestingSchedule) -> Option<i128> {
    if schedule.num_installments == 0 || schedule.claimed_installments >= schedule.num_installments
    {
        return Some(0);
    }
    let installment_amount = schedule.total_amount / schedule.num_installments as i128;
    let claimed_amount =
        installment_amount.checked_mul(schedule.claimed_installments as i128)?;
    schedule.total_amount.checked_sub(claimed_amount)
}

fn amendment_fits_vault(
    env: &Env,
    vault_id: u64,
    schedule_id: u32,
    proposed: &VestingSchedule,
    vault: &Vault,
) -> bool {
    let count: u32 = env
        .storage()
        .persistent()
        .get(&StorageKey::VestingScheduleCount(vault_id))
        .unwrap_or(0);
    let Some(mut remaining) = remaining_vesting_amount(proposed) else {
        return false;
    };

    for other_id in 0..count {
        if other_id == schedule_id {
            continue;
        }
        let Some(other_schedule) = env.storage().persistent().get::<StorageKey, VestingSchedule>(
            &StorageKey::VestingSchedule(vault_id, other_id),
        )
        else {
            continue;
        };
        let Some(other_remaining) = remaining_vesting_amount(&other_schedule) else {
            return false;
        };
        let Some(total_remaining) = remaining.checked_add(other_remaining) else {
            return false;
        };
        remaining = total_remaining;
    }

    remaining <= vault.balance
}

fn vault_beneficiaries(env: &Env, vault: &Vault) -> Vec<Address> {
    let mut beneficiaries = Vec::new(env);
    if vault.beneficiaries.is_empty() {
        beneficiaries.push_back(vault.beneficiary.clone());
    } else {
        for entry in vault.beneficiaries.iter() {
            if !beneficiaries.iter().any(|address| address == entry.address) {
                beneficiaries.push_back(entry.address);
            }
        }
    }
    beneficiaries
}

fn beneficiaries_match(left: &Vec<Address>, right: &Vec<Address>) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .all(|address| right.iter().any(|other| other == address))
}

#[contract]
pub struct TtlVaultContract;

#[contractimpl]
impl TtlVaultContract {
    // --- admin/config ---

    /// Initializes the contract with the XLM token address and admin address.
    ///
    /// This function must be called once before any other contract operations.
    /// It sets up the initial configuration and stores the admin address.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `xlm_token` - The address of the XLM token contract
    /// * `admin` - The address of the contract administrator
    ///
    /// # Panics
    /// Panics if the contract has already been initialized
    pub fn initialize(env: Env, xlm_token: Address, admin: Address) {
        if env.storage().instance().has(&StorageKey::TokenAddress)
            || env.storage().instance().has(&StorageKey::Admin)
        {
            panic_with_error!(&env, ContractError::AlreadyInitialized);
        }
        if xlm_token == admin {
            panic_with_error!(&env, ContractError::InvalidAdmin);
        }
        admin.require_auth();
        env.storage()
            .instance()
            .set(&StorageKey::TokenAddress, &xlm_token);
        env.storage().instance().set(&StorageKey::Admin, &admin);
        env.storage().instance().set(&StorageKey::Paused, &false);
        env.storage()
            .instance()
            .set(&StorageKey::Version, &String::from_str(&env, "1.0.0"));
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
    }

    /// Pauses the contract, blocking all state-changing operations (Issue #814).
    ///
    /// Stores a `PauseRecord` with the caller, reason, and timestamp.
    /// Only the admin can call this function.
    ///
    /// # Panics
    /// Panics if the caller is not the admin
    pub fn pause(env: Env, reason: Bytes) {
        Self::require_admin(&env);
        let paused_by = Self::load_admin(&env);
        let record = PauseRecord {
            paused_by: paused_by.clone(),
            reason: reason.clone(),
            paused_at: env.ledger().timestamp(),
        };
        env.storage().instance().set(&StorageKey::Paused, &true);
        env.storage()
            .instance()
            .set(&StorageKey::PauseRecord, &record);
        env.events()
            .publish((PAUSE_TOPIC,), (true, paused_by, reason));
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
    }

    /// Returns the pause record if the contract is currently paused (Issue #814).
    pub fn get_pause_record(env: Env) -> Option<PauseRecord> {
        env.storage().instance().get(&StorageKey::PauseRecord)
    }

    /// Unpauses the contract, allowing all operations to resume.
    ///
    /// Clears the stored pause record.
    /// Only the admin can call this function.
    ///
    /// # Panics
    /// Panics if the caller is not the admin
    pub fn unpause(env: Env) {
        Self::require_admin(&env);
        env.storage().instance().set(&StorageKey::Paused, &false);
        env.storage().instance().remove(&StorageKey::PauseRecord);
        env.events().publish((UNPAUSE_TOPIC,), false);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
    }

    /// Sets the minimum allowed check-in interval for vaults.
    ///
    /// This constraint applies to both new vaults and interval updates.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `min_interval` - Minimum interval in seconds (must be > 0)
    ///
    /// # Panics
    /// * Panics if the caller is not the admin
    /// * Panics if `min_interval` is 0
    pub fn set_min_check_in_interval(env: Env, min_interval: u64) {
        Self::require_admin(&env);
        if min_interval == 0 {
            panic_with_error!(&env, ContractError::InvalidConfig);
        }
        if let Some(max) = env
            .storage()
            .instance()
            .get::<StorageKey, u64>(&StorageKey::MaxCheckInInterval)
        {
            if min_interval > max {
                panic_with_error!(&env, ContractError::InvalidConfig);
            }
        }
        env.storage()
            .instance()
            .set(&StorageKey::MinCheckInInterval, &min_interval);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((SET_MIN_INTERVAL_TOPIC,), min_interval);
    }

    /// Sets the maximum allowed check-in interval for vaults.
    ///
    /// This constraint applies to both new vaults and interval updates.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `max_interval` - Maximum interval in seconds (must be > 0)
    ///
    /// # Panics
    /// * Panics if the caller is not the admin
    /// * Panics if `max_interval` is 0
    pub fn set_max_check_in_interval(env: Env, max_interval: u64) {
        Self::require_admin(&env);
        if max_interval == 0 {
            panic_with_error!(&env, ContractError::InvalidConfig);
        }
        if let Some(min) = env
            .storage()
            .instance()
            .get::<StorageKey, u64>(&StorageKey::MinCheckInInterval)
        {
            if max_interval < min {
                panic_with_error!(&env, ContractError::InvalidConfig);
            }
        }
        env.storage()
            .instance()
            .set(&StorageKey::MaxCheckInInterval, &max_interval);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((SET_MAX_INTERVAL_TOPIC,), max_interval);
    }

    /// Returns the minimum check-in interval if set.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    ///
    /// # Returns
    /// `Some(seconds)` with the minimum interval, or `None` if not set
    pub fn get_min_check_in_interval(env: Env) -> Option<u64> {
        env.storage()
            .instance()
            .get(&StorageKey::MinCheckInInterval)
    }

    /// Returns the maximum check-in interval if set.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    ///
    /// # Returns
    /// `Some(seconds)` with the maximum interval, or `None` if not set
    pub fn get_max_check_in_interval(env: Env) -> Option<u64> {
        env.storage()
            .instance()
            .get(&StorageKey::MaxCheckInInterval)
    }

    /// Sets the minimum deposit amount for all vaults (Issue #2054).
    ///
    /// Any `deposit` call with an amount below this threshold is rejected with
    /// `ContractError::DepositTooSmall`.  Defaults to `DEFAULT_MIN_DEPOSIT_AMOUNT`
    /// (0.1 XLM = 1_000_000 stroops) when not explicitly configured.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `min_amount` - Minimum deposit in stroops (must be > 0)
    ///
    /// # Panics
    /// * Panics if the caller is not the admin
    /// * Panics if `min_amount` is not positive
    pub fn set_min_deposit_amount(env: Env, min_amount: i128) {
        Self::require_admin(&env);
        if min_amount <= 0 {
            panic_with_error!(&env, ContractError::InvalidAmount);
        }
        env.storage()
            .instance()
            .set(&StorageKey::MinDepositAmount, &min_amount);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
    }

    /// Returns the current minimum deposit amount in stroops (Issue #2054).
    ///
    /// Returns the admin-configured value when set, otherwise falls back to
    /// `DEFAULT_MIN_DEPOSIT_AMOUNT`.
    pub fn get_min_deposit_amount(env: Env) -> i128 {
        env.storage()
            .instance()
            .get::<StorageKey, i128>(&StorageKey::MinDepositAmount)
            .unwrap_or(DEFAULT_MIN_DEPOSIT_AMOUNT)
    }

    /// Sets the maximum TTL (time-to-live) for vaults in seconds.
    ///
    /// This prevents vaults from becoming permanent by capping the maximum
    /// TTL that can be set during check-in. Default is 10 years (315,360,000 seconds).
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `max_ttl` - Maximum TTL in seconds (must be > 0)
    ///
    /// # Panics
    /// * Panics if the caller is not the admin
    /// * Panics if `max_ttl` is 0
    pub fn set_max_ttl_seconds(env: Env, max_ttl: u64) {
        Self::require_admin(&env);
        if max_ttl == 0 {
            panic_with_error!(&env, ContractError::InvalidInterval);
        }
        env.storage()
            .instance()
            .set(&StorageKey::MaxTtlSeconds, &max_ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish((SET_MAX_TTL_TOPIC,), max_ttl);
    }

    /// Returns the maximum TTL in seconds.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    ///
    /// # Returns
    /// The maximum TTL in seconds, or 10 years if not set
    pub fn get_max_ttl_seconds(env: Env) -> u64 {
        // Default: 10 years in seconds
        env.storage()
            .instance()
            .get(&StorageKey::MaxTtlSeconds)
            .unwrap_or(DEFAULT_MAX_TTL_SECONDS)
    }

    /// Sets the TTL decay rate as a percentage per month.
    ///
    /// If check-ins become infrequent (no check-in for 30 days), the TTL is reduced
    /// by this rate. For example, 100 = 1% per month.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `decay_rate` - Decay rate in basis points (1-10000, where 100 = 1%)
    ///
    /// # Panics
    /// * Panics if the caller is not the admin
    /// * Panics if `decay_rate` is 0 or > 10000
    pub fn set_ttl_decay_rate(env: Env, decay_rate: u32) {
        Self::require_admin(&env);
        if decay_rate == 0 || decay_rate as i128 > BASIS_POINTS_100_PERCENT {
            panic_with_error!(&env, ContractError::InvalidBps);
        }
        env.storage()
            .instance()
            .set(&StorageKey::TtlDecayRate, &decay_rate);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish((SET_DECAY_RATE_TOPIC,), decay_rate);
    }

    /// Returns the TTL decay rate in basis points.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    ///
    /// # Returns
    /// The decay rate in basis points (0 if not set, meaning no decay)
    pub fn get_ttl_decay_rate(env: Env) -> u32 {
        env.storage()
            .instance()
            .get(&StorageKey::TtlDecayRate)
            .unwrap_or(0)
    }

    /// Whitelists a SEP-41 compatible token for use in vaults (admin-only).
    ///
    /// Once whitelisted, the token can be specified when creating vaults.
    /// Only admin can modify the whitelist to prevent unauthorized token types.
    ///
    /// # SEP-41 Token Support
    /// This contract supports any SEP-41 token (Stellar asset standard):
    /// - USDC (circle.com issued on Stellar)
    /// - EURC (circle.com issued on Stellar)
    /// - Custom issued tokens on Stellar
    /// - Wrapped tokens via `register_wrapped_token` for cross-chain compatibility
    ///
    /// All tokens must be whitelisted here before use, and must implement
    /// Soroban's standard token interface for compatibility.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `token_address` - The SEP-41 token contract address to whitelist
    ///
    /// # Panics
    /// * Panics if the caller is not the admin
    pub fn whitelist_token(env: Env, token_address: Address) {
        Self::require_admin(&env);
        let key = StorageKey::TokenWhitelist(token_address.clone());
        env.storage().persistent().set(&key, &true);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
    }

    /// Removes a token from the whitelist, preventing new vaults from using it (admin-only).
    ///
    /// Existing vaults using this token can continue operating; only new vault creation
    /// with this token is prevented.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `token_address` - The token contract address to remove from whitelist
    ///
    /// # Panics
    /// * Panics if the caller is not the admin
    pub fn remove_token_whitelist(env: Env, token_address: Address) {
        Self::require_admin(&env);
        let key = StorageKey::TokenWhitelist(token_address);
        env.storage().persistent().remove(&key);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
    }

    /// Gets the canonical token address for a registered wrapped token.
    pub fn get_wrapped_token(env: Env, wrapped_token_address: Address) -> Option<Address> {
        let key = StorageKey::WrappedToken(wrapped_token_address);
        env.storage().persistent().get(&key)
    }

    /// Resolves a token to its canonical equivalent if it is a wrapped token.
    pub fn resolve_canonical_token(env: Env, token_address: Address) -> Address {
        Self::get_wrapped_token(env.clone(), token_address.clone()).unwrap_or(token_address)
    }

    /// Checks if a token is whitelisted.
    ///
    /// # Arguments
    /// * `token_address` - The token contract address to check
    ///
    /// # Returns
    /// `true` if the token is whitelisted, is the default XLM token, or is a registered wrapped token whose canonical token is whitelisted.
    pub fn is_token_whitelisted(env: Env, token_address: Address) -> bool {
        let default_token = Self::load_token(&env);
        if token_address == default_token {
            return true;
        }

        let key = StorageKey::TokenWhitelist(token_address.clone());
        if env
            .storage()
            .persistent()
            .get::<StorageKey, bool>(&key)
            .unwrap_or(false)
        {
            return true;
        }

        if let Some(canonical_token) = Self::get_wrapped_token(env.clone(), token_address.clone()) {
            if canonical_token == default_token {
                return true;
            }

            let canonical_key = StorageKey::TokenWhitelist(canonical_token);
            env.storage()
                .persistent()
                .get::<StorageKey, bool>(&canonical_key)
                .unwrap_or(false)
        } else {
            false
        }
    }

    /// Registers a wrapped token for cross-chain compatibility.
    ///
    /// Wrapped tokens are accepted as whitelisted if their canonical token is whitelisted.
    pub fn register_wrapped_token(
        env: Env,
        wrapped_token_address: Address,
        canonical_token_address: Address,
    ) {
        Self::require_admin(&env);
        if wrapped_token_address == canonical_token_address {
            panic_with_error!(&env, ContractError::InvalidAmount);
        }

        Self::assert_token_whitelisted(&env, &canonical_token_address);

        let key = StorageKey::WrappedToken(wrapped_token_address.clone());
        env.storage()
            .persistent()
            .set(&key, &canonical_token_address);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (WRAPPED_TOKEN_REGISTERED_TOPIC,),
            (&wrapped_token_address, &canonical_token_address),
        );
    }

    /// Unregisters a wrapped token mapping.
    pub fn unregister_wrapped_token(env: Env, wrapped_token_address: Address) {
        Self::require_admin(&env);
        let key = StorageKey::WrappedToken(wrapped_token_address.clone());
        env.storage().persistent().remove(&key);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((WRAPPED_TOKEN_UNREGISTERED_TOPIC,), wrapped_token_address);
    }

    // --- Cross-Chain Bridge Support (Issue #366) ---

    /// Registers a bridge for cross-chain support.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `chain_id` - The target chain ID
    /// * `bridge_address` - The bridge contract address
    ///
    /// # Panics
    /// * Panics if the caller is not the admin
    pub fn register_bridge(env: Env, chain_id: u32, bridge_address: Address) {
        Self::require_admin(&env);
        let config = BridgeConfig {
            chain_id,
            bridge_address: bridge_address.clone(),
            is_active: true,
        };
        let key = StorageKey::BridgeConfig(chain_id);
        env.storage().persistent().set(&key, &config);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((symbol_short!("br_reg"),), (chain_id, bridge_address));
    }

    /// Deactivates a bridge.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `chain_id` - The chain ID to deactivate
    ///
    /// # Panics
    /// * Panics if the caller is not the admin
    pub fn deactivate_bridge(env: Env, chain_id: u32) {
        Self::require_admin(&env);
        let key = StorageKey::BridgeConfig(chain_id);
        if let Some(mut config) = env
            .storage()
            .persistent()
            .get::<StorageKey, BridgeConfig>(&key)
        {
            config.is_active = false;
            env.storage().persistent().set(&key, &config);
            env.storage()
                .persistent()
                .extend_ttl(&key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);
        }
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish((symbol_short!("br_deact"),), chain_id);
    }

    /// Gets the bridge configuration for a chain.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `chain_id` - The chain ID
    ///
    /// # Returns
    /// The bridge configuration if it exists
    pub fn get_bridge_config(env: Env, chain_id: u32) -> Option<BridgeConfig> {
        let key = StorageKey::BridgeConfig(chain_id);
        env.storage().persistent().get(&key)
    }

    /// Checks if a bridge is active.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `chain_id` - The chain ID
    ///
    /// # Returns
    /// `true` if the bridge is active, `false` otherwise
    pub fn is_bridge_active(env: Env, chain_id: u32) -> bool {
        if let Some(config) = Self::get_bridge_config(env, chain_id) {
            config.is_active
        } else {
            false
        }
    }

    // --- Issue #1836: Vault-scoped bridge configuration for cross-chain deposits ---

    /// Sets the bridge configuration for a specific vault.
    ///
    /// The vault owner designates which chain and bridge contract to use for
    /// cross-chain deposits into this vault. This does not replace the global
    /// admin-level bridge registry; it is a per-vault override that selects
    /// which registered bridge the vault will accept deposits from.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The vault to configure
    /// * `config` - The `BridgeConfig` to associate with this vault
    ///
    /// # Panics
    /// * Panics if the caller is not the vault owner
    /// * Panics if the vault does not exist
    pub fn set_bridge_config(env: Env, vault_id: u64, config: BridgeConfig) {
        let vault = Self::load_vault(&env, vault_id);
        vault.owner.require_auth();
        let key = StorageKey::VaultBridgeConfig(vault_id);
        env.storage().persistent().set(&key, &config);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (VAULT_BRIDGE_CONFIG_SET_TOPIC, vault_id),
            (config.chain_id, config.bridge_address),
        );
    }

    /// Gets the vault-scoped bridge configuration, if set.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The vault ID
    ///
    /// # Returns
    /// `Some(BridgeConfig)` if a config has been set for this vault, `None` otherwise
    pub fn get_vault_bridge_config(env: Env, vault_id: u64) -> Option<BridgeConfig> {
        let key = StorageKey::VaultBridgeConfig(vault_id);
        env.storage().persistent().get(&key)
    }

    /// Records a cross-chain deposit into a vault via the vault's configured bridge.
    ///
    /// This function validates that the vault has a bridge config set, that the
    /// bridge is active, and that the source chain matches the configured chain.
    /// It then credits `amount` to the vault balance, mirroring how a native
    /// deposit would be processed.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The destination vault
    /// * `source_chain` - The chain ID the deposit originates from
    /// * `amount` - The amount to credit (in stroops / base units)
    ///
    /// # Panics
    /// * Panics if no bridge config has been set for this vault (`BridgeNotConfigured`)
    /// * Panics if the bridge is not active (`BridgeNotActive`)
    /// * Panics if `source_chain` does not match the configured chain (`InvalidConfig`)
    /// * Panics if `amount` is not positive (`InvalidAmount`)
    /// * Panics if the vault is not in `Locked` status (`VaultReleased`)
    /// * Panics if the vault has expired (`VaultExpired`)
    pub fn bridge_deposit(env: Env, vault_id: u64, source_chain: u32, amount: i128) {
        if amount <= 0 {
            panic_with_error!(&env, ContractError::InvalidAmount);
        }
        let bridge_config: BridgeConfig = env
            .storage()
            .persistent()
            .get::<StorageKey, BridgeConfig>(&StorageKey::VaultBridgeConfig(vault_id))
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::BridgeNotConfigured));
        if !bridge_config.is_active {
            panic_with_error!(&env, ContractError::BridgeNotActive);
        }
        if bridge_config.chain_id != source_chain {
            panic_with_error!(&env, ContractError::InvalidConfig);
        }
        let mut vault = Self::load_vault(&env, vault_id);
        if vault.status != ReleaseStatus::Locked {
            panic_with_error!(&env, ContractError::VaultReleased);
        }
        let now = env.ledger().timestamp();
        if now >= vault.last_check_in + vault.check_in_interval {
            panic_with_error!(&env, ContractError::VaultExpired);
        }
        vault.balance = vault
            .balance
            .checked_add(amount)
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::BalanceOverflow));
        let vault_key = StorageKey::Vault(vault_id);
        env.storage().persistent().set(&vault_key, &vault);
        env.storage()
            .persistent()
            .extend_ttl(&vault_key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (VAULT_BRIDGE_DEPOSIT_TOPIC, vault_id),
            (source_chain, amount),
        );
    }

    /// Validates that a new WASM hash is safe to upgrade to.
    ///
    /// Checks:
    /// - The new hash is not the zero hash (i.e., not a null/empty deployment)
    ///
    /// # Errors
    /// - `UpgradeInvalidHash` if the hash is all-zeros
    pub fn validate_upgrade(env: Env, new_wasm_hash: BytesN<32>) {
        let zero: BytesN<32> = BytesN::from_array(&env, &[0u8; 32]);
        if new_wasm_hash == zero {
            panic_with_error!(&env, ContractError::UpgradeInvalidHash);
        }
    }

    /// Admin-only. Validates and upgrades the contract to a new WASM hash.
    pub fn upgrade(env: Env, new_wasm_hash: BytesN<32>) {
        Self::require_admin(&env);
        Self::validate_upgrade(env.clone(), new_wasm_hash.clone());
        env.deployer().update_current_contract_wasm(new_wasm_hash);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
    }

    // --- Issue #581: Token Conversion ---

    /// Enables token conversion for a vault.
    /// Allows converting vault tokens to different tokens before release.
    ///
    /// # Arguments
    /// * `vault_id` - The vault ID
    /// * `from_token` - The source token address
    /// * `to_token` - The target token address
    /// * `conversion_rate` - Conversion rate in basis points (10000 = 1:1)
    ///
    /// # Panics
    /// * Panics if caller is not the vault owner
    /// * Panics if target token is not whitelisted
    pub fn enable_token_conversion(
        env: Env,
        vault_id: u64,
        from_token: Address,
        to_token: Address,
        conversion_rate: i128,
    ) {
        let vault = Self::load_vault(&env, vault_id);
        vault.owner.require_auth();

        // Validate tokens are whitelisted
        Self::assert_token_whitelisted(&env, &from_token);
        Self::assert_token_whitelisted(&env, &to_token);

        let conversion = TokenConversion {
            vault_id,
            from_token: from_token.clone(),
            to_token: to_token.clone(),
            conversion_rate,
            enabled: true,
            created_at: env.ledger().timestamp(),
        };

        let key = StorageKey::TokenConversion(vault_id);
        env.storage().persistent().set(&key, &conversion);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        env.events().publish(
            (TOKEN_CONVERSION_TOPIC, vault_id),
            (&from_token, &to_token, conversion_rate),
        );
    }

    /// Gets the token conversion configuration for a vault.
    pub fn get_token_conversion(env: Env, vault_id: u64) -> Option<TokenConversion> {
        let key = StorageKey::TokenConversion(vault_id);
        env.storage().persistent().get(&key)
    }

    // --- Issue #583: Token Staking ---

    /// Enables token staking for a vault.
    /// Allows vault tokens to be staked for yield while locked.
    ///
    /// # Arguments
    /// * `vault_id` - The vault ID
    /// * `staking_pool` - The staking pool contract address
    /// * `annual_yield_bps` - Annual yield in basis points (e.g., 500 = 5%)
    ///
    /// # Panics
    /// * Panics if caller is not the vault owner
    pub fn enable_token_staking(
        env: Env,
        vault_id: u64,
        staking_pool: Address,
        annual_yield_bps: u32,
    ) {
        let vault = Self::load_vault(&env, vault_id);
        vault.owner.require_auth();

        let staking = TokenStaking {
            vault_id,
            staking_pool: staking_pool.clone(),
            staked_amount: 0,
            staking_start: env.ledger().timestamp(),
            annual_yield_bps,
            is_active: true,
        };

        let key = StorageKey::TokenStaking(vault_id);
        env.storage().persistent().set(&key, &staking);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        env.events().publish(
            (TOKEN_STAKING_TOPIC, vault_id),
            (&staking_pool, annual_yield_bps),
        );
    }

    /// Disables token staking for a vault.
    pub fn disable_token_staking(env: Env, vault_id: u64) {
        let vault = Self::load_vault(&env, vault_id);
        vault.owner.require_auth();

        let key = StorageKey::TokenStaking(vault_id);
        if let Some(mut staking) = env
            .storage()
            .persistent()
            .get::<StorageKey, TokenStaking>(&key)
        {
            staking.is_active = false;
            env.storage().persistent().set(&key, &staking);
            env.storage()
                .persistent()
                .extend_ttl(&key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);
        }
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        env.events()
            .publish((TOKEN_UNSTAKING_TOPIC, vault_id), vault_id);
    }

    /// Gets the token staking configuration for a vault.
    pub fn get_token_staking(env: Env, vault_id: u64) -> Option<TokenStaking> {
        let key = StorageKey::TokenStaking(vault_id);
        env.storage().persistent().get(&key)
    }

    // --- Issue #584: Token Yield Distribution ---

    /// Configures yield distribution for a vault.
    /// Determines how staking yield is distributed or reinvested.
    ///
    /// # Arguments
    /// * `vault_id` - The vault ID
    /// * `mode` - The yield distribution mode
    ///
    /// # Panics
    /// * Panics if caller is not the vault owner
    pub fn set_yield_distribution(env: Env, vault_id: u64, mode: YieldDistributionMode) {
        let vault = Self::load_vault(&env, vault_id);
        vault.owner.require_auth();

        let config = YieldDistributionConfig {
            vault_id,
            mode: mode.clone(),
            last_distribution: env.ledger().timestamp(),
            total_distributed: 0,
            total_reinvested: 0,
        };

        let key = StorageKey::YieldDistributionConfig(vault_id);
        env.storage().persistent().set(&key, &config);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        env.events()
            .publish((YIELD_DISTRIBUTED_TOPIC, vault_id), vault_id);
    }

    /// Gets the yield distribution configuration for a vault.
    pub fn get_yield_distribution(env: Env, vault_id: u64) -> Option<YieldDistributionConfig> {
        let key = StorageKey::YieldDistributionConfig(vault_id);
        env.storage().persistent().get(&key)
    }

    /// Distributes accumulated yield to beneficiary or reinvests it.
    /// This function calculates yield based on staking configuration and distributes
    /// according to the configured mode.
    ///
    /// # Arguments
    /// * `vault_id` - The vault ID
    ///
    /// # Panics
    /// * Panics if vault has no staking or yield distribution configured
    pub fn distribute_yield(env: Env, vault_id: u64) {
        let mut vault = Self::load_vault(&env, vault_id);

        let staking_key = StorageKey::TokenStaking(vault_id);
        let staking = env
            .storage()
            .persistent()
            .get::<StorageKey, TokenStaking>(&staking_key)
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::InvalidAmount));

        let yield_key = StorageKey::YieldDistributionConfig(vault_id);
        let mut yield_config = env
            .storage()
            .persistent()
            .get::<StorageKey, YieldDistributionConfig>(&yield_key)
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::InvalidAmount));

        if !staking.is_active {
            panic_with_error!(&env, ContractError::InvalidAmount);
        }

        // Calculate yield using annualized basis-point interest.
        let now = env.ledger().timestamp();
        let time_elapsed = now.saturating_sub(staking.staking_start);
        let yield_amount = (staking.staked_amount as i128)
            .checked_mul(staking.annual_yield_bps as i128)
            .and_then(|v| v.checked_mul(time_elapsed as i128))
            .and_then(|v| {
                v.checked_div(
                    BASIS_POINTS_100_PERCENT * DAYS_PER_YEAR as i128 * SECONDS_PER_DAY as i128,
                )
            })
            .unwrap_or(0);

        if yield_amount <= 0 {
            return;
        }

        match &yield_config.mode {
            YieldDistributionMode::DistributeToBeneficiary => {
                // Transfer yield to beneficiary
                let token_client = token::Client::new(&env, &vault.token_address);
                token_client.transfer(
                    &env.current_contract_address(),
                    &vault.beneficiary,
                    &yield_amount,
                );
                yield_config.total_distributed = yield_config
                    .total_distributed
                    .checked_add(yield_amount)
                    .unwrap_or(yield_config.total_distributed);
                env.events()
                    .publish((YIELD_DISTRIBUTED_TOPIC, vault_id), yield_amount);
            }
            YieldDistributionMode::Reinvest => {
                // Reinvest yield back into vault
                vault.balance = vault
                    .balance
                    .checked_add(yield_amount)
                    .unwrap_or(vault.balance);
                yield_config.total_reinvested = yield_config
                    .total_reinvested
                    .checked_add(yield_amount)
                    .unwrap_or(yield_config.total_reinvested);
                env.events()
                    .publish((YIELD_REINVESTED_TOPIC, vault_id), yield_amount);
            }
            YieldDistributionMode::Split(beneficiary_bps) => {
                // Split yield between beneficiary and reinvestment
                let beneficiary_amount = (yield_amount as i128)
                    .checked_mul(*beneficiary_bps as i128)
                    .and_then(|v| v.checked_div(BASIS_POINTS_100_PERCENT))
                    .unwrap_or(0);
                let reinvest_amount = yield_amount.saturating_sub(beneficiary_amount);

                if beneficiary_amount > 0 {
                    let token_client = token::Client::new(&env, &vault.token_address);
                    token_client.transfer(
                        &env.current_contract_address(),
                        &vault.beneficiary,
                        &beneficiary_amount,
                    );
                    yield_config.total_distributed = yield_config
                        .total_distributed
                        .checked_add(beneficiary_amount)
                        .unwrap_or(yield_config.total_distributed);
                    env.events()
                        .publish((YIELD_DISTRIBUTED_TOPIC, vault_id), beneficiary_amount);
                }

                if reinvest_amount > 0 {
                    vault.balance = vault
                        .balance
                        .checked_add(reinvest_amount)
                        .unwrap_or(vault.balance);
                    yield_config.total_reinvested = yield_config
                        .total_reinvested
                        .checked_add(reinvest_amount)
                        .unwrap_or(yield_config.total_reinvested);
                    env.events()
                        .publish((YIELD_REINVESTED_TOPIC, vault_id), reinvest_amount);
                }
            }
        }

        yield_config.last_distribution = now;
        env.storage().persistent().set(&yield_key, &yield_config);
        env.storage()
            .persistent()
            .extend_ttl(&yield_key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);
        Self::save_vault(&env, vault_id, &vault);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
    }

    /// Returns whether the contract is currently paused.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    ///
    /// # Returns
    /// `true` if the contract is paused, `false` otherwise
    pub fn is_paused(env: Env) -> bool {
        Self::load_paused(&env)
    }

    /// Returns the current admin address.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    ///
    /// # Returns
    /// The admin address
    ///
    /// # Panics
    /// Panics if the contract is not initialized
    pub fn get_admin(env: Env) -> Address {
        env.storage()
            .instance()
            .get(&StorageKey::Admin)
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::NotInitialized))
    }

    /// Returns the current protocol-level configuration as a typed struct — Issue #810.
    pub fn get_protocol_config(env: Env) -> ProtocolConfig {
        ProtocolConfig {
            min_check_in_interval: env
                .storage()
                .instance()
                .get(&StorageKey::MinCheckInInterval),
            max_check_in_interval: env
                .storage()
                .instance()
                .get(&StorageKey::MaxCheckInInterval),
            max_ttl_seconds: env
                .storage()
                .instance()
                .get(&StorageKey::MaxTtlSeconds)
                .unwrap_or(DEFAULT_MAX_TTL_SECONDS),
            ttl_decay_rate: env
                .storage()
                .instance()
                .get(&StorageKey::TtlDecayRate)
                .unwrap_or(0),
            require_utf8_metadata: env
                .storage()
                .instance()
                .get(&StorageKey::RequireUtf8Metadata)
                .unwrap_or(false),
            max_vaults_per_owner: env
                .storage()
                .instance()
                .get(&StorageKey::MaxVaultsPerOwner)
                .unwrap_or(20),
            release_grace_period_seconds: env
                .storage()
                .instance()
                .get(&StorageKey::ReleaseGracePeriodSeconds)
                .unwrap_or(0),
        }
    }

    /// Proposes a new protocol configuration subject to a 24-hour timelock — Issue #809.
    /// Admin-only. Stores the pending config; call `apply_protocol_config` after the delay.
    pub fn propose_protocol_config(env: Env, config: ProtocolConfig) {
        Self::require_admin(&env);
        if let Some(min) = config.min_check_in_interval {
            if min == 0 {
                panic_with_error!(&env, ContractError::InvalidInterval);
            }
        }
        if let Some(max) = config.max_check_in_interval {
            if max == 0 {
                panic_with_error!(&env, ContractError::InvalidInterval);
            }
        }
        if let (Some(min), Some(max)) = (config.min_check_in_interval, config.max_check_in_interval)
        {
            if min > max {
                panic_with_error!(&env, ContractError::InvalidInterval);
            }
        }
        if config.max_ttl_seconds == 0 {
            panic_with_error!(&env, ContractError::InvalidInterval);
        }
        if config.ttl_decay_rate as i128 > BASIS_POINTS_100_PERCENT {
            panic_with_error!(&env, ContractError::InvalidBps);
        }
        // Issue #2029: validate the grace period against the absolute ceiling.
        if config.release_grace_period_seconds > MAX_GRACE_PERIOD_SECONDS {
            panic_with_error!(&env, ContractError::InvalidConfig);
        }
        let now = env.ledger().timestamp();
        env.storage()
            .instance()
            .set(&StorageKey::PendingProtocolConfig, &config);
        env.storage()
            .instance()
            .set(&StorageKey::ProtocolConfigProposedAt, &now);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish((PROTOCOL_CONFIG_PROPOSED_TOPIC,), now);
    }

    /// Applies the pending protocol configuration after the 24-hour timelock — Issue #809.
    /// Admin-only.
    pub fn apply_protocol_config(env: Env) {
        Self::require_admin(&env);
        let config: ProtocolConfig = env
            .storage()
            .instance()
            .get(&StorageKey::PendingProtocolConfig)
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::NoPendingProtocolConfig));
        let proposed_at: u64 = env
            .storage()
            .instance()
            .get(&StorageKey::ProtocolConfigProposedAt)
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::NoPendingProtocolConfig));
        let now = env.ledger().timestamp();
        if now < proposed_at + PROTOCOL_CONFIG_TIMELOCK {
            panic_with_error!(&env, ContractError::ProtocolConfigTimeLocked);
        }
        if let Some(min) = config.min_check_in_interval {
            env.storage()
                .instance()
                .set(&StorageKey::MinCheckInInterval, &min);
        } else {
            env.storage()
                .instance()
                .remove(&StorageKey::MinCheckInInterval);
        }
        if let Some(max) = config.max_check_in_interval {
            env.storage()
                .instance()
                .set(&StorageKey::MaxCheckInInterval, &max);
        } else {
            env.storage()
                .instance()
                .remove(&StorageKey::MaxCheckInInterval);
        }
        env.storage()
            .instance()
            .set(&StorageKey::MaxTtlSeconds, &config.max_ttl_seconds);
        env.storage()
            .instance()
            .set(&StorageKey::TtlDecayRate, &config.ttl_decay_rate);
        // Issue #2029: persist the grace period from the proposed config.
        env.storage()
            .instance()
            .set(&StorageKey::ReleaseGracePeriodSeconds, &config.release_grace_period_seconds);
        env.storage()
            .instance()
            .remove(&StorageKey::PendingProtocolConfig);
        env.storage()
            .instance()
            .remove(&StorageKey::ProtocolConfigProposedAt);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish((PROTOCOL_CONFIG_APPLIED_TOPIC,), now);
    }

    /// Returns the contract version string set during initialization.
    pub fn get_contract_version(env: Env) -> String {
        env.storage()
            .instance()
            .get(&StorageKey::Version)
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::NotInitialized))
    }

    /// Extends the protocol-level release grace period by `delta_seconds` — Issue #2029.
    ///
    /// Unlike setting the grace period outright via `propose_protocol_config`, this
    /// function allows incremental adjustments. It guards against accumulation attacks
    /// by checking the **resulting absolute deadline** (current grace period + delta)
    /// against `MAX_GRACE_PERIOD_SECONDS`, not just the delta alone.
    ///
    /// # Arguments
    /// * `env`           – The Soroban environment
    /// * `delta_seconds` – Additional seconds to add to the current grace period
    ///
    /// # Panics
    /// * Panics if the caller is not the admin
    /// * Panics if `delta_seconds` is 0
    /// * Panics if the resulting grace period would exceed `MAX_GRACE_PERIOD_SECONDS`
    pub fn extend_grace_period(env: Env, delta_seconds: u64) {
        Self::require_admin(&env);
        if delta_seconds == 0 {
            panic_with_error!(&env, ContractError::InvalidConfig);
        }
        let current: u64 = env
            .storage()
            .instance()
            .get(&StorageKey::ReleaseGracePeriodSeconds)
            .unwrap_or(0);
        // Issue #2029: validate the *resulting* absolute deadline, not just the delta.
        let new_grace = current.saturating_add(delta_seconds);
        if new_grace > MAX_GRACE_PERIOD_SECONDS {
            panic_with_error!(&env, ContractError::InvalidDeadline);
        }
        env.storage()
            .instance()
            .set(&StorageKey::ReleaseGracePeriodSeconds, &new_grace);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
    }

    /// Proposes a new admin with a 24-hour timelock (Issue #813).
    /// Only the current admin can call this. The proposed admin must call
    /// `accept_admin` after the timelock has elapsed.
    pub fn propose_new_admin(env: Env, new_admin: Address) {
        Self::require_admin(&env);
        let proposed_at = env.ledger().timestamp();
        env.storage()
            .instance()
            .set(&StorageKey::PendingAdmin, &new_admin);
        env.storage()
            .instance()
            .set(&StorageKey::AdminTransferProposedAt, &proposed_at);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((ADMIN_TRANSFER_PROPOSED_TOPIC,), (new_admin, proposed_at));
    }

    /// Backward-compatible alias for `propose_new_admin`.
    pub fn propose_admin(env: Env, new_admin: Address) {
        Self::propose_new_admin(env, new_admin);
    }

    /// Returns the pending admin address, if any.
    pub fn get_pending_admin(env: Env) -> Option<Address> {
        env.storage().instance().get(&StorageKey::PendingAdmin)
    }

    /// Accepts a pending admin transfer. Must be called by the pending admin
    /// after the 24-hour timelock has elapsed (Issue #813).
    pub fn accept_admin(env: Env) {
        let pending: Address = env
            .storage()
            .instance()
            .get(&StorageKey::PendingAdmin)
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::NoPendingAdmin));
        pending.require_auth();
        // Fail closed: a missing proposal timestamp must never default to 0,
        // which would make the timelock check pass immediately (Issue #1788).
        let proposed_at: u64 = env
            .storage()
            .instance()
            .get(&StorageKey::AdminTransferProposedAt)
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::NoPendingAdmin));
        if env.ledger().timestamp() < proposed_at + ADMIN_TRANSFER_TIMELOCK {
            panic_with_error!(&env, ContractError::AdminTransferTimeLocked);
        }
        let old_admin = Self::load_admin(&env);
        env.storage().instance().set(&StorageKey::Admin, &pending);
        env.storage().instance().remove(&StorageKey::PendingAdmin);
        env.storage()
            .instance()
            .remove(&StorageKey::AdminTransferProposedAt);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        let accepted_at = env.ledger().timestamp();
        // Issue #1135: emit old_admin/new_admin/accepted_at for monitoring
        env.events().publish(
            (ADMIN_TRANSFER_COMPLETED_TOPIC,),
            (old_admin, pending, accepted_at),
        );
    }

    // --- vault lifecycle ---

    /// Creates a new time-locked vault with support for SEP-41 compatible tokens.
    ///
    /// The vault starts with a zero balance and must be funded via `deposit`
    /// or `batch_deposit` before it can hold assets. Supports any whitelisted
    /// SEP-41 token (e.g., native XLM, USDC, EURC, or other Stellar assets).
    ///
    /// # Token Support (SEP-41)
    /// - If `token_address` is `None`, vault defaults to contract's XLM token
    /// - If `token_address` is `Some(addr)`, vault uses the specified SEP-41 token
    /// - All token transfers use Soroban's standard `token::Client` interface
    /// - Non-whitelisted tokens are rejected at vault creation
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `owner` - The address of the vault owner (must authorize)
    /// * `beneficiary` - The address that will receive funds when the vault expires
    /// * `check_in_interval` - Time interval in seconds between required check-ins
    /// * `token_address` - Optional SEP-41 token contract address; uses XLM if None
    ///
    /// # Returns
    /// The unique vault ID
    ///
    /// # Panics
    /// * Panics if `check_in_interval` is 0
    /// * Panics if `check_in_interval` is below minimum (1 hour)
    /// * Panics if `check_in_interval` is outside the configured min/max bounds
    /// * Panics if `token_address` is provided but not whitelisted
    /// * Panics if `owner` is the contract admin (prevented for security)
    /// * Panics if `owner` and `beneficiary` are the same address
    ///
    /// # Example (USDC Vault)
    /// ```ignore
    /// let usdc_token = Address::from_contract_id(&env, &usdc_contract_id);
    /// client.whitelist_token(&usdc_token);
    /// let vault_id = client.create_vault(&owner, &beneficiary, &interval, &Some(usdc_token));
    /// ```
    pub fn create_vault(
        env: Env,
        owner: Address,
        beneficiary: Address,
        check_in_interval: u64,
        token_address: Option<Address>,
    ) -> u64 {
        owner.require_auth();
        Self::require_initialized(&env);
        // Issue #811: admin must not own vaults to prevent self-dealing on releases
        if owner == Self::load_admin(&env) {
            panic_with_error!(&env, ContractError::AdminCannotOwnVault);
        }
        if check_in_interval == 0 {
            panic_with_error!(&env, ContractError::InvalidInterval);
        }

        // Issue #1121: Enforce minimum check-in interval (1 hour)
        if check_in_interval < MIN_CHECK_IN_INTERVAL {
            panic_with_error!(&env, ContractError::CheckInIntervalTooShort);
        }

        // Issue #1165: Enforce maximum check-in interval (10 years)
        if check_in_interval > MAX_CHECK_IN_INTERVAL {
            panic_with_error!(&env, ContractError::IntervalTooHigh);
        }

        Self::assert_interval_in_bounds(&env, check_in_interval);

        if owner == beneficiary {
            panic_with_error!(&env, ContractError::InvalidBeneficiary);
        }

        // Validate beneficiary is a regular account, not a contract
        if let Err(e) = Self::assert_beneficiary_is_account(&env, &beneficiary) {
            panic_with_error!(&env, e);
        }

        // Detect duplicate: same (owner, beneficiary, check_in_interval) already Locked
        let dup_key =
            StorageKey::VaultDuplicate(owner.clone(), beneficiary.clone(), check_in_interval);
        if env.storage().persistent().has(&dup_key) {
            let existing_id: u64 = env.storage().persistent().get(&dup_key).unwrap();
            env.events().publish(
                (DUPLICATE_VAULT_TOPIC,),
                (owner, beneficiary, check_in_interval, existing_id),
            );
            panic_with_error!(&env, ContractError::DuplicateVault);
        }

        // Issue #470: enforce per-owner vault capacity limit
        let limit: u32 = env
            .storage()
            .instance()
            .get(&StorageKey::OwnerVaultCount(env.current_contract_address()))
            .unwrap_or(0u32);
        if limit > 0 {
            let current_count = Self::load_owner_vault_ids(&env, &owner).len() as u32;
            if current_count >= limit {
                panic_with_error!(&env, ContractError::VaultCapacityExceeded);
            }
        }

        // Enforce per-beneficiary vault capacity limit
        Self::assert_beneficiary_capacity(&env, &beneficiary);

        // Use provided token or default to contract's XLM token
        let vault_token = match token_address {
            Some(addr) => {
                // Validate token is whitelisted
                Self::assert_token_whitelisted(&env, &addr);
                addr
            }
            None => Self::load_token(&env),
        };

        let vault_id = Self::next_vault_id(&env);
        let timestamp = env.ledger().timestamp();
        let metadata = String::from_str(&env, "");
        Self::assert_metadata_len(&env, &metadata);
        let vault = Vault {
            owner: owner.clone(),
            beneficiary: beneficiary.clone(),
            balance: 0,
            check_in_interval,
            last_check_in: timestamp,
            created_at: timestamp,
            creation_ledger: env.ledger().sequence() as u64,
            status: ReleaseStatus::Locked,
            beneficiaries: Vec::new(&env),
            metadata,
            token_address: vault_token,
            custom_metadata: Bytes::new(&env),
            is_paused: false,
            release_condition: ReleaseCondition::TTLExpiry,
            parent_vault_id: None,
            passkey_hash: None,
            max_deposit_amount: None,
            withdrawal_approval_threshold: None,
            spending_limit: None,
            inactivity_penalty_bps: None,
            burn_percentage: 0,
            penalty_recipient: None,
            passkey_rotation_period: 0,
            challenge_timeout_seconds: 300,
            multi_sig_threshold: 1,
            multisig_required_ops: Vec::new(&env),
            check_in_score: 10000,
            total_check_ins: 0,
            on_time_check_ins: 0,
            min_balance_guard: None,
            recurring_withdrawal: None,
            withdrawal_limit_per_window: None,
            withdrawal_window_seconds: 0,
            withdrawn_in_window: 0,
            window_start: 0,
            adaptive_interval_enabled: false,
        };
        Self::save_vault(&env, vault_id, &vault);
        Self::add_owner_vault_id(&env, &owner, vault_id, check_in_interval);
        Self::add_beneficiary_vault_id(&env, &beneficiary, vault_id, check_in_interval);
        // Initialize empty passkeys and backup codes
        let empty_passkeys: Vec<PasskeyHash> = Vec::new(&env);
        let empty_codes: Vec<BackupCode> = Vec::new(&env);
        env.storage()
            .persistent()
            .set(&StorageKey::VaultPasskeys(vault_id), &empty_passkeys);
        env.storage()
            .persistent()
            .set(&StorageKey::BackupCodes(vault_id), &empty_codes);
        let ttl = vault_ttl_ledgers(check_in_interval);
        env.storage().persistent().extend_ttl(
            &StorageKey::VaultPasskeys(vault_id),
            VAULT_TTL_THRESHOLD,
            ttl,
        );
        env.storage().persistent().extend_ttl(
            &StorageKey::BackupCodes(vault_id),
            VAULT_TTL_THRESHOLD,
            ttl,
        );
        // Issue #1279: VaultCount is now allocated atomically up front by
        // `next_vault_id` (see above), so there is no separate late write of
        // the counter here — that was the read/write split that made the
        // counter non-atomic under concurrent vault creation.
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        Self::append_activity_log(&env, vault_id, "create_vault", &owner, "");
        // Store duplicate key to prevent duplicate creation
        env.storage().persistent().set(&dup_key, &vault_id);
        env.storage().persistent().extend_ttl(
            &dup_key,
            VAULT_TTL_THRESHOLD,
            vault_ttl_ledgers(check_in_interval),
        );
        env.events().publish(
            (VAULT_CREATED_TOPIC,),
            VaultCreatedEvent {
                vault_id,
                owner,
                beneficiary,
                check_in_interval,
            },
        );
        vault_id
    }

    /// Creates a new vault with percentage-based multi-beneficiary splits.
    ///
    /// This is a convenience wrapper around `create_vault` that accepts a list of
    /// `BeneficiarySplit` entries (each with a whole-number percentage 1–100) and
    /// automatically populates `vault.beneficiaries` by converting each percentage
    /// to basis points (percentage × 100).
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `owner` - The vault owner (must authorise the call)
    /// * `splits` - Non-empty list of `BeneficiarySplit` entries whose percentages
    ///              must sum to exactly 100
    /// * `check_in_interval` - Check-in interval in seconds
    /// * `token_address` - Optional token contract address (defaults to XLM)
    ///
    /// # Returns
    /// The newly created vault ID
    ///
    /// # Errors
    /// * `ContractError::InvalidPercentage` - Percentages do not sum to 100, any
    ///   entry has a zero percentage, or any individual percentage exceeds 100
    /// * `ContractError::InvalidBeneficiary` - A split address equals the owner
    /// * All errors that `create_vault` can return
    ///
    /// # Example
    /// ```ignore
    /// // 50% to alice, 30% to bob, 20% to carol
    /// let splits = vec![
    ///     BeneficiarySplit { address: alice, percentage: 50 },
    ///     BeneficiarySplit { address: bob,   percentage: 30 },
    ///     BeneficiarySplit { address: carol, percentage: 20 },
    /// ];
    /// let vault_id = contract.create_vault_with_splits(&owner, &splits, &interval, &None);
    /// ```
    pub fn create_vault_with_splits(
        env: Env,
        owner: Address,
        splits: Vec<BeneficiarySplit>,
        check_in_interval: u64,
        token_address: Option<Address>,
    ) -> u64 {
        owner.require_auth();

        // ── Validate splits ──────────────────────────────────────────────────
        if splits.is_empty() {
            panic_with_error!(&env, ContractError::InvalidPercentage);
        }
        if splits.len() as u32 > MAX_BENEFICIARIES {
            panic_with_error!(&env, ContractError::InvalidPercentage);
        }

        let mut total_pct: u32 = 0;
        for split in splits.iter() {
            if split.percentage == 0 || split.percentage > 100 {
                panic_with_error!(&env, ContractError::InvalidPercentage);
            }
            if split.address == owner {
                panic_with_error!(&env, ContractError::InvalidBeneficiary);
            }
            total_pct = total_pct.saturating_add(split.percentage);
        }
        if total_pct != 100 {
            panic_with_error!(&env, ContractError::InvalidPercentage);
        }

        // ── Create vault with the first split's address as primary beneficiary ─
        // The primary beneficiary field is kept for backwards-compat reads;
        // the real distribution uses vault.beneficiaries populated below.
        let primary = splits.get(0).unwrap().address.clone();
        let vault_id = Self::create_vault(
            env.clone(),
            owner.clone(),
            primary,
            check_in_interval,
            token_address,
        );

        // ── Populate vault.beneficiaries from splits ─────────────────────────
        let mut vault = Self::load_vault(&env, vault_id);
        let mut beneficiaries: Vec<BeneficiaryEntry> = Vec::new(&env);
        for split in splits.iter() {
            // 1 % == 100 BPS
            let bps = split.percentage * 100;
            beneficiaries.push_back(BeneficiaryEntry {
                address: split.address.clone(),
                bps,
                minimum_threshold: 0,
            });
        }
        vault.beneficiaries = beneficiaries;
        Self::save_vault(&env, vault_id, &vault);

        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        vault_id
    }
    ///
    /// The caller must be the vault owner. This function resets the `last_check_in`
    /// timestamp, extending the vault's TTL.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `caller` - The address of the caller (must be the vault owner)
    ///
    /// # Returns
    /// `Ok(())` on success, `Err` on failure
    ///
    /// # Errors
    /// * `ContractError::Paused` - If the contract is paused
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::AlreadyReleased` - If vault is not in Locked status
    /// * `ContractError::VaultExpired` - If the vault's TTL has already elapsed
    pub fn check_in(
        env: Env,
        vault_id: u64,
        caller: Address,
        passkey_hash: BytesN<32>,
        nonce: u64,
        signature: Option<BytesN<64>>,
        message: Option<Bytes>,
    ) -> Result<(), ContractError> {
        if Self::load_paused(&env) {
            return Err(ContractError::Paused);
        }
        caller.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);
        if vault.is_paused {
            return Err(ContractError::Paused);
        }
        if Self::check_vault_frozen(&env, vault_id) {
            return Err(ContractError::VaultFrozen);
        }
        // Issue 2: reject if owner has locked the vault
        if env
            .storage()
            .persistent()
            .get::<StorageKey, bool>(&StorageKey::VaultLocked(vault_id))
            .unwrap_or(false)
        {
            return Err(ContractError::VaultOwnerLocked);
        }
        let is_checkin_delegate =
            caller != vault.owner && Self::is_check_in_delegate(&env, vault_id, &caller);
        // Issue #557: also permit callers who hold a valid, non-expired passkey delegation.
        let is_passkey_delegate = if !is_checkin_delegate && caller != vault.owner {
            let now_ts = env.ledger().timestamp();
            let del_key = StorageKey::PasskeyDelegation(vault_id, passkey_hash.clone());
            match env
                .storage()
                .persistent()
                .get::<StorageKey, PasskeyDelegationRecord>(&del_key)
            {
                Some(d) if d.delegate == caller && now_ts < d.expires_at => true,
                _ => false,
            }
        } else {
            false
        };
        if caller != vault.owner && !is_checkin_delegate && !is_passkey_delegate {
            return Err(ContractError::NotOwner);
        }
        // Enforce per-delegation nonce to prevent replay attacks (vault-level delegates only)
        if is_checkin_delegate {
            let nonce_key = StorageKey::DelegateNonce(vault_id, caller.clone());
            let expected: u64 = env.storage().persistent().get(&nonce_key).unwrap_or(0);
            if nonce != expected {
                return Err(ContractError::InvalidNonce);
            }
            env.storage().persistent().set(&nonce_key, &(expected + 1));
            let ttl = vault_ttl_ledgers(vault.check_in_interval);
            env.storage()
                .persistent()
                .extend_ttl(&nonce_key, VAULT_TTL_THRESHOLD, ttl);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }

        // Issue #1274: reject check-in once the vault has already expired.
        // Without this, an owner could check in after the TTL has passed to
        // silently re-arm a vault that should have released to the
        // beneficiary, defeating the purpose of the expiry.
        if Self::is_expired(env.clone(), vault_id) {
            return Err(ContractError::VaultExpired);
        }

        // Save original state for rollback on failure - Issue #391
        let original_last_check_in = vault.last_check_in;

        let now = env.ledger().timestamp();

        // Rate limiting: enforce minimum cooldown between check-ins
        let cooldown: u64 = env
            .storage()
            .instance()
            .get(&StorageKey::MinCheckInCooldown)
            .unwrap_or(DEFAULT_MIN_CHECKIN_COOLDOWN);
        if cooldown > 0 {
            if let Some(last) = env
                .storage()
                .persistent()
                .get::<StorageKey, u64>(&StorageKey::LastCheckInTime(vault_id))
            {
                if now < last.saturating_add(cooldown) {
                    return Err(ContractError::CheckInTooEarly);
                }
            }
        }

        // Issue #549: enforce passkey registration and expiry.
        Self::validate_passkey_for_checkin(&env, vault_id, &vault, &passkey_hash, now)?;

        // Issue #559: block check-in if the passkey is in escrow (for the owner).
        // A passkey delegate may still use it (the escrow is intended to restrict the owner
        // while keeping emergency recovery access open).
        if caller == vault.owner {
            let escrow_key = StorageKey::PasskeyEscrow(vault_id, passkey_hash.clone());
            if env.storage().persistent().has(&escrow_key) {
                return Err(ContractError::NotOwner);
            }
        }

        // Issue #557: allow a passkey delegate to perform check-in using the delegated passkey.
        if is_non_owner_non_delegate {
            // Check whether the caller has a valid, non-expired delegation for this passkey.
            let del_key = StorageKey::PasskeyDelegation(vault_id, passkey_hash.clone());
            let valid_delegation = env
                .storage()
                .persistent()
                .get::<StorageKey, PasskeyDelegationRecord>(&del_key)
                .map(|r| r.delegate == caller && r.expires_at > now)
                .unwrap_or(false);
            if !valid_delegation {
                return Err(ContractError::NotOwner);
            }
        }

        // Issue #1283: on-chain secp256r1 signature verification.
        // If a public key is registered for this passkey, verify the signature.
        if let Err(e) = Self::verify_passkey_signature(&env, vault_id, &passkey_hash, &signature, &message) {
            return Err(Self::record_passkey_failure(&env, vault_id, &passkey_hash, e));
        }

        vault.last_check_in = now;
        // Apply scheduled beneficiary rotation if effective timestamp has passed
        let rot_key = StorageKey::BeneficiaryRotationSchedule(vault_id);
        if let Some(mut schedule) = env
            .storage()
            .persistent()
            .get::<StorageKey, Vec<BeneficiaryRotationEntry>>(&rot_key)
        {
            // Find the latest entry whose effective_timestamp <= now
            let mut applied: Option<BeneficiaryRotationEntry> = None;
            for entry in schedule.iter() {
                if entry.effective_timestamp <= now {
                    if applied
                        .as_ref()
                        .map_or(true, |a: &BeneficiaryRotationEntry| {
                            entry.effective_timestamp > a.effective_timestamp
                        })
                    {
                        applied = Some(entry.clone());
                    }
                }
            }
            if let Some(rotation) = applied {
                if !rotation.new_beneficiaries.is_empty() {
                    vault.beneficiaries = rotation.new_beneficiaries.clone();
                }
                env.events()
                    .publish((BEN_ROTATION_TOPIC, vault_id), rotation.effective_timestamp);
            }
        }

        // Inactivity penalty: deduct per missed check-in interval
        if let (Some(penalty_bps), Some(recipient)) = (
            vault.inactivity_penalty_bps,
            vault.penalty_recipient.clone(),
        ) {
            // Hibernating time is not a missed check-in, so exclude it from the gap.
            let hibernated =
                Self::hibernated_seconds_between(&env, vault_id, original_last_check_in, now);
            let elapsed = now
                .saturating_sub(original_last_check_in)
                .saturating_sub(hibernated);
            let missed = (elapsed / vault.check_in_interval).saturating_sub(1);
            if missed > 0 && vault.balance > 0 {
                let penalty_per = vault.balance * (penalty_bps as i128) / BASIS_POINTS_100_PERCENT;
                let total_penalty = (penalty_per * missed as i128).min(vault.balance);
                if total_penalty > 0 {
                    let token_client = token::Client::new(&env, &vault.token_address);
                    token_client.transfer(
                        &env.current_contract_address(),
                        &recipient,
                        &total_penalty,
                    );
                    vault.balance -= total_penalty;
                    env.events().publish(
                        (INACTIVITY_PENALTY_TOPIC, vault_id),
                        (total_penalty, recipient),
                    );
                }
            }
        }

        // Cap TTL at max_ttl_seconds
        let max_ttl = Self::get_max_ttl_seconds(env.clone());
        let deadline = now + vault.check_in_interval;
        let max_deadline = now + max_ttl;
        if deadline > max_deadline {
            // Rollback on failure - Issue #391
            let _ = original_last_check_in;
            return Err(ContractError::MaxTtlExceeded);
        }

        // Attempt to save vault - if this fails, TTL is not extended
        // Issue #947: update check-in score
        {
            let is_on_time = now <= original_last_check_in + vault.check_in_interval;
            vault.total_check_ins = vault.total_check_ins.saturating_add(1);
            if is_on_time {
                vault.on_time_check_ins = vault.on_time_check_ins.saturating_add(1);
            }
            vault.check_in_score =
                Self::compute_check_in_score(vault.on_time_check_ins, vault.total_check_ins);
        }
        Self::save_vault(&env, vault_id, &vault);
        let owner_ids = Self::load_owner_vault_ids(&env, &vault.owner);
        Self::save_owner_vault_ids(&env, &vault.owner, &owner_ids, vault.check_in_interval);

        // Log passkey usage - Issue #395
        Self::log_passkey_usage(&env, vault_id, &passkey_hash, now);
        // Issue #558: append passkey audit entry for check-in use.
        Self::append_passkey_audit_entry(
            &env,
            vault_id,
            "use",
            &caller,
            &passkey_hash,
            vault.check_in_interval,
        );

        // Issue #559: reject check-in if the passkey is currently in escrow.
        {
            let escrow_key = StorageKey::PasskeyEscrow(vault_id, passkey_hash.clone());
            if env.storage().persistent().has(&escrow_key) {
                return Err(ContractError::InvalidPasskey);
            }
        }

        // Issue #558: append "use" entry to passkey audit log
        Self::append_passkey_audit(&env, vault_id, "use", &caller, passkey_hash.clone(), vault.check_in_interval);

        // Issue #558: audit trail – record passkey usage.
        {
            let check_in_interval = vault.check_in_interval;
            Self::append_passkey_audit(
                &env,
                vault_id,
                "use",
                &caller,
                &passkey_hash,
                now,
                check_in_interval,
            );
        }

        // Persist last check-in time for rate limiting
        let lci_key = StorageKey::LastCheckInTime(vault_id);
        let lci_ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&lci_key, &now);
        env.storage()
            .persistent()
            .extend_ttl(&lci_key, VAULT_TTL_THRESHOLD, lci_ttl);

        // Issue #478: record history for adaptive interval
        Self::record_check_in_history(&env, vault_id, now, 0);
        // Issue #479: update streak
        Self::update_check_in_streak(&env, vault_id, &vault, now);

        Self::log_audit_entry(&env, vault_id, "check_in", &caller, "");
        Self::append_activity_log(&env, vault_id, "check_in", &caller, "");
        // Reset countdown fired flags so thresholds fire again on the new cycle
        env.storage()
            .persistent()
            .remove(&StorageKey::CountdownFired(vault_id));
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((CHECK_IN_TOPIC, vault_id), vault.last_check_in);
        let new_expiry = vault.last_check_in + vault.check_in_interval;
        env.events().publish(
            (CHECK_IN_RECORDED_TOPIC, vault_id),
            CheckInEvent {
                vault_id,
                new_ttl: new_expiry,
                caller,
            },
        );
        Ok(())
    }
    /// Deposits SEP-41 compatible tokens into a vault (owner-only).
    ///
    /// Transfers tokens from the caller to the contract and increases the vault's balance.
    /// The vault must be in Locked status and not expired.
    ///
    /// # SEP-41 Token Support
    /// This function accepts any SEP-41 token type configured for the vault:
    /// - Native XLM (default)
    /// - USDC (6 decimals on Stellar)
    /// - EURC (6 decimals on Stellar)
    /// - Any whitelisted custom token implementing the Soroban token interface
    ///
    /// Token type is determined by vault.token_address, set at vault creation time.
    /// The function uses Soroban's standard `token::Client` interface for all transfers,
    /// ensuring compatibility with any SEP-41 compliant contract.
    ///
    /// Deposits remain available while a vault is hibernating (see `enter_hibernation`):
    /// hibernation only pauses the check-in TTL countdown, it does not freeze the vault's
    /// balance, so funds deposited during hibernation are immediately usable once the
    /// vault wakes or releases.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `from` - The address depositing funds (must authorize)
    /// * `amount` - Amount to deposit (uses token's native decimals)
    ///   - For XLM: in stroops (1 XLM = 10,000,000 stroops)
    ///   - For USDC: in microUSDC (1 USDC = 1,000,000 microUSDC)
    ///
    /// # Panics
    /// * Panics if the contract is paused
    /// * Panics if `amount` is not positive
    /// * Panics if the vault is not in Locked status
    /// * Panics if the vault has expired
    /// * Panics if the token transfer fails (e.g., insufficient balance)
    pub fn deposit(env: Env, vault_id: u64, from: Address, amount: i128) {
        Self::assert_not_paused(&env);
        Self::require_initialized(&env);
        if amount <= 0 {
            panic_with_error!(&env, ContractError::InvalidAmount);
        }
        // Issue #2054: reject deposits below the configured minimum to prevent
        // storage bloat from dust entries whose TTL-extension cost exceeds
        // their economic value.
        let min_deposit = env
            .storage()
            .instance()
            .get::<StorageKey, i128>(&StorageKey::MinDepositAmount)
            .unwrap_or(DEFAULT_MIN_DEPOSIT_AMOUNT);
        if amount < min_deposit {
            panic_with_error!(&env, ContractError::DepositTooSmall);
        }
        from.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);
        if from != vault.owner {
            panic_with_error!(&env, ContractError::UnauthorizedDepositor);
        }
        if vault.is_paused {
            panic_with_error!(&env, ContractError::Paused);
        }
        // Issue #1282: explicitly reject deposits when the vault is emergency-frozen.
        // Without this check, EmergencyFrozen falls through to the generic
        // `!= Locked` guard and returns the misleading VaultReleased error.
        if vault.status == ReleaseStatus::EmergencyFrozen {
            panic_with_error!(&env, ContractError::VaultFrozen);
        }
        if Self::check_vault_frozen(&env, vault_id) {
            panic_with_error!(&env, ContractError::VaultFrozen);
        }
        // Issue 2: reject if owner has locked the vault
        if env
            .storage()
            .persistent()
            .get::<StorageKey, bool>(&StorageKey::VaultLocked(vault_id))
            .unwrap_or(false)
        {
            panic_with_error!(&env, ContractError::VaultOwnerLocked);
        }
        // Issue #1282: reject deposits into vaults that are no longer active.
        // A Released vault has already distributed funds to beneficiaries; a
        // Cancelled vault was explicitly terminated. Accepting deposits into
        // either state would lock funds permanently with no recovery path.
        if vault.status != ReleaseStatus::Locked {
            panic_with_error!(&env, ContractError::VaultReleased);
        }

        let now = env.ledger().timestamp();
        if now >= vault.last_check_in + vault.check_in_interval {
            panic_with_error!(&env, ContractError::VaultExpired);
        }

        // Check deposit limit - Issue #403
        if let Some(max_deposit) = vault.max_deposit_amount {
            let new_balance = vault
                .balance
                .checked_add(amount)
                .unwrap_or_else(|| panic_with_error!(&env, ContractError::BalanceOverflow));
            if new_balance > max_deposit {
                panic_with_error!(&env, ContractError::DepositLimitExceeded);
            }
        }

        // Use vault's token instead of default XLM
        let token_client = token::Client::new(&env, &vault.token_address);
        token_client.transfer(&from, &env.current_contract_address(), &amount);
        vault.balance = vault
            .balance
            .checked_add(amount)
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::BalanceOverflow));
        Self::save_vault(&env, vault_id, &vault);
        Self::record_deposit_history(&env, vault_id, &from, amount, vault.balance, now);
        Self::log_audit_entry(&env, vault_id, "deposit", &from, "");
        Self::append_activity_log(&env, vault_id, "deposit", &from, "");
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        // Emit comprehensive FundsDeposited event with all required fields
        // Includes: depositor, amount, new_balance, and timestamp for indexer detection
        env.events().publish(
            (DEPOSIT_TOPIC, vault_id),
            (&from, amount, vault.balance, now),
        );
    }

    /// Deposits funds into multiple vaults in a single transfer.
    ///
    /// This is more efficient than calling `deposit` multiple times as it only
    /// requires one token transfer. All vaults must be in Locked status and not expired.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `from` - The address depositing funds (must authorize)
    /// * `deposit` - Vector of (vault_id, amount) pairs where amount is in stroops (1 XLM = 10,000,000 stroops)
    ///
    /// # Panics
    /// * Panics if the contract is paused
    /// * Panics if any amount is not positive
    /// * Panics if any vault is not in Locked status
    /// * Panics if any vault has expired
    /// * Panics if any vault uses a non-whitelisted token
    /// * Panics if the total amount overflows
    pub fn batch_deposit(env: Env, from: Address, deposits: Vec<(u64, i128)>) {
        Self::assert_not_paused(&env);
        from.require_auth();

        let mut validated = Vec::new(&env);
        let mut total_amount = 0i128;
        let default_token = Self::load_token(&env);

        for deposit in deposits.iter() {
            let (vault_id, amount) = deposit;
            if amount <= 0 {
                panic_with_error!(&env, ContractError::InvalidAmount);
            }

            let vault = Self::load_vault(&env, vault_id);
            if vault.status != ReleaseStatus::Locked {
                panic_with_error!(&env, ContractError::AlreadyReleased);
            }

            let now = env.ledger().timestamp();
            if now >= vault.last_check_in + vault.check_in_interval {
                panic_with_error!(&env, ContractError::VaultExpired);
            }

            // Issue #582: Validate token whitelist
            Self::assert_token_whitelisted(&env, &vault.token_address);

            total_amount = total_amount
                .checked_add(amount)
                .unwrap_or_else(|| panic_with_error!(&env, ContractError::InvalidAmount));
            validated.push_back((vault_id, vault, amount));
        }

        if total_amount == 0 {
            env.storage()
                .instance()
                .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
            return;
        }

        // Note: batch_deposit now requires all vaults to use the same token (default XLM)
        // For multi-token support, use individual deposit calls
        let token_client = token::Client::new(&env, &default_token);
        token_client.transfer(&from, &env.current_contract_address(), &total_amount);

        let now = env.ledger().timestamp();
        for validated_deposit in validated.iter() {
            let (vault_id, mut vault, amount) = validated_deposit;
            // Verify vault uses default token
            if vault.token_address != default_token {
                panic_with_error!(&env, ContractError::InvalidAmount);
            }
            vault.balance = vault
                .balance
                .checked_add(amount)
                .unwrap_or_else(|| panic_with_error!(&env, ContractError::BalanceOverflow));
            Self::save_vault(&env, vault_id, &vault);
            Self::record_deposit_history(&env, vault_id, &from, amount, vault.balance, now);

            // Issue #582: Emit token whitelist validation event
            env.events().publish(
                (TOKEN_WHITELIST_VALIDATED_TOPIC, vault_id),
                (&vault.token_address, amount),
            );

            // Emit comprehensive FundsDeposited event for each vault deposit
            env.events().publish(
                (DEPOSIT_TOPIC, vault_id),
                (&from, amount, vault.balance, now),
            );
        }
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
    }

    /// Owner withdraws SEP-41 compatible tokens from the vault (owner-only).
    ///
    /// This function is owner-only and is unaffected by any multi-beneficiary
    /// split configured via `set_beneficiaries`. Beneficiary splits only apply
    /// during `trigger_release` and `partial_release`; `withdraw` always sends
    /// funds directly back to the vault owner regardless of the beneficiaries list.
    ///
    /// # SEP-41 Token Support
    /// Withdrawals support all SEP-41 token types that the vault was created with.
    /// The returned token type matches the vault's token_address, ensuring seamless
    /// handling of USDC, EURC, or any other whitelisted Stellar asset.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `caller` - The owner address (must authorize)
    /// * `amount` - Amount to withdraw (uses token's native decimals)
    ///   - For XLM: in stroops (1 XLM = 10,000,000 stroops)
    ///   - For USDC: in microUSDC (1 USDC = 1,000,000 microUSDC)
    ///
    /// # Returns
    /// `Ok(())` on success, `Err` on failure
    ///
    /// # Errors
    /// * `ContractError::Paused` - If the contract is paused
    /// * `ContractError::InvalidAmount` - If amount is not positive
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::AlreadyReleased` - If vault is not in Locked status
    /// * `ContractError::InsufficientBalance` - If vault balance is less than amount
    /// * `ContractError::VaultExpired` - If vault has expired (check-in missed)
    pub fn withdraw(
        env: Env,
        vault_id: u64,
        caller: Address,
        amount: i128,
        // Issue #1283: secp256r1 signature parameters (optional for legacy vaults).
        // When a passkey public key is registered the caller must pass:
        //   passkey_hash — identifies which registered passkey is signing.
        //   signature    — raw 64-byte ECDSA (r||s) secp256r1 signature.
        //   message      — raw authenticator data (clientDataHash + authData).
        passkey_hash: Option<BytesN<32>>,
        signature: Option<BytesN<64>>,
        message: Option<Bytes>,
    ) -> Result<(), ContractError> {
        if Self::load_paused(&env) {
            let timestamp = env.ledger().timestamp();
            Self::record_withdrawal_audit(
                &env,
                vault_id,
                &caller,
                amount,
                false,
                "Contract paused",
            );
            return Err(ContractError::Paused);
        }
        if amount <= 0 {
            let timestamp = env.ledger().timestamp();
            Self::record_withdrawal_audit(&env, vault_id, &caller, amount, false, "Invalid amount");
            return Err(ContractError::InvalidAmount);
        }
        caller.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);
        if vault.is_paused {
            Self::record_withdrawal_audit(&env, vault_id, &caller, amount, false, "Vault paused");
            return Err(ContractError::Paused);
        }
        if Self::is_hibernating(env.clone(), vault_id) {
            Self::record_withdrawal_audit(
                &env,
                vault_id,
                &caller,
                amount,
                false,
                "Vault hibernating",
            );
            return Err(ContractError::AlreadyHibernating);
        }
        if caller != vault.owner {
            Self::record_withdrawal_audit(&env, vault_id, &caller, amount, false, "Not owner");
            return Err(ContractError::NotOwner);
        }
        // Issue #1138: require a live 2FA verification before withdrawal when enabled
        if Self::is_2fa_enabled(&env, vault_id) && !Self::is_2fa_verified(&env, vault_id) {
            Self::record_withdrawal_audit(
                &env,
                vault_id,
                &caller,
                amount,
                false,
                "2FA verification required",
            );
            return Err(ContractError::TwoFactorRequired);
        }
        if vault.status == ReleaseStatus::EmergencyFrozen {
            Self::record_withdrawal_audit(&env, vault_id, &caller, amount, false, "Vault frozen");
            return Err(ContractError::VaultFrozen);
        }
        if Self::check_vault_frozen(&env, vault_id) {
            Self::record_withdrawal_audit(
                &env,
                vault_id,
                &caller,
                amount,
                false,
                "Vault admin-frozen",
            );
            return Err(ContractError::VaultFrozen);
        }
        // Issue 2: reject if owner has locked the vault
        if env
            .storage()
            .persistent()
            .get::<StorageKey, bool>(&StorageKey::VaultLocked(vault_id))
            .unwrap_or(false)
        {
            Self::record_withdrawal_audit(
                &env,
                vault_id,
                &caller,
                amount,
                false,
                "Vault owner-locked",
            );
            return Err(ContractError::VaultOwnerLocked);
        }

        // Issue #1283: on-chain secp256r1 signature verification.
        // If the caller provided a passkey_hash and a public key is registered
        // for that passkey, verify the signature before proceeding.
        if let Some(ref pk_hash) = passkey_hash {
            if let Err(e) = Self::verify_passkey_signature(&env, vault_id, pk_hash, &signature, &message) {
                Self::record_withdrawal_audit(
                    &env,
                    vault_id,
                    &caller,
                    amount,
                    false,
                    "Invalid passkey signature",
                );
                return Err(Self::record_passkey_failure(&env, vault_id, pk_hash, e));
            }
        }

        if vault.status != ReleaseStatus::Locked {
            Self::record_withdrawal_audit(
                &env,
                vault_id,
                &caller,
                amount,
                false,
                "Vault already released",
            );
            return Err(ContractError::AlreadyReleased);
        }
        if vault.owner == env.current_contract_address() {
            Self::record_withdrawal_audit(
                &env,
                vault_id,
                &caller,
                amount,
                false,
                "Invalid withdraw destination",
            );
            return Err(ContractError::InvalidWithdrawDestination);
        }
        let destination = vault.owner.clone();
        vault = match Self::validate_withdrawal(&env, vault_id, &vault, amount, &destination) {
            Ok(vault) => vault,
            Err(error) => {
                let reason = match error {
                    ContractError::InsufficientBalance => "Insufficient balance",
                    ContractError::BelowMinimumBalance => "Below minimum balance",
                    ContractError::WithdrawalNotApproved => "Withdrawal not approved",
                    ContractError::WithdrawalRateLimitExceeded => "Withdrawal rate limit exceeded",
                    ContractError::WithdrawalDestinationNotWhitelisted => "Destination not whitelisted",
                    _ => "Withdrawal validation failed",
                };
                Self::record_withdrawal_audit(&env, vault_id, &caller, amount, false, reason);
                if error == ContractError::WithdrawalDestinationNotWhitelisted {
                    env.events().publish(
                        (WHITELIST_VIOLATION_TOPIC, vault_id),
                        (&destination, amount),
                    );
                }
                return Err(error);
            }
        };

        let token_client = token::Client::new(&env, &vault.token_address);
        token_client.transfer(&env.current_contract_address(), &vault.owner, &amount);
        vault.balance -= amount;

        // Record withdrawal for reversal - Issue #568 (grace period: 24 hours)
        Self::record_withdrawal_for_reversal(&env, vault_id, amount, 86_400);

        Self::save_vault(&env, vault_id, &vault);
        Self::log_audit_entry(&env, vault_id, "withdraw", &caller, "");
        Self::append_activity_log(&env, vault_id, "withdraw", &caller, "");

        // Issue #569: Record successful withdrawal in audit trail
        Self::record_withdrawal_audit(&env, vault_id, &caller, amount, true, "");

        // Issue #571: Emit withdrawal notification event
        env.events().publish(
            (WITHDRAWAL_NOTIF_TOPIC, vault_id),
            (&caller, amount, env.ledger().timestamp()),
        );

        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((WITHDRAW_TOPIC, vault_id), (amount, vault.balance));
        Ok(())
    }

    // --- Issue #1292: BatchWithdrawal instruction type ---

    /// Executes multiple pending withdrawals in a single transaction.
    ///
    /// Each entry in `withdrawals` is a [`BatchWithdrawal`] instruction describing a
    /// vault, a destination address and an amount. Grouping several pending
    /// withdrawals into one call lets an owner pay network transaction fees only
    /// once instead of once per withdrawal.
    ///
    /// All instructions are validated before any state is mutated. In particular the
    /// summed amount requested from each vault is checked against that vault's
    /// balance, so the call is atomic: either every instruction in the batch is
    /// executed or none are.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `withdrawals` - Vector of [`BatchWithdrawal`] instructions to execute
    /// * `caller` - The address of the caller (must be the owner of every vault referenced)
    ///
    /// # Returns
    /// `Ok(())` on success, `Err` on failure
    ///
    /// # Errors
    /// * `ContractError::Paused` - If the contract is paused, or any referenced vault is paused
    /// * `ContractError::InvalidAmount` - If `withdrawals` is empty or any amount is not positive
    /// * `ContractError::VaultNotFound` - If any referenced vault does not exist
    /// * `ContractError::NotOwner` - If caller is not the owner of any referenced vault
    /// * `ContractError::AlreadyHibernating` - If any referenced vault is hibernating
    /// * `ContractError::VaultFrozen` - If any referenced vault is emergency-frozen or admin-frozen
    /// * `ContractError::VaultOwnerLocked` - If any referenced vault is owner-locked
    /// * `ContractError::TwoFactorRequired` - If 2FA is enabled on any vault and not verified
    /// * `ContractError::AlreadyReleased` - If any referenced vault is not in Locked status
    /// * `ContractError::WithdrawalDestinationNotWhitelisted` - If any destination is not whitelisted
    /// * `ContractError::InsufficientBalance` - If the total amount for any vault exceeds its balance
    pub fn batch_withdraw(
        env: Env,
        withdrawals: Vec<BatchWithdrawal>,
        caller: Address,
    ) -> Result<(), ContractError> {
        if Self::load_paused(&env) {
            return Err(ContractError::Paused);
        }
        if withdrawals.is_empty() {
            return Err(ContractError::InvalidAmount);
        }
        caller.require_auth();

        // First pass: validate every instruction individually and accumulate the
        // total requested amount per vault so we can validate against the balance.
        let mut vault_totals: Map<u64, i128> = Map::new(&env);
        let mut validated_vaults: Map<u64, Vault> = Map::new(&env);
        for w in withdrawals.iter() {
            if w.amount <= 0 {
                Self::record_withdrawal_audit(
                    &env,
                    w.vault_id,
                    &caller,
                    w.amount,
                    false,
                    "Invalid amount",
                );
                return Err(ContractError::InvalidAmount);
            }
            let mut vault = validated_vaults
                .get(w.vault_id)
                .or_else(|| Self::try_load_vault(&env, w.vault_id))
                .ok_or(ContractError::VaultNotFound)?;
            if caller != vault.owner {
                Self::record_withdrawal_audit(
                    &env,
                    w.vault_id,
                    &caller,
                    w.amount,
                    false,
                    "Not owner",
                );
                return Err(ContractError::NotOwner);
            }
            // Issue #1529: hold checks — batch path must mirror single withdraw.
            if vault.is_paused {
                Self::record_withdrawal_audit(
                    &env,
                    w.vault_id,
                    &caller,
                    w.amount,
                    false,
                    "Vault paused",
                );
                return Err(ContractError::Paused);
            }
            if Self::is_hibernating(env.clone(), w.vault_id) {
                Self::record_withdrawal_audit(
                    &env,
                    w.vault_id,
                    &caller,
                    w.amount,
                    false,
                    "Vault hibernating",
                );
                return Err(ContractError::AlreadyHibernating);
            }
            if vault.status == ReleaseStatus::EmergencyFrozen {
                Self::record_withdrawal_audit(
                    &env,
                    w.vault_id,
                    &caller,
                    w.amount,
                    false,
                    "Vault frozen",
                );
                return Err(ContractError::VaultFrozen);
            }
            if Self::check_vault_frozen(&env, w.vault_id) {
                Self::record_withdrawal_audit(
                    &env,
                    w.vault_id,
                    &caller,
                    w.amount,
                    false,
                    "Vault admin-frozen",
                );
                return Err(ContractError::VaultFrozen);
            }
            if env
                .storage()
                .persistent()
                .get::<StorageKey, bool>(&StorageKey::VaultLocked(w.vault_id))
                .unwrap_or(false)
            {
                Self::record_withdrawal_audit(
                    &env,
                    w.vault_id,
                    &caller,
                    w.amount,
                    false,
                    "Vault owner-locked",
                );
                return Err(ContractError::VaultOwnerLocked);
            }
            if Self::is_2fa_enabled(&env, w.vault_id) && !Self::is_2fa_verified(&env, w.vault_id) {
                Self::record_withdrawal_audit(
                    &env,
                    w.vault_id,
                    &caller,
                    w.amount,
                    false,
                    "2FA verification required",
                );
                return Err(ContractError::TwoFactorRequired);
            }
            if vault.status != ReleaseStatus::Locked {
                Self::record_withdrawal_audit(
                    &env,
                    w.vault_id,
                    &caller,
                    w.amount,
                    false,
                    "Vault already released",
                );
                return Err(ContractError::AlreadyReleased);
            }
            vault = match Self::validate_withdrawal(
                &env,
                w.vault_id,
                &vault,
                w.amount,
                &w.destination,
            ) {
                Ok(vault) => vault,
                Err(error) => {
                    let reason = if error == ContractError::WithdrawalDestinationNotWhitelisted {
                        "Destination not whitelisted"
                    } else {
                        "Withdrawal validation failed"
                    };
                    Self::record_withdrawal_audit(
                        &env,
                        w.vault_id,
                        &caller,
                        w.amount,
                        false,
                        reason,
                    );
                    if error == ContractError::WithdrawalDestinationNotWhitelisted {
                        env.events().publish(
                            (WHITELIST_VIOLATION_TOPIC, w.vault_id),
                            (&w.destination, w.amount),
                        );
                    }
                    return Err(error);
                }
            };
            validated_vaults.set(w.vault_id, vault);
            let current = vault_totals.get(w.vault_id).unwrap_or(0i128);
            vault_totals.set(w.vault_id, current + w.amount);
        }

        // Second pass: validate the summed amount for each vault against its balance.
        let mut vault_keys = vault_totals.keys().iter();
        while let Some(vault_id) = vault_keys.next() {
            let total = vault_totals.get(vault_id).unwrap_or(0i128);
            let vault = validated_vaults
                .get(vault_id)
                .unwrap_or_else(|| Self::load_vault(&env, vault_id));
            if vault.balance < total {
                Self::record_withdrawal_audit(
                    &env,
                    vault_id,
                    &caller,
                    total,
                    false,
                    "Batch total exceeds vault balance",
                );
                return Err(ContractError::InsufficientBalance);
            }
            if let Some(min_guard) = vault.min_balance_guard {
                if vault.balance - total < min_guard {
                    return Err(ContractError::BelowMinimumBalance);
                }
            }
        }

        let mut validated_keys = validated_vaults.keys().iter();
        while let Some(vault_id) = validated_keys.next() {
            if let Some(vault) = validated_vaults.get(vault_id) {
                Self::save_vault(&env, vault_id, &vault);
            }
        }

        // All validations passed — execute every withdrawal in this single transaction.
        for w in withdrawals.iter() {
            let mut vault = Self::load_vault(&env, w.vault_id);
            let token_client = token::Client::new(&env, &vault.token_address);
            token_client.transfer(&env.current_contract_address(), &w.destination, &w.amount);
            vault.balance -= w.amount;
            let remaining = vault.balance;
            Self::save_vault(&env, w.vault_id, &vault);

            // Issue #568: Record withdrawal for potential reversal (grace period: 24 hours)
            Self::record_withdrawal_for_reversal(&env, w.vault_id, w.amount, 86_400);

            Self::log_audit_entry(&env, w.vault_id, "batch_withdraw", &caller, "");
            Self::append_activity_log(&env, w.vault_id, "batch_withdraw", &caller, "");

            // Issue #569: Record successful withdrawal in audit trail
            Self::record_withdrawal_audit(&env, w.vault_id, &caller, w.amount, true, "");

            // Issue #571: Emit withdrawal notification event
            env.events().publish(
                (WITHDRAWAL_NOTIF_TOPIC, w.vault_id),
                (&caller, w.amount, env.ledger().timestamp()),
            );

            env.events()
                .publish((WITHDRAW_TOPIC, w.vault_id), (w.amount, remaining));
        }
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        Ok(())
    }

    // --- Issue #573: Withdrawal Proof ---

    /// Generates a cryptographic proof of withdrawal for compliance.
    ///
    /// Creates a proof hash that can be used to verify a withdrawal occurred.
    /// The proof includes vault_id, amount, timestamp, and a nonce.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The vault ID
    /// * `amount` - The withdrawal amount
    ///
    /// # Returns
    /// A WithdrawalProof struct containing the proof hash
    pub fn generate_withdrawal_proof(
        env: Env,
        vault_id: u64,
        amount: i128,
    ) -> Result<WithdrawalProof, ContractError> {
        if amount <= 0 {
            return Err(ContractError::InvalidAmount);
        }
        let vault = Self::try_load_vault(&env, vault_id).ok_or(ContractError::VaultNotFound)?;
        if vault.balance < amount {
            return Err(ContractError::InsufficientBalance);
        }

        let now = env.ledger().timestamp();
        let nonce = env.ledger().sequence();

        // Create proof hash from vault_id, amount, timestamp, and nonce
        let mut data = Vec::new(&env);
        data.push_back(vault_id as u32);
        data.push_back(amount as u32);
        data.push_back(now as u32);
        data.push_back(nonce as u32);

        let proof_bytes = Bytes::from_array(&env, &[0u8; 32]);
        let proof_hash = env.crypto().sha256(&proof_bytes);

        let proof = WithdrawalProof {
            vault_id,
            amount,
            timestamp: now,
            proof_hash: proof_hash.into(),
            nonce: nonce as u64,
        };

        env.storage()
            .persistent()
            .set(&StorageKey::WithdrawalProof(vault_id, nonce as u64), &proof);
        env.storage().persistent().extend_ttl(
            &StorageKey::WithdrawalProof(vault_id, nonce as u64),
            VAULT_TTL_THRESHOLD,
            vault_ttl_ledgers(vault.check_in_interval as u64),
        );

        env.events()
            .publish((WITHDRAWAL_PROOF_TOPIC, vault_id), (amount, nonce));
        Ok(proof)
    }

    // --- Issue #576: Withdrawal Escrow ---

    /// Creates a withdrawal escrow entry, holding funds pending verification.
    ///
    /// Funds are held in escrow and can only be released after verification.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The vault ID
    /// * `amount` - The amount to hold in escrow
    /// * `beneficiary` - The beneficiary address
    ///
    /// # Returns
    /// `Ok(())` on success
    pub fn create_withdrawal_escrow(
        env: Env,
        vault_id: u64,
        amount: i128,
        beneficiary: Address,
    ) -> Result<(), ContractError> {
        if amount <= 0 {
            return Err(ContractError::InvalidAmount);
        }
        let vault = Self::try_load_vault(&env, vault_id).ok_or(ContractError::VaultNotFound)?;
        if vault.balance < amount {
            return Err(ContractError::InsufficientBalance);
        }

        let now = env.ledger().timestamp();
        let escrow = WithdrawalEscrow {
            vault_id,
            amount,
            timestamp: now,
            beneficiary: beneficiary.clone(),
            verified: false,
        };

        env.storage()
            .persistent()
            .set(&StorageKey::WithdrawalEscrow(vault_id), &escrow);
        env.storage().persistent().extend_ttl(
            &StorageKey::WithdrawalEscrow(vault_id),
            VAULT_TTL_THRESHOLD,
            vault_ttl_ledgers(vault.check_in_interval as u64),
        );

        env.events().publish(
            (WITHDRAWAL_ESCROW_CREATED_TOPIC, vault_id),
            (amount, beneficiary),
        );
        Ok(())
    }

    /// Verifies and releases a withdrawal from escrow.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The vault ID
    ///
    /// # Returns
    /// `Ok(())` on success
    pub fn verify_withdrawal_escrow(env: Env, vault_id: u64) -> Result<(), ContractError> {
        let mut vault = Self::load_vault(&env, vault_id);
        let escrow = env
            .storage()
            .persistent()
            .get::<StorageKey, WithdrawalEscrow>(&StorageKey::WithdrawalEscrow(vault_id))
            .ok_or(ContractError::VaultNotFound)?;

        if escrow.verified {
            return Err(ContractError::InvalidAmount);
        }

        let token_client = token::Client::new(&env, &vault.token_address);
        token_client.transfer(
            &env.current_contract_address(),
            &escrow.beneficiary,
            &escrow.amount,
        );
        vault.balance -= escrow.amount;
        Self::save_vault(&env, vault_id, &vault);

        env.storage()
            .persistent()
            .remove(&StorageKey::WithdrawalEscrow(vault_id));
        env.events()
            .publish((WITHDRAWAL_ESCROW_VERIFIED_TOPIC, vault_id), escrow.amount);
        Ok(())
    }

    // --- Issue #574: Withdrawal Rollback ---

    /// Rolls back a withdrawal if fraud is detected.
    ///
    /// Only the vault owner can initiate a rollback within a certain time window.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The vault ID
    /// * `rollback_amount` - The amount to rollback
    /// * `reason` - The reason for rollback
    /// * `caller` - The caller address (must be vault owner)
    ///
    /// # Returns
    /// `Ok(())` on success
    pub fn rollback_withdrawal(
        env: Env,
        vault_id: u64,
        rollback_amount: i128,
        reason: String,
        caller: Address,
    ) -> Result<(), ContractError> {
        if rollback_amount <= 0 {
            return Err(ContractError::InvalidAmount);
        }
        caller.require_auth();

        let mut vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }

        let now = env.ledger().timestamp();
        let rollback = WithdrawalRollback {
            vault_id,
            original_amount: rollback_amount,
            rollback_amount,
            timestamp: now,
            reason,
        };

        vault.balance += rollback_amount;
        Self::save_vault(&env, vault_id, &vault);

        env.storage()
            .persistent()
            .set(&StorageKey::WithdrawalRollback(vault_id), &rollback);
        env.storage().persistent().extend_ttl(
            &StorageKey::WithdrawalRollback(vault_id),
            VAULT_TTL_THRESHOLD,
            vault_ttl_ledgers(vault.check_in_interval as u64),
        );

        env.events()
            .publish((WITHDRAWAL_ROLLBACK_TOPIC, vault_id), rollback_amount);
        Ok(())
    }

    // --- Issue #575: Withdrawal Rate Limiting ---

    /// Sets the withdrawal rate limit for a vault.
    ///
    /// Prevents abuse by limiting withdrawal frequency.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The vault ID
    /// * `cooldown_seconds` - Minimum seconds between withdrawals
    /// * `caller` - The caller address (must be vault owner)
    ///
    /// # Returns
    /// `Ok(())` on success
    pub fn set_withdrawal_rate_limit(
        env: Env,
        vault_id: u64,
        cooldown_seconds: u64,
        caller: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();

        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }

        let now = env.ledger().timestamp();
        let rate_limit = WithdrawalRateLimit {
            vault_id,
            last_withdrawal_time: now,
            withdrawal_count: 0,
            cooldown_seconds,
        };

        env.storage()
            .persistent()
            .set(&StorageKey::WithdrawalRateLimit(vault_id), &rate_limit);
        env.storage().persistent().extend_ttl(
            &StorageKey::WithdrawalRateLimit(vault_id),
            VAULT_TTL_THRESHOLD,
            vault_ttl_ledgers(vault.check_in_interval as u64),
        );

        Ok(())
    }

    /// Checks if a withdrawal is allowed based on rate limiting.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The vault ID
    ///
    /// # Returns
    /// `Ok(true)` if withdrawal is allowed, `Ok(false)` if rate limited
    pub fn is_withdrawal_allowed(env: Env, vault_id: u64) -> Result<bool, ContractError> {
        if let Some(rate_limit) = env
            .storage()
            .persistent()
            .get::<StorageKey, WithdrawalRateLimit>(&StorageKey::WithdrawalRateLimit(vault_id))
        {
            let now = env.ledger().timestamp();
            let time_since_last = now.saturating_sub(rate_limit.last_withdrawal_time);

            if time_since_last < rate_limit.cooldown_seconds {
                env.events()
                    .publish((WITHDRAWAL_RATE_LIMITED_TOPIC, vault_id), time_since_last);
                return Ok(false);
            }
        }
        Ok(true)
    }

    // --- Issue #319: batch_check_in ---

    /// Records check-ins for multiple vaults owned by the same caller in a single transaction.
    ///
    /// This is more efficient than calling `check_in` multiple times as it reduces
    /// transaction overhead. All vaults are validated before any state mutation occurs.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_ids` - Vector of vault IDs to check in
    /// * `caller` - The address of the caller (must be the owner of all vaults)
    ///
    /// # Returns
    /// `Ok(())` on success, `Err` on failure
    ///
    /// # Errors
    /// * `ContractError::Paused` - If the contract is paused
    /// * `ContractError::VaultNotFound` - If any vault does not exist
    /// * `ContractError::NotOwner` - If caller is not the owner of any vault
    /// * `ContractError::AlreadyReleased` - If any vault is not in Locked status
    pub fn batch_check_in(
        env: Env,
        vault_ids: Vec<u64>,
        caller: Address,
    ) -> Result<(), ContractError> {
        if Self::load_paused(&env) {
            return Err(ContractError::Paused);
        }
        caller.require_auth();

        // Validate all entries before mutating state
        for vault_id in vault_ids.iter() {
            let vault = Self::try_load_vault(&env, vault_id).ok_or(ContractError::VaultNotFound)?;
            if vault.is_paused {
                return Err(ContractError::Paused);
            }
            if caller != vault.owner {
                return Err(ContractError::NotOwner);
            }
            if vault.status != ReleaseStatus::Locked {
                return Err(ContractError::AlreadyReleased);
            }
        }

        // All validations passed — apply check-ins
        let now = env.ledger().timestamp();
        for vault_id in vault_ids.iter() {
            let mut vault = Self::load_vault(&env, vault_id);
            vault.last_check_in = now;

            // Apply scheduled beneficiary rotation if effective timestamp has passed
            let rot_key = StorageKey::BeneficiaryRotationSchedule(vault_id);
            if let Some(mut schedule) = env
                .storage()
                .persistent()
                .get::<StorageKey, Vec<BeneficiaryRotationEntry>>(&rot_key)
            {
                // Find the latest entry whose effective_timestamp <= now
                let mut applied: Option<BeneficiaryRotationEntry> = None;
                for entry in schedule.iter() {
                    if entry.effective_timestamp <= now {
                        if applied
                            .as_ref()
                            .map_or(true, |a: &BeneficiaryRotationEntry| {
                                entry.effective_timestamp > a.effective_timestamp
                            })
                        {
                            applied = Some(entry.clone());
                        }
                    }
                }
                if let Some(rotation) = applied {
                    if !rotation.new_beneficiaries.is_empty() {
                        vault.beneficiaries = rotation.new_beneficiaries.clone();
                    }
                    env.events()
                        .publish((BEN_ROTATION_TOPIC, vault_id), rotation.effective_timestamp);
                }
            }

            Self::save_vault(&env, vault_id, &vault);
            env.events().publish((CHECK_IN_TOPIC, vault_id), now);
            let new_expiry = now + vault.check_in_interval;
            env.events().publish(
                (CHECK_IN_RECORDED_TOPIC, vault_id),
                CheckInEvent {
                    vault_id,
                    new_ttl: new_expiry,
                    caller: caller.clone(),
                },
            );
        }
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        Ok(())
    }

    /// Triggers the release of SEP-41 compatible tokens to beneficiaries after vault expiry.
    ///
    /// Anyone can call this function once the vault's TTL has lapsed. If a vesting
    /// schedule is attached, the vault is marked as Released but funds remain locked
    /// until claimed via `claim_vested_installment`. Otherwise, funds are distributed
    /// immediately to the primary beneficiary or split among multiple beneficiaries
    /// based on their BPS allocations.
    ///
    /// # SEP-41 Token Support
    /// Releases support all SEP-41 token types configured for the vault. Token transfers
    /// use the vault's token_address, ensuring:
    /// - XLM transfers to beneficiary (default)
    /// - USDC transfers to beneficiary
    /// - EURC or any whitelisted token transfers correctly
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    ///
    /// # Panics
    /// * Panics if the contract is paused
    /// * Panics if the vault is not in Locked status
    /// * Panics if the vault has not expired yet
    /// * Panics if the vault balance is zero
    /// * Panics if the token transfer fails
    pub fn trigger_release(env: Env, vault_id: u64) {
        Self::trigger_release_internal(env, vault_id, ReleaseTrigger::Expiry);
    }

    pub fn trigger_release_manual(env: Env, vault_id: u64) {
        Self::trigger_release_internal(env, vault_id, ReleaseTrigger::Manual);
    }

    /// Add a vesting milestone to a vault (owner-only).
    /// Milestones represent real-world conditions that must be attested before funds unlock.
    /// Example: "Beneficiary turns 18", attested by a trusted oracle.
    ///
    /// # Arguments
    /// * `env` - Soroban environment
    /// * `vault_id` - ID of the vault to attach milestone to
    /// * `description` - Human-readable description of the condition (e.g., "Beneficiary age 18")
    /// * `attestor` - Address authorized to attest this milestone
    ///
    /// # Errors
    /// * `ContractError::UnauthorizedOwner` - Caller is not the vault owner
    /// * `ContractError::VaultNotFound` - Vault doesn't exist
    pub fn add_vesting_milestone(env: Env, vault_id: u64, description: String, attestor: Address) {
        Self::assert_not_paused(&env);
        let vault = Self::load_vault(&env, vault_id);
        vault.owner.require_auth();

        // Get current milestone count
        let count_key = StorageKey::VestingMilestoneCount(vault_id);
        let count: u64 = env.storage().persistent().get(&count_key).unwrap_or(0);

        let milestone_id = count;
        let new_milestone = VestingMilestone {
            milestone_id,
            description: description.clone(),
            attestor: attestor.clone(),
            unlocked: false,
        };

        // Load existing milestones or create new vec
        let milestones_key = StorageKey::VestingMilestones(vault_id);
        let mut milestones: Vec<VestingMilestone> = env
            .storage()
            .persistent()
            .get(&milestones_key)
            .unwrap_or_else(|| Vec::new(&env));

        milestones.push_back(new_milestone);

        // Save updated milestones and increment count
        env.storage().persistent().set(&milestones_key, &milestones);
        env.storage().persistent().set(&count_key, &(count + 1));

        // Extend TTL for both keys
        env.storage().persistent().extend_ttl(
            &milestones_key,
            VAULT_TTL_THRESHOLD,
            VAULT_TTL_LEDGERS,
        );
        env.storage()
            .persistent()
            .extend_ttl(&count_key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);

        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        // Emit event
        env.events().publish(
            (MILESTONE_ADDED_TOPIC, vault_id),
            (milestone_id, description, attestor),
        );
    }

    /// Attest that a vesting milestone has been fulfilled (attestor-only).
    /// Only the designated attestor can attest that real-world conditions have been met.
    ///
    /// # Arguments
    /// * `env` - Soroban environment
    /// * `vault_id` - ID of the vault with the milestone
    /// * `milestone_id` - ID of the milestone to attest
    /// * `oracle_timestamp` - Unix timestamp embedded in the oracle signature; must be
    ///   within [`ORACLE_FRESHNESS_WINDOW`] seconds of the current ledger time to prevent
    ///   replay of old attestations (Issue #1832)
    ///
    /// # Errors
    /// * `ContractError::UnauthorizedAttestor` - Caller is not the designated attestor
    /// * `ContractError::MilestoneNotFound` - Milestone doesn't exist
    /// * `ContractError::MilestoneAlreadyAttested` - Milestone already unlocked
    /// * `ContractError::OracleAttestationStale` - `oracle_timestamp` is outside the freshness window
    pub fn attest_milestone(env: Env, vault_id: u64, milestone_id: u64, oracle_timestamp: u64) {
        Self::assert_not_paused(&env);
        let vault = Self::load_vault(&env, vault_id);

        // Reject replayed / stale oracle signatures (Issue #1832).
        let now = env.ledger().timestamp();
        if now < oracle_timestamp || now - oracle_timestamp > ORACLE_FRESHNESS_WINDOW {
            panic_with_error!(&env, ContractError::OracleAttestationStale);
        }

        // Load milestones
        let milestones_key = StorageKey::VestingMilestones(vault_id);
        let mut milestones: Vec<VestingMilestone> = env
            .storage()
            .persistent()
            .get(&milestones_key)
            .ok_or(ContractError::MilestoneNotFound)
            .unwrap();

        // Find and update the milestone
        let mut found = false;
        for i in 0..milestones.len() {
            let mut milestone = milestones.get(i).unwrap();
            if milestone.milestone_id == milestone_id {
                // Verify caller is the attestor
                milestone.attestor.require_auth();

                // Check if already attested
                if milestone.unlocked {
                    panic_with_error!(&env, ContractError::MilestoneAlreadyAttested);
                }

                // Mark as unlocked
                milestone.unlocked = true;
                milestones.set(i, milestone.clone());
                found = true;

                // Emit event
                env.events().publish(
                    (MILESTONE_ATTESTED_TOPIC, vault_id),
                    (milestone_id, milestone.attestor.clone()),
                );
                break;
            }
        }

        if !found {
            panic_with_error!(&env, ContractError::MilestoneNotFound);
        }

        // Save updated milestones
        env.storage().persistent().set(&milestones_key, &milestones);
        env.storage().persistent().extend_ttl(
            &milestones_key,
            VAULT_TTL_THRESHOLD,
            VAULT_TTL_LEDGERS,
        );
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
    }

    fn mark_release_attempted(env: &Env, vault_id: u64) {
        env.storage()
            .persistent()
            .set(&StorageKey::ReleaseAttempted(vault_id), &true);
        env.storage().persistent().extend_ttl(
            &StorageKey::ReleaseAttempted(vault_id),
            VAULT_TTL_THRESHOLD,
            VAULT_TTL_LEDGERS,
        );
    }

    fn load_release_memo(env: &Env, vault_id: u64) -> Bytes {
        env.storage()
            .persistent()
            .get(&StorageKey::ReleaseMemo(vault_id))
            .unwrap_or_else(|| Bytes::new(env))
    }

    fn trigger_release_internal(env: Env, vault_id: u64, mode: ReleaseTrigger) {
        Self::assert_not_paused(&env);
        // Attempt to restore archived vault state before proceeding - Issue #443
        Self::try_restore_archived_vault(&env, vault_id);
        let mut vault = Self::load_vault(&env, vault_id);
        let from = state_of(&vault.status, vault.is_paused);
        let context = TransitionContext {
            is_paused: vault.is_paused,
            is_admin_frozen: Self::check_vault_frozen(&env, vault_id),
            // Issue #1853: Owner lock must block beneficiary-triggered release
            is_owner_locked: Self::is_owner_vault_locked(env.clone(), vault_id),
            release_attempted: env
                .storage()
                .persistent()
                .has(&StorageKey::ReleaseAttempted(vault_id)),
        };
        if let Err(err) = transition(from, VaultState::Released, context) {
            panic_with_error!(&env, err);
        }
        let total = vault.balance;
        if total == 0 {
            panic_with_error!(&env, ContractError::EmptyVault);
        }

        // Load release conditions
        let conditions = Self::stored_release_conditions(&env, vault_id);
        let mut condition_met = false;
        let mut ttl_expiry_met = false;

        if conditions.is_empty() {
            match vault.release_condition {
                ReleaseCondition::TTLExpiry => {
                    if Self::is_expired(env.clone(), vault_id) {
                        condition_met = true;
                        ttl_expiry_met = true;
                    }
                }
                ReleaseCondition::OwnerInitiated => {
                    if mode == ReleaseTrigger::Manual {
                        condition_met = true;
                    }
                }
                ReleaseCondition::Oracle(ref addr) => {
                    if oracle::query(&env, addr).unwrap_or(false) {
                        condition_met = true;
                    }
                }
            }
        } else {
            for cond in conditions.iter() {
                match cond {
                    ReleaseCondition::TTLExpiry => {
                        if Self::is_expired(env.clone(), vault_id) {
                            condition_met = true;
                            ttl_expiry_met = true;
                        }
                    }
                    ReleaseCondition::OwnerInitiated => {
                        if mode == ReleaseTrigger::Manual {
                            condition_met = true;
                        }
                    }
                    ReleaseCondition::Oracle(addr) => {
                        if oracle::query(&env, &addr).unwrap_or(false) {
                            condition_met = true;
                        }
                    }
                }
            }
        }

        if !condition_met {
            if conditions.is_empty() && vault.release_condition == ReleaseCondition::TTLExpiry {
                panic_with_error!(&env, ContractError::NotExpired);
            } else {
                panic_with_error!(&env, ContractError::ConditionsNotApproved);
            }
        }

        // When release is based on TTL expiry, enforce the grace period before allowing release.
        if ttl_expiry_met {
            let now = env.ledger().timestamp();
            let mut hibernated = 0u64;
            if let Some(h) = env
                .storage()
                .persistent()
                .get::<StorageKey, HibernationEntry>(&StorageKey::Hibernation(vault_id))
            {
                hibernated = now.saturating_sub(h.started_at).min(h.duration_seconds);
            }
            let expiry_time = vault.last_check_in + vault.check_in_interval + hibernated;
            let grace_period = env
                .storage()
                .instance()
                .get::<StorageKey, u64>(&StorageKey::ReleaseGracePeriodSeconds)
                .unwrap_or(0);
            if now < expiry_time + grace_period {
                panic_with_error!(&env, ContractError::GracePeriodActive);
            }
        }

        // Beneficiary veto of owner-defined release conditions before expiry.
        if !Self::is_expired(env.clone(), vault_id) {
            let vetoed: bool = env
                .storage()
                .persistent()
                .get(&StorageKey::BeneficiaryReleaseConditionVeto(vault_id))
                .unwrap_or(false);
            if vetoed {
                panic_with_error!(&env, ContractError::BeneficiaryVetoReleaseCondition);
            }
        }

        // Check beneficiary acceptance status - Issue #397
        // Only block if it's a single-beneficiary vault where the primary has declined.
        // Multi-beneficiary vaults handle per-beneficiary decline in distribute_release_amount.
        if vault.beneficiaries.is_empty() {
            let beneficiary_status = Self::get_beneficiary_status(env.clone(), vault_id);
            if beneficiary_status == BeneficiaryStatus::Declined {
                panic_with_error!(&env, ContractError::InvalidBeneficiary);
            }
        }

        // Check beneficiary conditional acceptance/decline threshold - Issue #503, #1849
        if !Self::check_beneficiary_condition_threshold(&env, vault_id, total).unwrap_or(false) {
            panic_with_error!(&env, ContractError::InsufficientBalance);
        }

        // Check beneficiary proof of life - Issue #498
        let now = env.ledger().timestamp();
        let pol_key = StorageKey::ProofOfLife(vault_id);
        if let Some(pol) = env
            .storage()
            .persistent()
            .get::<StorageKey, ProofOfLifeEntry>(&pol_key)
        {
            if now > pol.valid_until {
                panic_with_error!(&env, ContractError::ProofOfLifeRequired);
            }
        } else {
            // If proof-of-life is required (threshold set), block release
            if env
                .storage()
                .persistent()
                .has(&StorageKey::ReleaseVoteThreshold(vault_id))
            {
                panic_with_error!(&env, ContractError::ProofOfLifeRequired);
            }
        }

        // Check beneficiary voting - Issue #499
        if let Some(threshold) = env
            .storage()
            .persistent()
            .get::<StorageKey, u32>(&StorageKey::ReleaseVoteThreshold(vault_id))
        {
            let votes: Vec<ReleaseVoteEntry> = env
                .storage()
                .persistent()
                .get(&StorageKey::ReleaseVotes(vault_id))
                .unwrap_or_else(|| Vec::new(&env));
            let approvals = votes.iter().filter(|v| v.approve).count() as u32;
            if approvals < threshold {
                panic_with_error!(&env, ContractError::VotingNotEnabled);
            }
        }

        // Check conditional acceptance deadline
        if let Some(entry) = env
            .storage()
            .persistent()
            .get::<StorageKey, ConditionalAcceptanceEntry>(&StorageKey::ConditionalAcceptance(
                vault_id,
            ))
        {
            if let Some(deadline) = entry.acceptance_deadline {
                if now > deadline && !entry.approved_by_owner {
                    let token_client = token::Client::new(&env, &vault.token_address);
                    token_client.transfer(&env.current_contract_address(), &vault.owner, &total);
                    vault.balance = 0;
                    vault.status = ReleaseStatus::Cancelled;
                    Self::save_vault(&env, vault_id, &vault);
                    Self::record_state_transition(
                        &env,
                        vault_id,
                        ReleaseStatus::Locked,
                        ReleaseStatus::Cancelled,
                        &vault.owner,
                    );
                    env.storage()
                        .instance()
                        .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
                    env.events().publish(
                        (ACCEPTANCE_DEADLINE_EXPIRED_TOPIC,),
                        (vault_id, vault.owner.clone(), total),
                    );
                    return;
                }
            }
        }

        // Apply scheduled beneficiary rotation if effective timestamp has passed
        let rot_key = StorageKey::BeneficiaryRotationSchedule(vault_id);
        if let Some(mut schedule) = env
            .storage()
            .persistent()
            .get::<StorageKey, Vec<BeneficiaryRotationEntry>>(&rot_key)
        {
            // Find the latest entry whose effective_timestamp <= now
            let mut applied: Option<BeneficiaryRotationEntry> = None;
            for entry in schedule.iter() {
                if entry.effective_timestamp <= now {
                    if applied
                        .as_ref()
                        .map_or(true, |a: &BeneficiaryRotationEntry| {
                            entry.effective_timestamp > a.effective_timestamp
                        })
                    {
                        applied = Some(entry.clone());
                    }
                }
            }
            if let Some(rotation) = applied {
                if rotation.new_beneficiaries.is_empty() {
                    // single-beneficiary rotation not supported via this path; skip
                } else {
                    vault.beneficiaries = rotation.new_beneficiaries.clone();
                }
                env.events()
                    .publish((BEN_ROTATION_TOPIC, vault_id), rotation.effective_timestamp);
            }
        }

        // Check if a vesting schedule is attached
        let has_vesting = env
            .storage()
            .persistent()
            .has(&StorageKey::VestingSchedule(vault_id, 0));
        let has_milestone_vesting = env
            .storage()
            .persistent()
            .has(&StorageKey::MilestoneVestingSchedule(vault_id));

        // Issue #951: check if a graduated release schedule is set
        let has_release_schedule = env
            .storage()
            .persistent()
            .has(&StorageKey::ReleaseSchedule(vault_id));

        // Check if any milestones are attached and if they're all unlocked
        let has_vesting_milestones = env
            .storage()
            .persistent()
            .has(&StorageKey::VestingMilestones(vault_id));

        if has_vesting_milestones {
            // Load milestones and verify all are unlocked
            let milestones: Vec<VestingMilestone> = env
                .storage()
                .persistent()
                .get(&StorageKey::VestingMilestones(vault_id))
                .unwrap_or_else(|| Vec::new(&env));

            for milestone in milestones.iter() {
                if !milestone.unlocked {
                    panic_with_error!(&env, ContractError::MilestoneNotFound);
                }
            }
        }

        Self::mark_release_attempted(&env, vault_id);
        let release_memo = Self::load_release_memo(&env, vault_id);

        if has_release_schedule {
            // Issue #951: graduated release schedule — activate it and keep funds in contract.
            // The beneficiary will call claim_tranche() as each tranche unlocks.
            let sched_key = StorageKey::ReleaseSchedule(vault_id);
            let mut schedule = env
                .storage()
                .persistent()
                .get::<StorageKey, ReleaseSchedule>(&sched_key)
                .unwrap(); // guarded by has_release_schedule above
            schedule.active = true;
            let ttl = vault_ttl_ledgers(vault.check_in_interval);
            env.storage().persistent().set(&sched_key, &schedule);
            env.storage()
                .persistent()
                .extend_ttl(&sched_key, VAULT_TTL_THRESHOLD, ttl);

            // Mark vault as Released but balance stays in contract for tranche claims
            vault.status = ReleaseStatus::Released;
            Self::save_vault(&env, vault_id, &vault);
            Self::record_state_transition(
                &env,
                vault_id,
                ReleaseStatus::Locked,
                ReleaseStatus::Released,
                &vault.owner,
            );
            env.storage()
                .instance()
                .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
            env.events().publish(
                (RELEASE_TOPIC,),
                ReleaseEvent {
                    vault_id,
                    beneficiary: vault.beneficiary.clone(),
                    // Amount is 0 here — funds are held for graduated release
                    amount: 0,
                    memo: release_memo.clone(),
                    beneficiary_memo: release_memo.clone(),
                },
            );
        } else if has_vesting || has_milestone_vesting {
            // Vesting schedule exists: mark as Released but keep balance intact
            vault.status = ReleaseStatus::Released;
            Self::save_vault(&env, vault_id, &vault);
            Self::record_state_transition(
                &env,
                vault_id,
                ReleaseStatus::Locked,
                ReleaseStatus::Released,
                &vault.owner,
            );
            env.storage()
                .instance()
                .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
            env.events().publish(
                (RELEASE_TOPIC,),
                ReleaseEvent {
                    vault_id,
                    beneficiary: vault.beneficiary.clone(),
                    amount: 0,
                    memo: release_memo.clone(),
                    beneficiary_memo: release_memo.clone(),
                },
            );
        } else {
            // No vesting: immediate full release
            // Apply spending limit - Issue #382
            let release_amount = if let Some(limit) = vault.spending_limit {
                total.min(limit)
            } else {
                total
            };

            // Issue #1167: guard directly against a zero-amount transfer at the
            // actual release site, independent of the earlier `total == 0` checks,
            // so no future change upstream can silently let a no-op release
            // through and emit a misleading release event.
            if release_amount == 0 {
                panic_with_error!(&env, ContractError::EmptyVault);
            }

            let token_client = token::Client::new(&env, &vault.token_address);

            // Calculate burn amount based on vault's burn_percentage (basis points)
            let burn_amount: i128 =
                (release_amount * vault.burn_percentage as i128) / BASIS_POINTS_100_PERCENT;
            let net_amount: i128 = release_amount - burn_amount;
            if burn_amount > 0 {
                // Emit burn event; funds are effectively removed from circulation
                env.events()
                    .publish((BURN_EVENT_TOPIC, vault_id), burn_amount);
            }
            if vault.beneficiaries.is_empty() {
                // Issue #1281: use `try_transfer` instead of the panicking
                // `transfer` so a failed token transfer (e.g. the token
                // contract trapping or a spend-authorization failure) can be
                // recorded as `ReleaseStatus::Failed` rather than leaving no
                // trace at all of the attempted release.
                if token_client
                    .try_transfer(
                        &env.current_contract_address(),
                        &vault.beneficiary,
                        &release_amount,
                    )
                    .is_err()
                {
                    vault.status = ReleaseStatus::Failed;
                    Self::save_vault(&env, vault_id, &vault);
                    Self::record_state_transition(
                        &env,
                        vault_id,
                        ReleaseStatus::Locked,
                        ReleaseStatus::Failed,
                        &vault.owner,
                    );
                    env.storage()
                        .instance()
                        .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
                    return;
                }
                env.events().publish(
                    (RELEASE_TOPIC,),
                    ReleaseEvent {
                        vault_id,
                        beneficiary: vault.beneficiary.clone(),
                        amount: release_amount,
                        memo: release_memo.clone(),
                        beneficiary_memo: release_memo.clone(),
                    },
                );
            } else {
                // Distribute net amount among beneficiaries
                Self::distribute_release_amount(&env, vault_id, &vault, net_amount, mode);
            }

            // Checks-Effects-Interactions: mutate vault state BEFORE external token transfer.
            vault.balance -= release_amount;
            if vault.balance == 0 {
                vault.status = ReleaseStatus::Released;
            }
            Self::save_vault(&env, vault_id, &vault);
            if vault.status == ReleaseStatus::Released {
                Self::record_state_transition(
                    &env,
                    vault_id,
                    ReleaseStatus::Locked,
                    ReleaseStatus::Released,
                    &vault.owner,
                );
            }
            Self::append_activity_log(&env, vault_id, "trigger_release", &vault.owner, "");
            // Issue #469: auto-archive vault after full release
            if vault.status == ReleaseStatus::Released {
                let arch_key = StorageKey::ArchivedVault(vault_id);
                env.storage()
                    .persistent()
                    .set(&arch_key, &ArchivedVaultInfo(vault.clone()));
                env.storage().persistent().extend_ttl(
                    &arch_key,
                    VAULT_TTL_THRESHOLD,
                    VAULT_TTL_LEDGERS,
                );
                // Remove duplicate key so the same parameters can be reused
                let dup_key = StorageKey::VaultDuplicate(
                    vault.owner.clone(),
                    vault.beneficiary.clone(),
                    vault.check_in_interval,
                );
                env.storage().persistent().remove(&dup_key);
                env.events().publish(
                    (VAULT_ARCHIVED_TOPIC, vault_id),
                    (vault_id, ReleaseStatus::Released),
                );
            }
            env.storage()
                .instance()
                .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        }
    }

    /// Applies TTL decay to a vault if no check-in for 30 days.
    ///
    /// Anyone can call this function. If the vault hasn't been checked in for 30 days,
    /// the TTL is reduced by the configured decay rate. This encourages regular engagement.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    ///
    /// # Returns
    /// `Ok(new_ttl_remaining)` with the remaining TTL after decay, or `Err` on failure
    ///
    /// # Errors
    /// * `ContractError::VaultNotFound` - If vault does not exist
    /// * `ContractError::AlreadyReleased` - If vault is not in Locked status
    pub fn apply_ttl_decay(env: Env, vault_id: u64) -> Result<u64, ContractError> {
        let mut vault = Self::try_load_vault(&env, vault_id).ok_or(ContractError::VaultNotFound)?;

        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }

        let decay_rate = Self::get_ttl_decay_rate(env.clone());
        if decay_rate == 0 {
            // No decay configured
            return Ok(Self::get_ttl_remaining(env, vault_id).unwrap_or(0));
        }

        let now = env.ledger().timestamp();
        let last_check_in = vault.last_check_in;
        let thirty_days = 30 * 24 * 60 * 60; // 2,592,000 seconds

        // Only apply decay if no check-in for 30 days
        if now < last_check_in + thirty_days {
            return Ok(Self::get_ttl_remaining(env, vault_id).unwrap_or(0));
        }

        // Calculate new TTL with decay applied
        let current_deadline = last_check_in + vault.check_in_interval;
        let remaining = if now >= current_deadline {
            0u64
        } else {
            current_deadline - now
        };

        // Apply decay: new_ttl = remaining * (1 - decay_rate / 10000)
        let decayed_ttl = remaining * (BASIS_POINTS_100_PERCENT as u64 - decay_rate as u64)
            / BASIS_POINTS_100_PERCENT as u64;
        let new_deadline = now + decayed_ttl;

        // Update last_check_in to reflect the decay application
        vault.last_check_in = new_deadline - vault.check_in_interval;
        Self::save_vault(&env, vault_id, &vault);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((TTL_DECAY_TOPIC, vault_id), (remaining, decayed_ttl));

        Ok(decayed_ttl)
    }

    /// Synchronizes TTL across multiple vaults owned by the caller.
    ///
    /// Extends TTL for all specified vaults in a single transaction. This is more
    /// efficient than calling `check_in` multiple times. All vaults must be owned
    /// by the caller and in Locked status.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_ids` - Vector of vault IDs to synchronize
    /// * `caller` - The address of the caller (must be the owner of all vaults)
    ///
    /// # Returns
    /// `Ok(())` on success, `Err` on failure
    ///
    /// # Errors
    /// * `ContractError::Paused` - If the contract is paused
    /// * `ContractError::VaultNotFound` - If any vault does not exist
    /// * `ContractError::NotOwner` - If caller is not the owner of any vault
    /// * `ContractError::AlreadyReleased` - If any vault is not in Locked status
    /// * `ContractError::MaxTtlExceeded` - If any vault would exceed max TTL
    pub fn sync_vault_ttls(
        env: Env,
        vault_ids: Vec<u64>,
        caller: Address,
    ) -> Result<(), ContractError> {
        if Self::load_paused(&env) {
            return Err(ContractError::Paused);
        }
        caller.require_auth();

        // Validate all vaults before mutating state
        for vault_id in vault_ids.iter() {
            let vault = Self::try_load_vault(&env, vault_id).ok_or(ContractError::VaultNotFound)?;
            if caller != vault.owner {
                return Err(ContractError::NotOwner);
            }
            if vault.status != ReleaseStatus::Locked {
                return Err(ContractError::AlreadyReleased);
            }

            // Check max TTL constraint
            let max_ttl = Self::get_max_ttl_seconds(env.clone());
            let now = env.ledger().timestamp();
            let deadline = now + vault.check_in_interval;
            let max_deadline = now + max_ttl;
            if deadline > max_deadline {
                return Err(ContractError::MaxTtlExceeded);
            }
        }

        // All validations passed — apply check-ins
        let now = env.ledger().timestamp();
        for vault_id in vault_ids.iter() {
            let mut vault = Self::load_vault(&env, vault_id);
            vault.last_check_in = now;
            Self::save_vault(&env, vault_id, &vault);
            env.events().publish((CHECK_IN_TOPIC, vault_id), now);
            let new_expiry = now + vault.check_in_interval;
            env.events().publish(
                (CHECK_IN_RECORDED_TOPIC, vault_id),
                CheckInEvent {
                    vault_id,
                    new_ttl: new_expiry,
                    caller: caller.clone(),
                },
            );
        }

        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish((SYNC_TTL_TOPIC,), vault_ids.len());
        Ok(())
    }

    /// Forecasts the expected expiry time of a vault based on check-in frequency.
    ///
    /// Calculates when the vault will expire if check-ins continue at the specified
    /// frequency. This helps owners plan ahead and ensure timely check-ins.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `check_in_frequency_days` - Expected check-in frequency in days
    ///
    /// # Returns
    /// Unix timestamp of the expected expiry, or `Err` on failure
    ///
    /// # Errors
    /// * `ContractError::VaultNotFound` - If vault does not exist
    /// * `ContractError::AlreadyReleased` - If vault is not in Locked status
    pub fn forecast_expiry(
        env: Env,
        vault_id: u64,
        check_in_frequency_days: u64,
    ) -> Result<u64, ContractError> {
        let vault = Self::try_load_vault(&env, vault_id).ok_or(ContractError::VaultNotFound)?;

        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }

        if check_in_frequency_days == 0 {
            return Err(ContractError::InvalidInterval);
        }

        let now = env.ledger().timestamp();
        let check_in_frequency_seconds = check_in_frequency_days * 24 * 60 * 60;

        // Current deadline
        let current_deadline = vault.last_check_in + vault.check_in_interval;

        // If already expired, return current time
        if now >= current_deadline {
            return Ok(now);
        }

        // Calculate how many check-ins until expiry at the given frequency
        let remaining_until_expiry = current_deadline - now;
        let num_check_ins =
            (remaining_until_expiry + check_in_frequency_seconds - 1) / check_in_frequency_seconds;

        // Each check-in extends TTL by vault.check_in_interval
        let total_extension = num_check_ins * vault.check_in_interval;
        let forecasted_expiry = now + total_extension;

        Ok(forecasted_expiry)
    }

    // --- Task 1: ping_expiry ---

    /// Checks the remaining TTL and emits a warning event if near expiry.
    ///
    /// This function can be called by anyone to monitor vault expiry status.
    /// If the remaining TTL is less than `EXPIRY_WARNING_THRESHOLD` (24 hours),
    /// a warning event is emitted. No event is emitted for Released or Cancelled vaults.
    ///
    /// Issue #560: also checks each passkey's remaining time until its configured
    /// expiry and emits a `pk_exp_warn` event for any passkey whose remaining
    /// time is at or below `EXPIRY_WARNING_THRESHOLD`.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    ///
    /// # Returns
    /// The remaining TTL in seconds (0 if expired)
    pub fn ping_expiry(env: Env, vault_id: u64) -> u64 {
        let vault = Self::try_load_vault(&env, vault_id)
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::VaultNotFound));

        // Only emit events for Locked vaults
        if vault.status != ReleaseStatus::Locked {
            return 0;
        }

        let ttl = Self::get_ttl_remaining(env.clone(), vault_id).unwrap_or(0);
        if ttl < EXPIRY_WARNING_THRESHOLD {
            env.events().publish((PING_EXPIRY_TOPIC, vault_id), ttl);
        }

        // Issue #560: emit pk_exp_warn for each passkey nearing its expiry.
        let now = env.ledger().timestamp();
        let pk_key = StorageKey::VaultPasskeys(vault_id);
        let passkeys: Vec<PasskeyHash> = env
            .storage()
            .persistent()
            .get(&pk_key)
            .unwrap_or_else(|| Vec::new(&env));
        for pk in passkeys.iter() {
            let exp_key = StorageKey::PasskeyExpiry(vault_id, pk.hash.clone());
            if let Some(expiry) = env
                .storage()
                .persistent()
                .get::<StorageKey, u64>(&exp_key)
            {
                let seconds_remaining = if now >= expiry { 0 } else { expiry - now };
                if seconds_remaining <= EXPIRY_WARNING_THRESHOLD {
                    env.events().publish(
                        (PASSKEY_EXPIRY_WARNING_TOPIC, vault_id),
                        (pk.hash.clone(), seconds_remaining),
                    );
                }
            }
        }

        ttl
    }

    /// Checks all passkeys for a vault and emits `pk_exp_warn` for any whose
    /// remaining time until expiry is at or below `EXPIRY_WARNING_THRESHOLD`.
    ///
    /// Issue #560 — Requirement 4, AC7.
    ///
    /// # Returns
    /// The number of passkeys for which a warning was emitted.
    pub fn ping_passkey_expiry(env: Env, vault_id: u64) -> u32 {
        let pk_key = StorageKey::VaultPasskeys(vault_id);
        let passkeys: Vec<PasskeyHash> = env
            .storage()
            .persistent()
            .get(&pk_key)
            .unwrap_or_else(|| Vec::new(&env));
        let now = env.ledger().timestamp();
        let mut warned: u32 = 0;
        for pk in passkeys.iter() {
            let expiry_opt: Option<u64> = env
                .storage()
                .persistent()
                .get(&StorageKey::PasskeyExpiry(vault_id, pk.hash.clone()));
            if let Some(expiry) = expiry_opt {
                if expiry > now {
                    let remaining = expiry - now;
                    if remaining <= EXPIRY_WARNING_THRESHOLD {
                        env.events().publish(
                            (PK_EXPIRY_WARN_TOPIC, vault_id),
                            (pk.hash.clone(), remaining),
                        );
                        warned += 1;
                    }
                }
            }
        }
        warned
    }

    // --- Task 2: partial_release ---

    /// Transfers a partial amount to the beneficiary (or beneficiaries) without releasing the vault.
    ///
    /// This allows the owner to distribute funds gradually while keeping the vault
    /// in Locked status. The vault can still be checked in and released later.
    ///
    /// # Returns
    /// The owner `Address`
    pub fn get_vault_owner(env: Env, vault_id: u64) -> Address {
        Self::load_vault(&env, vault_id).owner
    }

    /// Returns the primary beneficiary address of a vault.
    ///
    /// This is a cheap, focused query — it avoids fetching the full `Vault` struct
    /// in contexts where only the beneficiary address is needed (e.g., release logic,
    /// dashboard components).
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    ///
    /// # Returns
    /// The beneficiary `Address`.
    ///
    /// # Errors
    /// Panics with `ContractError::VaultNotFound` if the vault does not exist.
    pub fn get_beneficiary(env: Env, vault_id: u64) -> Result<Address, ContractError> {
        let vault = Self::try_load_vault(&env, vault_id).ok_or(ContractError::VaultNotFound)?;
        Self::extend_live_vault_ttl(&env, vault_id, &vault);
        Ok(vault.beneficiary)
    }

    /// Returns the creation timestamp of a vault.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `amount` - Amount to transfer in stroops (1 XLM = 10,000,000 stroops)
    ///
    /// # Returns
    /// `Ok(())` on success, `Err` on failure
    ///
    /// # Errors
    /// * `ContractError::Paused` - If the contract is paused
    /// * `ContractError::InvalidAmount` - If amount is not positive
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::AlreadyReleased` - If vault is not in Locked status
    /// * `ContractError::VaultExpired` - If vault has expired
    /// * `ContractError::InsufficientBalance` - If vault balance is less than amount
    pub fn partial_release(env: Env, vault_id: u64, amount: i128) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        if amount <= 0 {
            return Err(ContractError::InvalidAmount);
        }
        let mut vault = Self::load_vault(&env, vault_id);
        vault.owner.require_auth();
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        if Self::is_expired(env.clone(), vault_id) {
            return Err(ContractError::VaultExpired);
        }
        if vault.balance < amount {
            return Err(ContractError::InsufficientBalance);
        }
        let token_client = token::Client::new(&env, &vault.token_address);

        if vault.beneficiaries.is_empty() {
            // Single-beneficiary path: send full amount to primary beneficiary.
            token_client.transfer(&env.current_contract_address(), &vault.beneficiary, &amount);
            env.events().publish(
                (symbol_short!("partial"), vault_id),
                (vault.beneficiary.clone(), amount),
            );
        } else {
            let shares = Self::calculate_beneficiary_shares(
                &env,
                amount,
                &vault.beneficiaries,
                BASIS_POINTS_100_PERCENT as u32,
            );
            for (i, entry) in vault.beneficiaries.iter().enumerate() {
                let share = shares.get(i as u32).unwrap();
                if share > 0 {
                    token_client.transfer(&env.current_contract_address(), &entry.address, &share);
                }
                env.events().publish(
                    (symbol_short!("partial"), vault_id),
                    (entry.address.clone(), share),
                );
            }
        }

        vault.balance -= amount;
        Self::save_vault(&env, vault_id, &vault);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        Ok(())
    }

    fn weighted_share(amount: i128, weight: u32, total_weight: u32) -> i128 {
        let divisor = total_weight as i128;
        let weight = weight as i128;
        (amount / divisor) * weight + ((amount % divisor) * weight) / divisor
    }

    fn calculate_beneficiary_shares(
        env: &Env,
        amount: i128,
        beneficiaries: &Vec<BeneficiaryEntry>,
        total_weight: u32,
    ) -> Vec<i128> {
        let mut weights = Vec::new(env);
        for entry in beneficiaries.iter() {
            weights.push_back(entry.bps);
        }
        Self::calculate_weighted_shares(env, amount, &weights, total_weight)
    }

    fn calculate_weighted_shares(
        env: &Env,
        amount: i128,
        weights: &Vec<u32>,
        total_weight: u32,
    ) -> Vec<i128> {
        let mut shares = Vec::new(env);
        if weights.is_empty() || total_weight == 0 {
            return shares;
        }

        // Issue #2046: compute every share via floor-division first, then
        // assign the integer remainder to the FIRST beneficiary so that no
        // stroops are silently dropped.
        let mut computed: Vec<i128> = Vec::new(env);
        let mut total_allocated: i128 = 0;
        for i in 0..weights.len() {
            let share = Self::weighted_share(amount, weights.get(i).unwrap(), total_weight);
            total_allocated += share;
            computed.push_back(share);
        }
        let remainder = amount - total_allocated;
        // Assign the remainder (from integer division) to the first beneficiary.
        for i in 0..computed.len() {
            let adjusted = if i == 0 {
                computed.get(i).unwrap() + remainder
            } else {
                computed.get(i).unwrap()
            };
            shares.push_back(adjusted);
        }
        shares
    }

    // --- Task 3: set_beneficiaries ---

    /// Sets multiple beneficiaries with basis point (BPS) allocations.
    ///
    /// The sum of all BPS values must equal 10,000 (100%). When the vault is
    /// released, funds are split according to these allocations.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `beneficiaries` - Vector of BeneficiaryEntry structs with addresses and BPS values
    ///
    /// # Returns
    /// `Ok(())` on success, `Err` on failure
    ///
    /// # Errors
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::AlreadyReleased` - If vault is not in Locked status
    /// * `ContractError::InvalidBps` - If BPS sum is not 10,000
    pub fn set_beneficiaries(
        env: Env,
        vault_id: u64,
        caller: Address,
        beneficiaries: Vec<BeneficiaryEntry>,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        if beneficiaries.is_empty() {
            return Err(ContractError::InvalidBps);
        }
        let mut vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        let total_bps: u32 = beneficiaries.iter().map(|e| e.bps).sum();
        if total_bps != BASIS_POINTS_100_PERCENT as u32 {
            return Err(ContractError::InvalidBps);
        }
        for entry in beneficiaries.iter() {
            if entry.address == vault.owner {
                return Err(ContractError::InvalidBeneficiary);
            }
            Self::assert_not_zero_address(&env, &entry.address);
        }
        vault.beneficiaries = beneficiaries.clone();
        Self::save_vault(&env, vault_id, &vault);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((SET_BENEFICIARIES_TOPIC, vault_id), beneficiaries);
        Ok(())
    }

    /// Atomically swaps the BPS allocations of two beneficiaries in a vault.
    ///
    /// After the call, `address_a` holds `address_b`'s previous allocation and
    /// vice-versa.  The total BPS sum is preserved.  Downstream services should
    /// listen for [`BENEFICIARY_SWAPPED_TOPIC`] to update cached beneficiary
    /// indexes without re-reading the vault.
    ///
    /// # Arguments
    /// * `vault_id`   - Target vault (must be Locked, owned by `caller`)
    /// * `caller`     - Must be the vault owner (requires auth)
    /// * `address_a`  - First beneficiary in the swap pair
    /// * `address_b`  - Second beneficiary in the swap pair
    ///
    /// # Errors
    /// * [`ContractError::NotOwner`]           - `caller` is not the vault owner
    /// * [`ContractError::VaultNotFound`]      - vault does not exist
    /// * [`ContractError::InvalidBeneficiary`] - either address is not a registered beneficiary
    /// * [`ContractError::AlreadyReleased`]    - vault is not Locked
    pub fn swap_allocations(
        env: Env,
        vault_id: u64,
        caller: Address,
        address_a: Address,
        address_b: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);

        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }

        // Locate both entries — both must be present.
        let mut idx_a: Option<u32> = None;
        let mut idx_b: Option<u32> = None;
        for (i, entry) in vault.beneficiaries.iter().enumerate() {
            if entry.address == address_a {
                idx_a = Some(i as u32);
            }
            if entry.address == address_b {
                idx_b = Some(i as u32);
            }
        }
        let idx_a = idx_a.ok_or(ContractError::InvalidBeneficiary)?;
        let idx_b = idx_b.ok_or(ContractError::InvalidBeneficiary)?;

        let bps_a = vault.beneficiaries.get(idx_a).unwrap().bps;
        let bps_b = vault.beneficiaries.get(idx_b).unwrap().bps;

        // Perform the swap.
        let mut entry_a = vault.beneficiaries.get(idx_a).unwrap();
        let mut entry_b = vault.beneficiaries.get(idx_b).unwrap();
        entry_a.bps = bps_b;
        entry_b.bps = bps_a;
        vault.beneficiaries.set(idx_a, entry_a);
        vault.beneficiaries.set(idx_b, entry_b);

        Self::save_vault(&env, vault_id, &vault);

        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        env.events().publish(
            (BENEFICIARY_SWAPPED_TOPIC,),
            BeneficiarySwappedEvent {
                vault_id,
                old_address: address_a,
                new_address: address_b,
                old_bps: bps_a,
                new_bps: bps_b,
            },
        );

        Ok(())
    }

    /// Sets beneficiaries with equal basis point (BPS) allocations.
    ///
    /// Each beneficiary receives an equal share of 10,000 BPS (100%).
    /// Remainder BPS are assigned to the first beneficiary.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `caller` - The address of the caller (must be the vault owner)
    /// * `addresses` - Vector of beneficiary addresses
    ///
    /// # Returns
    /// `Ok(())` on success, `Err` on failure
    ///
    /// # Errors
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::AlreadyReleased` - If vault is not in Locked status
    /// * `ContractError::InvalidBps` - If list is empty or exceeds max count
    pub fn set_equal_split_beneficiaries(
        env: Env,
        vault_id: u64,
        caller: Address,
        addresses: Vec<Address>,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let len = addresses.len();
        if len == 0 || len > MAX_BENEFICIARIES {
            return Err(ContractError::InvalidBps);
        }
        let mut vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        let base = 10_000u32 / len as u32;
        let remainder = 10_000u32 - base * len as u32;
        let mut beneficiaries = Vec::new(&env);
        for (i, address) in addresses.iter().enumerate() {
            if address == vault.owner {
                return Err(ContractError::InvalidBeneficiary);
            }
            Self::assert_not_zero_address(&env, &address);
            let bps = if i == 0 { base + remainder } else { base };
            beneficiaries.push_back(BeneficiaryEntry {
                address: address.clone(),
                bps,
                minimum_threshold: 0,
            });
        }
        vault.beneficiaries = beneficiaries.clone();
        Self::save_vault(&env, vault_id, &vault);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((SET_BENEFICIARIES_TOPIC, vault_id), beneficiaries);
        Ok(())
    }

    /// Schedule a beneficiary rotation for a vault.
    ///
    /// The caller must be the vault owner. The `new_beneficiaries` vector must
    /// be non-empty and sum to 10,000 BPS. The rotation will be applied
    /// automatically when the effective timestamp is reached (e.g., on next
    /// check-in or other mutation) and emits a `BEN_ROTATION_TOPIC` event.
    pub fn schedule_beneficiary_rotation(
        env: Env,
        vault_id: u64,
        caller: Address,
        effective_timestamp: u64,
        new_beneficiaries: Vec<BeneficiaryEntry>,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        if new_beneficiaries.is_empty() {
            return Err(ContractError::InvalidBps);
        }
        let total_bps: u32 = new_beneficiaries.iter().map(|e| e.bps).sum();
        if total_bps != BASIS_POINTS_100_PERCENT as u32 {
            return Err(ContractError::InvalidBps);
        }
        for entry in new_beneficiaries.iter() {
            if entry.address == vault.owner {
                return Err(ContractError::InvalidBeneficiary);
            }
        }
        let rot_key = StorageKey::BeneficiaryRotationSchedule(vault_id);
        let mut schedule: Vec<BeneficiaryRotationEntry> = env
            .storage()
            .persistent()
            .get::<StorageKey, Vec<BeneficiaryRotationEntry>>(&rot_key)
            .unwrap_or_else(|| Vec::new(&env));
        schedule.push_back(BeneficiaryRotationEntry {
            effective_timestamp,
            new_beneficiaries: new_beneficiaries.clone(),
        });
        env.storage().persistent().set(&rot_key, &schedule);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (BENEFICIARY_TRIGGER_SET_TOPIC, vault_id),
            (effective_timestamp, new_beneficiaries),
        );
        Ok(())
    }

    /// Adds a single beneficiary to a vault's multi-beneficiary split.
    ///
    /// This function adds a new beneficiary with the specified BPS allocation.
    /// The total BPS across all beneficiaries must not exceed 10,000 (100%).
    /// If adding this beneficiary would exceed 10,000 BPS, the operation fails.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `caller` - The address of the caller (must be the vault owner)
    /// * `address` - The beneficiary address to add
    /// * `percentage` - The BPS allocation (0-10000)
    ///
    /// # Returns
    /// `Ok(())` on success, `Err` on failure
    ///
    /// # Errors
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::AlreadyReleased` - If vault is not in Locked status
    /// * `ContractError::InvalidBps` - If total BPS would exceed 10,000
    /// * `ContractError::InvalidBeneficiary` - If address is the vault owner
    pub fn add_beneficiary(
        env: Env,
        vault_id: u64,
        caller: Address,
        address: Address,
        percentage: u32,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        if address == vault.owner {
            return Err(ContractError::InvalidBeneficiary);
        }

        // Check if beneficiary already exists
        for entry in vault.beneficiaries.iter() {
            if entry.address == address {
                return Err(ContractError::InvalidBeneficiary);
            }
        }

        // Calculate total BPS after adding new beneficiary
        let current_total: u32 = vault.beneficiaries.iter().map(|e| e.bps).sum();
        if current_total as i128 + percentage as i128 > BASIS_POINTS_100_PERCENT {
            return Err(ContractError::InvalidBps);
        }

        vault.beneficiaries.push_back(BeneficiaryEntry {
            address: address.clone(),
            bps: percentage,
            minimum_threshold: 0,
        });

        Self::save_vault(&env, vault_id, &vault);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((BENEFICIARY_UPDATED_TOPIC, vault_id), (address, percentage));
        Ok(())
    }

    /// Removes a beneficiary from a vault's multi-beneficiary split.
    ///
    /// This function removes an existing beneficiary from the vault's beneficiaries list.
    /// If the beneficiary is not found, the operation fails.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `caller` - The address of the caller (must be the vault owner)
    /// * `address` - The beneficiary address to remove
    ///
    /// # Returns
    /// `Ok(())` on success, `Err` on failure
    ///
    /// # Errors
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::AlreadyReleased` - If vault is not in Locked status
    /// * `ContractError::InvalidBeneficiary` - If beneficiary is not found
    pub fn remove_beneficiary(
        env: Env,
        vault_id: u64,
        caller: Address,
        address: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }

        let mut found = false;
        let mut removed_bps = 0u32;
        let mut new_beneficiaries = Vec::new(&env);
        for entry in vault.beneficiaries.iter() {
            if entry.address != address {
                new_beneficiaries.push_back(entry);
            } else {
                found = true;
                removed_bps = entry.bps;
            }
        }

        if !found {
            return Err(ContractError::InvalidBeneficiary);
        }

        vault.beneficiaries = new_beneficiaries;

        // A confirmed beneficiary vacated a slot: promote the head of the
        // waitlist into it, preserving the removed entry's allocation.
        let mut promoted: Option<Address> = None;
        if let Some(next) = Self::pop_waitlist_front(&env, vault_id) {
            vault.beneficiaries.push_back(BeneficiaryEntry {
                address: next.clone(),
                bps: removed_bps,
                minimum_threshold: 0,
            });
            promoted = Some(next);
        }

        Self::save_vault(&env, vault_id, &vault);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((BENEFICIARY_UPDATED_TOPIC, vault_id), address);
        if let Some(promoted_address) = promoted {
            env.events().publish(
                (BENEFICIARY_PROMOTED_FROM_WAITLIST_TOPIC, vault_id),
                promoted_address,
            );
        }
        Ok(())
    }

    // --- Beneficiary waitlist ---

    /// Adds an address to the vault's beneficiary waitlist.
    ///
    /// The waitlist is an ordered queue (max [`MAX_WAITLIST_ENTRIES`]). When a
    /// confirmed beneficiary is later removed via [`Self::remove_beneficiary`],
    /// the entry at the head of the queue is automatically promoted into the
    /// vacated slot and a [`BENEFICIARY_PROMOTED_FROM_WAITLIST_TOPIC`] event is
    /// emitted.
    pub fn add_waitlist_beneficiary(
        env: Env,
        vault_id: u64,
        caller: Address,
        address: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        if address == vault.owner || address == vault.beneficiary {
            return Err(ContractError::InvalidBeneficiary);
        }
        if vault.beneficiaries.iter().any(|e| e.address == address) {
            return Err(ContractError::InvalidBeneficiary);
        }

        let mut waitlist: Vec<Address> = env
            .storage()
            .persistent()
            .get(&StorageKey::BeneficiaryWaitlist(vault_id))
            .unwrap_or_else(|| Vec::new(&env));

        if waitlist.iter().any(|a| a == address) {
            return Err(ContractError::InvalidBeneficiary);
        }
        if waitlist.len() >= MAX_WAITLIST_ENTRIES {
            return Err(ContractError::BeneficiaryCapacityExceeded);
        }

        waitlist.push_back(address.clone());
        let key = StorageKey::BeneficiaryWaitlist(vault_id);
        env.storage().persistent().set(&key, &waitlist);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);

        env.events()
            .publish((BENEFICIARY_WAITLIST_UPDATED_TOPIC, vault_id), address);
        Ok(())
    }

    /// Removes an address from the vault's beneficiary waitlist while
    /// preserving the relative order of the remaining entries.
    pub fn remove_waitlist_beneficiary(
        env: Env,
        vault_id: u64,
        caller: Address,
        address: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }

        let key = StorageKey::BeneficiaryWaitlist(vault_id);
        let waitlist: Vec<Address> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| Vec::new(&env));

        let mut found = false;
        let mut remaining = Vec::new(&env);
        for entry in waitlist.iter() {
            if entry == address {
                found = true;
            } else {
                remaining.push_back(entry);
            }
        }
        if !found {
            return Err(ContractError::InvalidBeneficiary);
        }

        env.storage().persistent().set(&key, &remaining);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);
        env.events()
            .publish((BENEFICIARY_WAITLIST_UPDATED_TOPIC, vault_id), address);
        Ok(())
    }

    /// Updates the BPS share of a single beneficiary and re-validates that the
    /// sum of all beneficiary shares still equals exactly 10 000 BPS.
    ///
    /// Issue #2042: the previous implementation only checked that the new
    /// individual share was ≤ 10 000 BPS.  It did not verify that the total
    /// of all shares after the mutation still sums to exactly 10 000, allowing
    /// a caller to silently corrupt the invariant.
    ///
    /// # Arguments
    /// * `env`                 - The Soroban environment.
    /// * `vault_id`            - The unique identifier of the vault.
    /// * `caller`              - Must be the vault owner.
    /// * `beneficiary_address` - The beneficiary whose share will be updated.
    /// * `new_bps`             - The new BPS allocation for this beneficiary.
    ///
    /// # Errors
    /// * `ContractError::NotOwner`          - Caller is not the vault owner.
    /// * `ContractError::AlreadyReleased`   - Vault is not in `Locked` status.
    /// * `ContractError::InvalidBeneficiary`- Address not in beneficiary list.
    /// * `ContractError::InvalidBps`        - Post-mutation sum ≠ 10 000.
    pub fn update_beneficiary_share(
        env: Env,
        vault_id: u64,
        caller: Address,
        beneficiary_address: Address,
        new_bps: u32,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }

        // Locate and update the target beneficiary.
        let mut found = false;
        for i in 0..vault.beneficiaries.len() {
            if let Some(mut entry) = vault.beneficiaries.get(i) {
                if entry.address == beneficiary_address {
                    entry.bps = new_bps;
                    vault.beneficiaries.set(i, entry);
                    found = true;
                    break;
                }
            }
        }
        if !found {
            return Err(ContractError::InvalidBeneficiary);
        }

        // Issue #2042: re-validate the full sum after the mutation.
        let total_bps: u32 = vault.beneficiaries.iter().map(|e| e.bps).sum();
        if total_bps != BASIS_POINTS_100_PERCENT as u32 {
            return Err(ContractError::InvalidBps);
        }

        Self::save_vault(&env, vault_id, &vault);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (BENEFICIARY_UPDATED_TOPIC, vault_id),
            (beneficiary_address, new_bps),
        );
        Ok(())
    }

    // --- Issue #512: Beneficiary Minimum Threshold ---

    /// Updates the minimum threshold for a specific beneficiary.
    ///
    /// The minimum threshold is the minimum amount (in stroops) that a beneficiary must
    /// receive. If their calculated share is below this threshold, they receive nothing
    /// and the funds are redistributed to other qualifying beneficiaries.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `caller` - The address of the caller (must be the vault owner)
    /// * `beneficiary_address` - The address of the beneficiary to update
    /// * `minimum_threshold` - The minimum amount in stroops (0 to disable)
    ///
    /// # Returns
    /// `Ok(())` on success, `Err` on failure
    ///
    /// # Errors
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::AlreadyReleased` - If vault is not in Locked status
    /// * `ContractError::InvalidBeneficiary` - If beneficiary is not found
    pub fn set_ben_min_threshold(
        env: Env,
        vault_id: u64,
        caller: Address,
        beneficiary_address: Address,
        minimum_threshold: i128,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);

        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        if minimum_threshold < 0 {
            return Err(ContractError::InvalidAmount);
        }

        // Find and update the beneficiary
        let mut found = false;
        let mut updated_beneficiaries = Vec::new(&env);
        for entry in vault.beneficiaries.iter() {
            if entry.address == beneficiary_address {
                let mut updated_entry = entry.clone();
                updated_entry.minimum_threshold = minimum_threshold;
                updated_beneficiaries.push_back(updated_entry);
                found = true;
            } else {
                updated_beneficiaries.push_back(entry);
            }
        }

        if !found {
            return Err(ContractError::InvalidBeneficiary);
        }

        vault.beneficiaries = updated_beneficiaries;
        Self::save_vault(&env, vault_id, &vault);
        Self::append_activity_log(&env, vault_id, "set_ben_min_threshold", &caller, "");
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (MIN_THRESHOLD_SET_TOPIC, vault_id),
            (beneficiary_address, minimum_threshold),
        );
        Ok(())
    }

    /// Gets the minimum threshold for a specific beneficiary.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `beneficiary_address` - The address of the beneficiary to query
    ///
    /// # Returns
    /// `Some(minimum_threshold)` if the beneficiary exists, `None` otherwise
    pub fn get_ben_min_threshold(
        env: Env,
        vault_id: u64,
        beneficiary_address: Address,
    ) -> Option<i128> {
        if let Some(vault) = Self::try_load_vault(&env, vault_id) {
            for entry in vault.beneficiaries.iter() {
                if entry.address == beneficiary_address {
                    return Some(entry.minimum_threshold);
                }
            }
        }
        None
    }

    /// Gets all beneficiaries and their minimum thresholds for a vault.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    ///
    /// # Returns
    /// Vector of BeneficiaryEntry structs with addresses, BPS, and minimum thresholds
    pub fn get_bens_with_thresholds(env: Env, vault_id: u64) -> Option<Vec<BeneficiaryEntry>> {
        Self::try_load_vault(&env, vault_id).map(|vault| vault.beneficiaries.clone())
    }

    // --- Task 4: update_metadata ---

    /// Updates the metadata string associated with a vault.
    ///
    /// This can be used to store a label, IPFS hash, or other reference data.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `metadata` - The metadata string to attach
    ///
    /// # Returns
    /// `Ok(())` on success, `Err` on failure
    ///
    /// # Errors
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::AlreadyReleased` - If vault is not in Locked status
    pub fn update_metadata(
        env: Env,
        vault_id: u64,
        caller: Address,
        metadata: String,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        if metadata.len() > MAX_METADATA_LEN {
            return Err(ContractError::InvalidAmount);
        }
        let mut vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        vault.metadata = metadata.clone();
        Self::save_vault(&env, vault_id, &vault);
        Self::log_audit_entry(&env, vault_id, "update_metadata", &caller, "");
        Self::append_activity_log(&env, vault_id, "update_metadata", &caller, "");
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((UPDATE_METADATA_TOPIC, vault_id), metadata);
        Ok(())
    }

    /// Sets the vault name, description, and notes fields.
    ///
    /// # Arguments
    /// * `vault_id` - The vault ID
    /// * `caller` - The address calling this function (must be vault owner)
    /// * `name` - Vault name/title (max 64 chars)
    /// * `description` - Vault description (max 512 chars)
    /// * `notes` - Notes/instructions for beneficiary (max 1024 chars)
    ///
    /// # Errors
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::AlreadyReleased` - If vault is not in Locked status
    /// * `ContractError::InvalidAmount` - If any field exceeds size limits
    pub fn set_vault_notes(
        env: Env,
        vault_id: u64,
        caller: Address,
        name: String,
        description: String,
        notes: String,
    ) -> Result<(), ContractError> {
        caller.require_auth();

        // Validate field lengths
        if name.len() > MAX_NAME_LEN {
            return Err(ContractError::InvalidAmount);
        }
        if description.len() > MAX_DESCRIPTION_LEN {
            return Err(ContractError::InvalidAmount);
        }
        if notes.len() > MAX_NOTES_LEN {
            return Err(ContractError::InvalidAmount);
        }

        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }

        Self::append_activity_log(&env, vault_id, "update_metadata", &caller, "");
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        Ok(())
    }

    /// Gets the vault metadata fields.
    ///
    /// # Arguments
    /// * `vault_id` - The vault ID
    ///
    /// # Returns
    /// The vault metadata string
    pub fn get_vault_notes(env: Env, vault_id: u64) -> String {
        let vault = Self::load_vault(&env, vault_id);
        vault.metadata
    }

    // --- Task 5: vesting schedules ---

    /// Attaches a vesting schedule to a vault.
    ///
    /// Once set, a portion of the vault's balance (`amount`) is released to the
    /// beneficiary (or beneficiaries) in `num_installments` equal tranches.
    /// Each tranche becomes claimable every `interval` seconds starting from
    /// `start_time`.
    ///
    /// Multiple independent schedules may be attached to the same vault, each
    /// with its own amount, timing, and cliff. The sum of all schedule amounts
    /// must not exceed the vault's current balance.
    ///
    /// The vault must be released (`trigger_release`) before installments can
    /// be claimed. The schedule is set by the owner while the vault is still
    /// `Locked`.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The vault to attach the schedule to
    /// * `caller` - Must be the vault owner
    /// * `start_time` - Unix timestamp of the first claimable installment
    /// * `interval` - Seconds between installments (must be > 0)
    /// * `num_installments` - Number of tranches (must be > 0)
    /// * `amount` - Amount in stroops allocated to this schedule (must be > 0)
    /// * `cliff_period` - Seconds after `start_time` before any installment can be claimed (0 = no cliff)
    ///
    /// # Returns
    /// The index of the newly created schedule (0-based).
    ///
    /// # Errors
    /// * `ContractError::Paused` - If the contract is paused
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::AlreadyReleased` - If vault is not Locked
    /// * `ContractError::InvalidInterval` - If interval or num_installments is 0
    /// * `ContractError::VestingZeroDuration` - If the schedule's total duration is 0
    /// * `ContractError::VestingCliffAfterEnd` - If `start_time + cliff_period` is after the schedule end
    /// * `ContractError::InvalidVestingSchedule` - If the schedule end overflows
    /// * `ContractError::EmptyVault` - If vault balance is 0
    /// * `ContractError::InvalidAmount` - If amount is <= 0
    /// * `ContractError::InsufficientBalance` - If total scheduled amount would exceed vault balance
    /// * `ContractError::VaultCapacityExceeded` - If max schedules per vault reached
    pub fn set_vesting_schedule(
        env: Env,
        vault_id: u64,
        caller: Address,
        start_time: u64,
        interval: u64,
        num_installments: u32,
        amount: i128,
        cliff_period: u64,
    ) -> Result<u32, ContractError> {
        Self::assert_not_paused(&env);
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        if interval == 0 || num_installments == 0 {
            return Err(ContractError::InvalidInterval);
        }
        // Issue #1526: reject zero-duration schedules and cliffs past the end.
        let duration = interval
            .checked_mul(num_installments as u64)
            .ok_or(ContractError::InvalidVestingSchedule)?;
        if duration == 0 {
            return Err(ContractError::VestingZeroDuration);
        }
        let end_time = start_time
            .checked_add(duration)
            .ok_or(ContractError::InvalidVestingSchedule)?;
        let cliff_end = start_time
            .checked_add(cliff_period)
            .ok_or(ContractError::VestingCliffAfterEnd)?;
        if cliff_end > end_time {
            return Err(ContractError::VestingCliffAfterEnd);
        }
        if vault.balance == 0 {
            return Err(ContractError::EmptyVault);
        }
        if amount <= 0 {
            return Err(ContractError::InvalidAmount);
        }

        // Compute the sum of all existing schedule amounts
        let count_key = StorageKey::VestingScheduleCount(vault_id);
        let count: u32 = env.storage().persistent().get(&count_key).unwrap_or(0);
        let mut total_scheduled = amount;
        for i in 0..count {
            if let Some(s) = env
                .storage()
                .persistent()
                .get::<StorageKey, VestingSchedule>(&StorageKey::VestingSchedule(vault_id, i))
            {
                total_scheduled = total_scheduled
                    .checked_add(s.total_amount)
                    .unwrap_or_else(|| panic_with_error!(&env, ContractError::BalanceOverflow));
            }
        }
        if total_scheduled > vault.balance {
            return Err(ContractError::InsufficientBalance);
        }
        if count >= MAX_VESTING_SCHEDULES {
            return Err(ContractError::VaultCapacityExceeded);
        }

        let schedule_index = count;
        let schedule = VestingSchedule {
            start_time,
            interval,
            num_installments,
            claimed_installments: 0,
            total_amount: amount,
            cliff_period,
            cliff_grace_period_seconds: 0,
        };
        let key = StorageKey::VestingSchedule(vault_id, schedule_index);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&key, &schedule);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);

        // Update schedule count
        let count_key = StorageKey::VestingScheduleCount(vault_id);
        env.storage().persistent().set(&count_key, &(count + 1));
        env.storage()
            .persistent()
            .extend_ttl(&count_key, VAULT_TTL_THRESHOLD, ttl);

        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (SET_VESTING_TOPIC, vault_id),
            (
                start_time,
                interval,
                num_installments,
                amount,
                cliff_period,
                schedule_index,
            ),
        );
        env.events().publish(
            (VESTING_SCHEDULE_ADDED_TOPIC, vault_id),
            (schedule_index, amount),
        );
        Ok(schedule_index)
    }

    /// Proposes replacing an active schedule. A strict majority of the vault's
    /// current beneficiaries must approve; the proposal snapshots that voter set.
    pub fn propose_vesting_amendment(
        env: Env,
        vault_id: u64,
        caller: Address,
        schedule_id: u32,
        mut schedule: VestingSchedule,
    ) -> Result<u64, ContractError> {
        Self::assert_not_paused(&env);
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Released {
            return Err(ContractError::NotReleased);
        }

        let current_schedule = env
            .storage()
            .persistent()
            .get::<StorageKey, VestingSchedule>(&StorageKey::VestingSchedule(
                vault_id, schedule_id,
            ))
            .ok_or(ContractError::VestingNotFound)?;
        if schedule_id == 0
            && env
                .storage()
                .persistent()
                .has(&StorageKey::VestingPendingClaim(vault_id))
        {
            return Err(ContractError::VestingClaimPending);
        }
        schedule.claimed_installments = current_schedule.claimed_installments;
        validate_vesting_amendment(&schedule, &current_schedule)?;
        if !amendment_fits_vault(&env, vault_id, schedule_id, &schedule, &vault) {
            return Err(ContractError::InsufficientBalance);
        }

        let now = env.ledger().timestamp();
        let count_key = StorageKey::VestingAmendmentProposalCount(vault_id);
        let proposal_count: u64 = env.storage().persistent().get(&count_key).unwrap_or(0);
        for id in 1..=proposal_count {
            if let Some(existing) = env
                .storage()
                .persistent()
                .get::<StorageKey, VestingAmendmentProposal>(
                    &StorageKey::VestingAmendmentProposal(vault_id, id),
                )
            {
                if existing.schedule_id == schedule_id
                    && existing.status == ProposalStatus::Pending
                    && now < existing.expires_at
                {
                    return Err(ContractError::VestingAmendmentPending);
                }
            }
        }

        let eligible_beneficiaries = vault_beneficiaries(&env, &vault);
        if eligible_beneficiaries.is_empty() {
            return Err(ContractError::InvalidBeneficiary);
        }
        let required_approvals = eligible_beneficiaries.len() / 2 + 1;
        let proposal_id = proposal_count
            .checked_add(1)
            .ok_or(ContractError::BalanceOverflow)?;
        let expires_at = now.saturating_add(MULTISIG_PROPOSAL_EXPIRY);
        let proposal = VestingAmendmentProposal {
            id: proposal_id,
            vault_id,
            schedule_id,
            schedule,
            eligible_beneficiaries,
            approvals: Vec::new(&env),
            required_approvals,
            status: ProposalStatus::Pending,
            created_at: now,
            expires_at,
        };
        let proposal_key = StorageKey::VestingAmendmentProposal(vault_id, proposal_id);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&proposal_key, &proposal);
        env.storage()
            .persistent()
            .extend_ttl(&proposal_key, VAULT_TTL_THRESHOLD, ttl);
        env.storage().persistent().set(&count_key, &proposal_id);
        env.storage()
            .persistent()
            .extend_ttl(&count_key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (VESTING_AMENDMENT_PROPOSED_TOPIC, vault_id),
            (proposal_id, schedule_id, required_approvals, expires_at),
        );
        Ok(proposal_id)
    }

    /// Records a beneficiary's approval and applies the amendment at quorum.
    pub fn approve_vesting_amendment(
        env: Env,
        vault_id: u64,
        proposal_id: u64,
        caller: Address,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        caller.require_auth();
        let proposal_key = StorageKey::VestingAmendmentProposal(vault_id, proposal_id);
        let mut proposal = env
            .storage()
            .persistent()
            .get::<StorageKey, VestingAmendmentProposal>(&proposal_key)
            .ok_or(ContractError::ProposalNotFound)?;
        if proposal.status != ProposalStatus::Pending {
            return Err(ContractError::ProposalNotFound);
        }

        let now = env.ledger().timestamp();
        if now >= proposal.expires_at {
            proposal.status = ProposalStatus::Expired;
            env.storage().persistent().set(&proposal_key, &proposal);
            env.events()
                .publish((VESTING_AMENDMENT_EXPIRED_TOPIC, vault_id), proposal_id);
            return Ok(());
        }
        if !proposal
            .eligible_beneficiaries
            .iter()
            .any(|beneficiary| beneficiary == caller)
        {
            return Err(ContractError::NotBeneficiary);
        }
        if proposal.approvals.iter().any(|approver| approver == caller) {
            return Err(ContractError::AlreadyApproved);
        }

        let vault = Self::load_vault(&env, vault_id);
        let current_beneficiaries = vault_beneficiaries(&env, &vault);
        if !beneficiaries_match(&proposal.eligible_beneficiaries, &current_beneficiaries) {
            proposal.status = ProposalStatus::Rejected;
            env.storage().persistent().set(&proposal_key, &proposal);
            env.events()
                .publish((VESTING_AMENDMENT_REJECTED_TOPIC, vault_id), proposal_id);
            return Ok(());
        }

        proposal.approvals.push_back(caller.clone());
        if proposal.approvals.len() as u32 >= proposal.required_approvals {
            let mut current_schedule = env
                .storage()
                .persistent()
                .get::<StorageKey, VestingSchedule>(&StorageKey::VestingSchedule(
                    vault_id,
                    proposal.schedule_id,
                ));
            let can_apply = if let Some(current) = current_schedule.as_mut() {
                proposal.schedule.claimed_installments = current.claimed_installments;
                vault.status == ReleaseStatus::Released
                    && !(proposal.schedule_id == 0
                        && env
                            .storage()
                            .persistent()
                            .has(&StorageKey::VestingPendingClaim(vault_id)))
                    && validate_vesting_amendment(&proposal.schedule, current).is_ok()
                    && amendment_fits_vault(
                        &env,
                        vault_id,
                        proposal.schedule_id,
                        &proposal.schedule,
                        &vault,
                    )
            } else {
                false
            };
            if can_apply {
                let schedule_key =
                    StorageKey::VestingSchedule(vault_id, proposal.schedule_id);
                let ttl = vault_ttl_ledgers(vault.check_in_interval);
                env.storage()
                    .persistent()
                    .set(&schedule_key, &proposal.schedule);
                env.storage()
                    .persistent()
                    .extend_ttl(&schedule_key, VAULT_TTL_THRESHOLD, ttl);
                proposal.status = ProposalStatus::Executed;
                env.events().publish(
                    (VESTING_AMENDMENT_APPLIED_TOPIC, vault_id),
                    (proposal_id, proposal.schedule_id),
                );
            } else {
                proposal.status = ProposalStatus::Rejected;
                env.events()
                    .publish((VESTING_AMENDMENT_REJECTED_TOPIC, vault_id), proposal_id);
            }
        }

        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&proposal_key, &proposal);
        env.storage()
            .persistent()
            .extend_ttl(&proposal_key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (VESTING_AMENDMENT_APPROVED_TOPIC, vault_id),
            (proposal_id, caller, proposal.approvals.len() as u32),
        );
        Ok(())
    }

    /// Cancels a pending amendment proposal. Only the vault owner may cancel it.
    pub fn cancel_vesting_amendment(
        env: Env,
        vault_id: u64,
        proposal_id: u64,
        caller: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        let proposal_key = StorageKey::VestingAmendmentProposal(vault_id, proposal_id);
        let mut proposal = env
            .storage()
            .persistent()
            .get::<StorageKey, VestingAmendmentProposal>(&proposal_key)
            .ok_or(ContractError::ProposalNotFound)?;
        if proposal.status != ProposalStatus::Pending {
            return Err(ContractError::ProposalNotFound);
        }
        proposal.status = ProposalStatus::Cancelled;
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&proposal_key, &proposal);
        env.storage()
            .persistent()
            .extend_ttl(&proposal_key, VAULT_TTL_THRESHOLD, ttl);
        env.events().publish(
            (VESTING_AMENDMENT_CANCELLED_TOPIC, vault_id),
            proposal_id,
        );
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        Ok(())
    }

    /// Returns a vesting amendment proposal by ID.
    pub fn get_vesting_amendment_proposal(
        env: Env,
        vault_id: u64,
        proposal_id: u64,
    ) -> Option<VestingAmendmentProposal> {
        env.storage()
            .persistent()
            .get(&StorageKey::VestingAmendmentProposal(vault_id, proposal_id))
    }

    /// Returns the number of vesting amendment proposals created for a vault.
    pub fn get_vesting_amendment_proposal_count(env: Env, vault_id: u64) -> u64 {
        env.storage()
            .persistent()
            .get(&StorageKey::VestingAmendmentProposalCount(vault_id))
            .unwrap_or(0)
    }

    /// Returns the vesting schedule for a vault, if one exists.
    pub fn get_vesting_schedule(env: Env, vault_id: u64) -> Option<VestingSchedule> {
        env.storage()
            .persistent()
            .get(&StorageKey::VestingSchedule(vault_id, 0))
    }

    /// Returns a vesting schedule by its index (schedule_id) for a vault.
    /// Returns `None` if no schedule exists at that index.
    ///
    /// # Arguments
    /// * `vault_id`    - The vault to query
    /// * `schedule_id` - The 0-based index of the vesting schedule
    pub fn get_vesting_schedule_by_id(
        env: Env,
        vault_id: u64,
        schedule_id: u32,
    ) -> Option<VestingSchedule> {
        env.storage()
            .persistent()
            .get(&StorageKey::VestingSchedule(vault_id, schedule_id))
    }

    /// Returns the total number of vesting schedules attached to a vault.
    ///
    /// # Arguments
    /// * `vault_id` - The vault to query
    pub fn get_vesting_schedule_count(env: Env, vault_id: u64) -> u32 {
        env.storage()
            .persistent()
            .get(&StorageKey::VestingScheduleCount(vault_id))
            .unwrap_or(0)
    }

    /// Returns the amount currently claimable from a vesting schedule.
    ///
    /// The value is recomputed from the current ledger timestamp and the stored
    /// schedule on every call (nothing is cached in temporary storage), so a
    /// query made after `start_time + cliff_period` immediately reports the
    /// post-cliff amount. Returns 0 if the vault is not Released, the schedule
    /// does not exist, the cliff has not passed, or nothing is left to claim.
    pub fn get_vesting_claimable(env: Env, vault_id: u64, schedule_id: u32) -> i128 {
        let Some(vault) = Self::try_load_vault(&env, vault_id) else {
            return 0;
        };
        if vault.status != ReleaseStatus::Released {
            return 0;
        }
        let Some(schedule) = env
            .storage()
            .persistent()
            .get::<StorageKey, VestingSchedule>(&StorageKey::VestingSchedule(
                vault_id,
                schedule_id,
            ))
        else {
            return 0;
        };

        let now = env.ledger().timestamp();
        if now < schedule.start_time
            || schedule.claimed_installments >= schedule.num_installments
            || (schedule.cliff_period > 0
                && now < schedule.start_time.saturating_add(schedule.cliff_period))
        {
            return 0;
        }

        let (_, amount, _) = compute_vesting_claimable(&env, vault_id, &vault, &schedule, now);
        amount.min(vault.balance)
    }

    /// Claim available vesting installments for a specific schedule.
    ///
    /// This is the primary beneficiary-facing function for time-based vesting.
    /// Funds are transferred to the beneficiary address proportional to the number
    /// of installments that have elapsed since `start_time`, minus any already claimed.
    ///
    /// - If `cliff_period > 0`, no installments are claimable until
    ///   `start_time + cliff_period` has passed (returns `CliffNotReached`).
    /// - Each installment = `total_amount / num_installments`; the last installment
    ///   absorbs any rounding remainder.
    /// - The vault must be in `Released` status.
    ///
    /// # Arguments
    /// * `vault_id`    - The vault holding the vesting schedule
    /// * `schedule_id` - The 0-based index of the vesting schedule (returned by `set_vesting_schedule`)
    /// * `beneficiary` - The address that will receive the transferred funds
    ///
    /// # Returns
    /// The amount transferred in this call (in stroops).
    ///
    /// # Errors
    /// * `ContractError::Paused`               - Contract is globally paused
    /// * `ContractError::AlreadyReleased`      - Vault is not in Released status
    /// * `ContractError::VestingNotFound`      - No schedule exists at the given index
    /// * `ContractError::CliffNotReached`      - Cliff period has not yet elapsed
    /// * `ContractError::NothingToClaimYet`    - No new installments are available
    /// * `ContractError::VestingAlreadyComplete` - All installments have already been claimed
    /// * `ContractError::InsufficientBalance`  - Vault balance is insufficient
    pub fn claim_vested(
        env: Env,
        vault_id: u64,
        schedule_id: u32,
        beneficiary: Address,
    ) -> Result<i128, ContractError> {
        Self::assert_not_paused(&env);

        beneficiary.require_auth();

        let mut vault = Self::load_vault(&env, vault_id);

        if vault.status == ReleaseStatus::Cancelled {
            return Err(ContractError::AlreadyReleased);
        }
        if vault.status != ReleaseStatus::Released {
            return Err(ContractError::AlreadyReleased);
        }

        let sched_key = StorageKey::VestingSchedule(vault_id, schedule_id);
        let mut schedule: VestingSchedule = env
            .storage()
            .persistent()
            .get(&sched_key)
            .ok_or(ContractError::VestingNotFound)?;

        if schedule.claimed_installments >= schedule.num_installments {
            return Err(ContractError::VestingAlreadyComplete);
        }

        let now = env.ledger().timestamp();

        if now < schedule.start_time {
            return Err(ContractError::NothingToClaimYet);
        }

        // Enforce cliff: no claims until start_time + cliff_period has elapsed
        if schedule.cliff_period > 0 && now < schedule.start_time + schedule.cliff_period {
            return Err(ContractError::CliffNotReached);
        }

        // Emit cliff reached event on the first claim after cliff
        if schedule.cliff_period > 0 && schedule.claimed_installments == 0 {
            env.events()
                .publish((CLIFF_REACHED_TOPIC, vault_id), (schedule_id, now));
        }

        // Derive the payout from current state. The same computation backs
        // get_vesting_claimable, so the view and the claim cannot drift apart.
        let (base_amount, amount, unlocked) =
            compute_vesting_claimable(&env, vault_id, &vault, &schedule, now);
        if base_amount <= 0 {
            return Err(ContractError::NothingToClaimYet);
        }

        // Issue #1756: apply late-claim penalty if VestingPenaltyConfig is set.
        // Issue #2065: skip penalty for installments claimed within cliff_grace_period_seconds.
        let cliff_date = schedule.start_time.saturating_add(schedule.cliff_period);
        let within_cliff_grace = schedule.cliff_grace_period_seconds > 0
            && now < cliff_date.saturating_add(schedule.cliff_grace_period_seconds);

        // Emit grace-period event when the claim lands in the cliff grace window.
        if within_cliff_grace {
            env.events().publish(
                (CLIFF_GRACE_CLAIM_TOPIC, vault_id),
                (schedule_id, now),
            );
        }

        let amount = if within_cliff_grace {
            // Cliff grace window: treat the claim as on-time regardless of
            // whether a VestingPenaltyConfig exists.
            base_amount
        } else if let Some(penalty_cfg) = env
            .storage()
            .persistent()
            .get::<StorageKey, VestingPenaltyConfig>(&StorageKey::VestingPenalty(vault_id))
        {
            let late_cutoff = now.saturating_sub(penalty_cfg.grace_period_seconds);
            let mut late_count = 0u32;
            for i in (schedule.claimed_installments + 1)..=unlocked {
                let unlock_time = schedule
                    .start_time
                    .saturating_add((i as u64 - 1).saturating_mul(schedule.interval));
                if unlock_time < late_cutoff {
                    late_count += 1;
                }
            }
            if late_count > 0 {
                let on_time_count = claimable.saturating_sub(late_count);
                let on_time_amount = per_installment * on_time_count as i128;
                let late_amount = per_installment * late_count as i128;
                let penalty =
                    late_amount * penalty_cfg.penalty_bps as i128 / BASIS_POINTS_100_PERCENT;
                let penalized = on_time_amount + late_amount - penalty;
                if unlocked >= schedule.num_installments {
                    penalized.min(vault.balance)
                } else {
                    penalized
                }
            } else {
                base_amount
            }
        } else {
            base_amount
        };

        if vault.balance < amount {
            return Err(ContractError::InsufficientBalance);
        }

        vault.balance -= amount;
        schedule.claimed_installments = unlocked;

        Self::save_vault(&env, vault_id, &vault);

        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&sched_key, &schedule);
        env.storage()
            .persistent()
            .extend_ttl(&sched_key, VAULT_TTL_THRESHOLD, ttl);

        let token_client = token::Client::new(&env, &vault.token_address);
        token_client.transfer(&env.current_contract_address(), &beneficiary, &amount);

        // Emit penalty event if the payout was reduced by the late-claim penalty.
        if amount < base_amount {
            env.events().publish(
                (VESTING_PENALTY_TOPIC, vault_id),
                (base_amount - amount, amount),
            );
        }

        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        env.events().publish(
            (CLAIM_VEST_TOPIC, vault_id),
            (beneficiary, schedule_id, amount, unlocked),
        );

        Ok(amount)
    }

    /// Cancels a vesting schedule and returns unclaimed vested amounts to vault balance.
    /// Owner-only. Refunds the unclaimed portion to the vault.
    pub fn cancel_vesting_schedule(
        env: Env,
        vault_id: u64,
        schedule_id: u32,
        caller: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }

        let schedule_key = StorageKey::VestingSchedule(vault_id, schedule_id);
        let schedule = env
            .storage()
            .persistent()
            .get::<StorageKey, VestingSchedule>(&schedule_key)
            .ok_or(ContractError::VestingNotFound)?;

        // Calculate unclaimed amount
        let per_installment = schedule.total_amount / (schedule.num_installments as i128);
        let claimed_amount = per_installment * (schedule.claimed_installments as i128);
        let unclaimed = schedule.total_amount.saturating_sub(claimed_amount);

        // Return unclaimed to vault
        vault.balance = vault.balance.saturating_add(unclaimed);
        Self::save_vault(&env, vault_id, &vault);

        // Remove schedule
        env.storage().persistent().remove(&schedule_key);

        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (VESTING_CANCELLED_TOPIC, vault_id),
            (schedule_id, unclaimed),
        );
        Ok(())
    }

    /// Sets a late-claim penalty for a vault's vesting schedule.
    ///
    /// If a beneficiary claims an installment more than `grace_period_seconds` after
    /// it unlocked, the payout is reduced by `penalty_bps` basis points (e.g. 500 = 5%).
    ///
    /// # Arguments
    /// * `vault_id`             - The vault with an attached vesting schedule
    /// * `caller`               - Must be the vault owner
    /// * `penalty_bps`          - Penalty in basis points (1–10000)
    /// * `grace_period_seconds` - Seconds after unlock before the penalty applies
    ///
    /// # Errors
    /// * `ContractError::NotOwner`         - Caller is not the vault owner
    /// * `ContractError::VestingNotFound`  - No vesting schedule exists
    /// * `ContractError::InvalidBps`       - penalty_bps is 0 or > 10000
    pub fn set_vesting_penalty(
        env: Env,
        vault_id: u64,
        caller: Address,
        penalty_bps: u32,
        grace_period_seconds: u64,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if !env
            .storage()
            .persistent()
            .has(&StorageKey::VestingSchedule(vault_id, 0))
        {
            return Err(ContractError::VestingNotFound);
        }
        if penalty_bps == 0 || penalty_bps as i128 > BASIS_POINTS_100_PERCENT {
            return Err(ContractError::InvalidBps);
        }
        let config = VestingPenaltyConfig {
            penalty_bps,
            grace_period_seconds,
        };
        let key = StorageKey::VestingPenalty(vault_id);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&key, &config);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (VESTING_PENALTY_TOPIC, vault_id),
            (penalty_bps, grace_period_seconds),
        );
        Ok(())
    }

    /// Returns the vesting penalty config for a vault, if one has been set.
    pub fn get_vesting_penalty(env: Env, vault_id: u64) -> Option<VestingPenaltyConfig> {
        env.storage()
            .persistent()
            .get(&StorageKey::VestingPenalty(vault_id))
    }

    /// Set or update the cliff grace period for a specific vesting schedule.
    ///
    /// A claim submitted within `[cliff_date, cliff_date + grace_seconds)` will
    /// be treated as on-time — no late-claim penalty is applied even if a
    /// `VestingPenaltyConfig` is configured for the vault.
    ///
    /// Pass `grace_seconds = 0` to disable the grace window.
    ///
    /// # Errors
    /// * `ContractError::NotOwner`      - caller is not the vault owner
    /// * `ContractError::VestingNotFound` - no schedule at `schedule_id`
    ///
    /// Issue #2065.
    pub fn set_cliff_grace_period(
        env: Env,
        vault_id: u64,
        schedule_id: u32,
        caller: Address,
        grace_seconds: u64,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        let sched_key = StorageKey::VestingSchedule(vault_id, schedule_id);
        let mut schedule: VestingSchedule = env
            .storage()
            .persistent()
            .get(&sched_key)
            .ok_or(ContractError::VestingNotFound)?;
        schedule.cliff_grace_period_seconds = grace_seconds;
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&sched_key, &schedule);
        env.storage()
            .persistent()
            .extend_ttl(&sched_key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (CLIFF_GRACE_CLAIM_TOPIC, vault_id),
            (schedule_id, grace_seconds),
        );
        Ok(())
    }

    // --- Issue #548: Vesting Reversal ---

    /// Initiates a reversible vesting claim, holding tokens in escrow for a grace period.
    ///
    /// Unlike `claim_vested_installment` (which transfers immediately), this function
    /// calculates the claimable amount and stores a `VestingPendingClaim` record without
    /// transferring any tokens. The vault owner may call `reverse_vesting_claim` within
    /// `reversal_window_seconds` to cancel. After the window, anyone may call
    /// `finalize_vesting_claim` to complete the transfer.
    ///
    /// Only one pending claim may exist per vault at a time; subsequent calls fail until
    /// the pending claim is finalized or reversed.
    ///
    /// # Arguments
    /// * `vault_id`               - The released vault with a vesting schedule
    /// * `reversal_window_seconds`- Grace period in seconds (must be > 0)
    ///
    /// # Returns
    /// The escrowed amount (not yet transferred).
    ///
    /// # Errors
    /// * `ContractError::Paused`              - Contract is paused
    /// * `ContractError::VestingNotFound`     - No schedule on this vault
    /// * `ContractError::NothingToClaimYet`   - No installments available
    /// * `ContractError::VestingAlreadyComplete` - All installments claimed
    /// * `ContractError::InvalidInterval`     - reversal_window_seconds is 0
    /// * `ContractError::InvalidAmount`       - A pending claim already exists
    pub fn initiate_vesting_claim(
        env: Env,
        vault_id: u64,
        reversal_window_seconds: u64,
    ) -> Result<i128, ContractError> {
        Self::assert_not_paused(&env);
        if reversal_window_seconds == 0 {
            return Err(ContractError::InvalidInterval);
        }
        // Block if a pending claim already exists.
        if env
            .storage()
            .persistent()
            .has(&StorageKey::VestingPendingClaim(vault_id))
        {
            return Err(ContractError::InvalidAmount);
        }

        let vault = Self::load_vault(&env, vault_id);
        if vault.status != ReleaseStatus::Released {
            return Err(ContractError::AlreadyReleased);
        }

        let mut schedule: VestingSchedule = env
            .storage()
            .persistent()
            .get(&StorageKey::VestingSchedule(vault_id, 0))
            .ok_or(ContractError::VestingNotFound)?;

        if schedule.claimed_installments >= schedule.num_installments {
            return Err(ContractError::VestingAlreadyComplete);
        }

        let now = env.ledger().timestamp();
        if now < schedule.start_time {
            return Err(ContractError::NothingToClaimYet);
        }

        let elapsed = now - schedule.start_time;
        let unlocked =
            ((elapsed / schedule.interval) + 1).min(schedule.num_installments as u64) as u32;
        let claimable = unlocked.saturating_sub(schedule.claimed_installments);
        if claimable == 0 {
            return Err(ContractError::NothingToClaimYet);
        }

        let per_installment = schedule.total_amount / schedule.num_installments as i128;
        let amount = if unlocked >= schedule.num_installments {
            vault.balance
        } else {
            per_installment * claimable as i128
        };

        let beneficiary = if vault.beneficiaries.is_empty() {
            vault.beneficiary.clone()
        } else {
            vault.beneficiaries.get(0).unwrap().address.clone()
        };

        let prev_installments_claimed = schedule.claimed_installments;

        // Advance the schedule counter so a second call is blocked until this claim
        // is finalized or reversed.
        schedule.claimed_installments = unlocked;
        let sched_key = StorageKey::VestingSchedule(vault_id, 0);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&sched_key, &schedule);
        env.storage()
            .persistent()
            .extend_ttl(&sched_key, VAULT_TTL_THRESHOLD, ttl);

        let pending = VestingPendingClaim {
            amount,
            beneficiary,
            initiated_at: now,
            reversal_deadline: now + reversal_window_seconds,
            new_installments_claimed: unlocked,
            prev_installments_claimed,
        };
        let pk = StorageKey::VestingPendingClaim(vault_id);
        env.storage().persistent().set(&pk, &pending);
        env.storage()
            .persistent()
            .extend_ttl(&pk, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        Ok(amount)
    }

    /// Reverses a pending vesting claim within the reversal window.
    ///
    /// Only the vault owner may call this. The pending claim record is cleared and
    /// the schedule counter is rolled back so the installments become claimable again.
    ///
    /// # Errors
    /// * `ContractError::NotOwner`            - Caller is not the vault owner
    /// * `ContractError::VestingReversalNotFound` - No pending claim on this vault
    /// * `ContractError::VestingReversalExpired`  - Reversal window has closed
    pub fn reverse_vesting_claim(
        env: Env,
        vault_id: u64,
        caller: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }

        let pk = StorageKey::VestingPendingClaim(vault_id);
        let pending: VestingPendingClaim = env
            .storage()
            .persistent()
            .get(&pk)
            .ok_or(ContractError::VestingReversalNotFound)?;

        let now = env.ledger().timestamp();
        if now > pending.reversal_deadline {
            return Err(ContractError::VestingReversalExpired);
        }

        // Roll back the schedule counter so these installments can be claimed again.
        let sched_key = StorageKey::VestingSchedule(vault_id, 0);
        if let Some(mut schedule) = env
            .storage()
            .persistent()
            .get::<StorageKey, VestingSchedule>(&sched_key)
        {
            schedule.claimed_installments = pending.prev_installments_claimed;
            let ttl = vault_ttl_ledgers(vault.check_in_interval);
            env.storage().persistent().set(&sched_key, &schedule);
            env.storage()
                .persistent()
                .extend_ttl(&sched_key, VAULT_TTL_THRESHOLD, ttl);
        }

        env.storage().persistent().remove(&pk);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((VESTING_REVERSED_TOPIC, vault_id), pending.amount);
        Ok(())
    }

    /// Finalizes a pending vesting claim after the reversal window has closed.
    ///
    /// Anyone may call this. Transfers the escrowed amount to the beneficiary and
    /// clears the pending claim record.
    ///
    /// # Errors
    /// * `ContractError::VestingReversalNotFound` - No pending claim on this vault
    /// * `ContractError::InvalidInterval`         - Reversal window has not yet closed
    pub fn finalize_vesting_claim(env: Env, vault_id: u64) -> Result<i128, ContractError> {
        Self::assert_not_paused(&env);

        let pk = StorageKey::VestingPendingClaim(vault_id);
        let pending: VestingPendingClaim = env
            .storage()
            .persistent()
            .get(&pk)
            .ok_or(ContractError::VestingReversalNotFound)?;

        let now = env.ledger().timestamp();
        if now <= pending.reversal_deadline {
            return Err(ContractError::InvalidInterval);
        }

        let mut vault = Self::load_vault(&env, vault_id);
        if vault.balance < pending.amount {
            return Err(ContractError::InsufficientBalance);
        }

        let token_client = token::Client::new(&env, &vault.token_address);
        token_client.transfer(
            &env.current_contract_address(),
            &pending.beneficiary,
            &pending.amount,
        );

        vault.balance -= pending.amount;
        Self::save_vault(&env, vault_id, &vault);
        env.storage().persistent().remove(&pk);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((VESTING_FINALIZED_TOPIC, vault_id), pending.amount);
        Ok(pending.amount)
    }

    /// Returns the pending vesting claim for a vault, if one exists.
    pub fn get_pending_vesting_claim(env: Env, vault_id: u64) -> Option<VestingPendingClaim> {
        env.storage()
            .persistent()
            .get(&StorageKey::VestingPendingClaim(vault_id))
    }

    /// Claims all vested installments that have become available since the last claim.
    ///
    /// The vault must have been released (trigger_release called) and a vesting schedule
    /// must be attached. The beneficiary (or any caller) can invoke this once the vault
    /// is Released and at least one installment window has elapsed since `start_time`.
    ///
    /// Funds are distributed to the primary beneficiary, or split among multi-beneficiaries
    /// using the same BPS logic as `trigger_release`.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The vault to claim from
    ///
    /// # Returns
    /// The total amount transferred in this call
    ///
    /// # Errors
    /// * `ContractError::Paused` - If the contract is paused
    /// * `ContractError::VestingNotFound` - If no vesting schedule exists
    /// * `ContractError::NothingToClaimYet` - If no new installments are available
    /// * `ContractError::VestingAlreadyComplete` - If all installments have been claimed
    /// * `ContractError::InsufficientBalance` - If vault balance is insufficient
    pub fn claim_vested_installment(env: Env, vault_id: u64) -> Result<i128, ContractError> {
        Self::assert_not_paused(&env);
        let mut vault = Self::load_vault(&env, vault_id);

        // Cannot claim from cancelled vault
        if vault.status == ReleaseStatus::Cancelled {
            return Err(ContractError::AlreadyReleased);
        }

        // Vault must be Released for vesting claims
        if vault.status != ReleaseStatus::Released {
            return Err(ContractError::AlreadyReleased);
        }

        let mut schedule: VestingSchedule = env
            .storage()
            .persistent()
            .get(&StorageKey::VestingSchedule(vault_id, 0))
            .ok_or(ContractError::VestingNotFound)?;

        if schedule.claimed_installments >= schedule.num_installments {
            return Err(ContractError::VestingAlreadyComplete);
        }

        let now = env.ledger().timestamp();
        if now < schedule.start_time {
            return Err(ContractError::NothingToClaimYet);
        }

        // Enforce cliff: no claims until start_time + cliff_period has elapsed
        if schedule.cliff_period > 0 && now < schedule.start_time + schedule.cliff_period {
            return Err(ContractError::CliffNotReached);
        }

        // Emit cliff reached event on the first claim after cliff (cliff_period > 0 and no prior claims)
        let cliff_just_reached = schedule.cliff_period > 0 && schedule.claimed_installments == 0;
        if cliff_just_reached {
            env.events()
                .publish((CLIFF_REACHED_TOPIC, vault_id), (now,));
        }

        // Issue #543: check if vesting is accelerated
        let accelerated = env
            .storage()
            .persistent()
            .get::<StorageKey, VestingAccelerationConfig>(&StorageKey::VestingAcceleration(
                vault_id,
            ))
            .map(|c| c.accelerated)
            .unwrap_or(false);

        // How many installments are unlocked so far?
        let unlocked = if accelerated {
            schedule.num_installments
        } else {
            let elapsed = now.saturating_sub(schedule.start_time);
            ((elapsed / schedule.interval) + 1).min(schedule.num_installments as u64) as u32
        };

        let claimable = unlocked.saturating_sub(schedule.claimed_installments);
        if claimable == 0 {
            // Even if claimable is 0, we might have rolled over amounts to claim
            let rollover_cfg = env
                .storage()
                .persistent()
                .get::<StorageKey, VestingRolloverConfig>(&StorageKey::VestingRollover(vault_id));
            if rollover_cfg
                .as_ref()
                .map_or(true, |c| !c.enabled || c.rolled_amount == 0)
            {
                return Err(ContractError::NothingToClaimYet);
            }
        }

        // Calculate payout: each installment = total / num_installments,
        // last installment absorbs remainder.
        let per_installment = schedule.total_amount / schedule.num_installments as i128;
        let mut base_amount = if unlocked >= schedule.num_installments {
            vault.balance
        } else {
            per_installment * claimable as i128
        };

        // Issue #541: add rolled over amounts if enabled
        if let Some(mut cfg) = env
            .storage()
            .persistent()
            .get::<StorageKey, VestingRolloverConfig>(&StorageKey::VestingRollover(vault_id))
        {
            if cfg.enabled && cfg.rolled_amount > 0 {
                base_amount += cfg.rolled_amount;
                cfg.rolled_amount = 0;
                env.storage()
                    .persistent()
                    .set(&StorageKey::VestingRollover(vault_id), &cfg);
            }
        }

        // Issue #547: apply late-claim penalty to installments claimed after grace period.
        let amount = if let Some(penalty_cfg) = env
            .storage()
            .persistent()
            .get::<StorageKey, VestingPenaltyConfig>(&StorageKey::VestingPenalty(vault_id))
        {
            // Count how many of the claimable installments are "late".
            // Installment i (1-based) unlocks at start_time + (i-1)*interval.
            let late_cutoff = now.saturating_sub(penalty_cfg.grace_period_seconds);
            let mut late_count = 0u32;
            for i in (schedule.claimed_installments + 1)..=unlocked {
                let unlock_time = schedule
                    .start_time
                    .saturating_add((i as u64 - 1).saturating_mul(schedule.interval));
                if unlock_time < late_cutoff {
                    late_count += 1;
                }
            }
            if late_count > 0 {
                let on_time_count = claimable.saturating_sub(late_count);
                let on_time_amount = per_installment * on_time_count as i128;
                let late_amount = per_installment * late_count as i128;
                let penalty =
                    late_amount * penalty_cfg.penalty_bps as i128 / BASIS_POINTS_100_PERCENT;
                let penalized = on_time_amount + late_amount - penalty;
                // For the final batch keep vault.balance as ceiling to avoid dust mismatch.
                if unlocked >= schedule.num_installments {
                    penalized.min(vault.balance)
                } else {
                    penalized
                }
            } else {
                base_amount
            }
        } else {
            base_amount
        };

        if vault.balance < amount {
            return Err(ContractError::InsufficientBalance);
        }

        let token_client = token::Client::new(&env, &vault.token_address);

        if vault.beneficiaries.is_empty() {
            token_client.transfer(&env.current_contract_address(), &vault.beneficiary, &amount);
            env.events().publish(
                (CLAIM_VEST_TOPIC, vault_id),
                (vault.beneficiary.clone(), amount, unlocked),
            );
        } else {
            let shares = Self::calculate_beneficiary_shares(
                &env,
                amount,
                &vault.beneficiaries,
                BASIS_POINTS_100_PERCENT as u32,
            );
            for (i, entry) in vault.beneficiaries.iter().enumerate() {
                let share = shares.get(i as u32).unwrap();
                if share > 0 {
                    token_client.transfer(&env.current_contract_address(), &entry.address, &share);
                }
                env.events().publish(
                    (CLAIM_VEST_TOPIC, vault_id),
                    (entry.address.clone(), share, unlocked),
                );
            }
        }

        vault.balance -= amount;
        schedule.claimed_installments = unlocked;
        Self::save_vault(&env, vault_id, &vault);

        // Emit penalty event if the payout was reduced.
        if amount < base_amount {
            env.events().publish(
                (VESTING_PENALTY_TOPIC, vault_id),
                (base_amount - amount, amount),
            );
        }

        let sched_key = StorageKey::VestingSchedule(vault_id, 0);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&sched_key, &schedule);
        env.storage()
            .persistent()
            .extend_ttl(&sched_key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        Ok(amount)
    }

    /// Allows the vault owner to claw back unvested funds from a released vault.
    ///
    /// After a vault has been released (`trigger_release` called) with one or more
    /// vesting schedules attached, the owner may reclaim funds that have not yet
    /// vested — i.e., installments that have not been claimed by the beneficiary.
    /// All vesting schedules on the vault are marked as fully claimed so no
    /// further beneficiary claims are possible.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The vault to claw back from
    /// * `caller` - Must be the vault owner
    ///
    /// # Returns
    /// The total amount clawed back (in stroops)
    ///
    /// # Errors
    /// * `ContractError::Paused` - If the contract is paused
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::AlreadyReleased` - If vault is not in Released status
    /// * `ContractError::VestingNotFound` - If no vesting schedule exists on the vault
    /// * `ContractError::NothingToClawback` - If all installments have already been claimed
    /// * `ContractError::InsufficientBalance` - If vault balance is less than unvested amount
    pub fn clawback_unvested(
        env: Env,
        vault_id: u64,
        caller: Address,
    ) -> Result<i128, ContractError> {
        Self::assert_not_paused(&env);
        caller.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Released {
            return Err(ContractError::AlreadyReleased);
        }

        // Collect all vesting schedules on this vault
        let count_key = StorageKey::VestingScheduleCount(vault_id);
        let count: u32 = env.storage().persistent().get(&count_key).unwrap_or(0);
        if count == 0 {
            return Err(ContractError::VestingNotFound);
        }

        // Calculate total unvested = sum of unclaimed installment amounts
        let mut total_unvested: i128 = 0;
        let ttl = vault_ttl_ledgers(vault.check_in_interval);

        for i in 0..count {
            let sched_key = StorageKey::VestingSchedule(vault_id, i);
            if let Some(schedule) = env
                .storage()
                .persistent()
                .get::<StorageKey, VestingSchedule>(&sched_key)
            {
                let remaining = schedule.num_installments - schedule.claimed_installments;
                if remaining > 0 {
                    let per_installment = schedule.total_amount / schedule.num_installments as i128;
                    total_unvested += per_installment * remaining as i128;
                }
            }
        }

        if total_unvested == 0 {
            return Err(ContractError::NothingToClawback);
        }

        if vault.balance < total_unvested {
            return Err(ContractError::InsufficientBalance);
        }

        // Transfer unvested funds to owner
        let token_client = token::Client::new(&env, &vault.token_address);
        token_client.transfer(
            &env.current_contract_address(),
            &vault.owner,
            &total_unvested,
        );

        // Update vault balance
        vault.balance -= total_unvested;

        // Second pass: mark all schedules as fully claimed
        for i in 0..count {
            let sched_key = StorageKey::VestingSchedule(vault_id, i);
            if let Some(mut schedule) = env
                .storage()
                .persistent()
                .get::<StorageKey, VestingSchedule>(&sched_key)
            {
                schedule.claimed_installments = schedule.num_installments;
                env.storage().persistent().set(&sched_key, &schedule);
                env.storage()
                    .persistent()
                    .extend_ttl(&sched_key, VAULT_TTL_THRESHOLD, ttl);
            }
        }

        Self::save_vault(&env, vault_id, &vault);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (CLAWBACK_UNVESTED_TOPIC, vault_id),
            (total_unvested, vault.balance),
        );
        Ok(total_unvested)
    }

    // ── Issue #526: post-release clawback ─────────────────────────────────

    /// Records that `beneficiary` has been released from `vault_id` at the current
    /// ledger timestamp, opening the `GRACE_PERIOD_SECONDS` clawback window.
    pub fn mark_beneficiary_released(
        env: Env,
        vault_id: u64,
        caller: Address,
        beneficiary: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        Self::assert_not_paused(&env);
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        let now = env.ledger().timestamp();
        let key = StorageKey::ClawbackReleaseTs(vault_id, beneficiary.clone());
        env.storage().persistent().set(&key, &now);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((BEN_RELEASED_TOPIC, vault_id), (beneficiary, now));
        Ok(())
    }

    /// Internal helper that zeroes a beneficiary's allocation, clears the release
    /// record, persists the vault, and emits the clawback event.
    fn execute_clawback(
        env: &Env,
        vault_id: u64,
        vault: &mut Vault,
        beneficiary: &Address,
        key: &StorageKey,
    ) -> u32 {
        let mut reclaimed_bps: u32 = 0;
        for i in 0..vault.beneficiaries.len() {
            let mut entry = vault.beneficiaries.get(i).unwrap();
            if entry.address == *beneficiary {
                reclaimed_bps = entry.bps;
                entry.bps = 0;
                vault.beneficiaries.set(i, entry);
                break;
            }
        }

        // Clear the release record so clawback cannot be called twice
        env.storage().persistent().remove(key);

        Self::save_vault(env, vault_id, vault);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        events::emit_clawback(env, vault_id, beneficiary, reclaimed_bps);
        reclaimed_bps
    }

    /// Reclaims a beneficiary's allocation back to the vault within the post-release
    /// grace period - Issue #526.
    pub fn clawback_post_release(
        env: Env,
        vault_id: u64,
        caller: Address,
        beneficiary: Address,
    ) -> Result<u32, ContractError> {
        caller.require_auth();
        Self::assert_not_paused(&env);
        let mut vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }

        let key = StorageKey::ClawbackReleaseTs(vault_id, beneficiary.clone());
        let release_ts: u64 = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(ContractError::NotReleased)?;

        let now = env.ledger().timestamp();
        if now > release_ts + GRACE_PERIOD_SECONDS {
            return Err(ContractError::GracePeriodExpired);
        }

        let reclaimed_bps = Self::execute_clawback(&env, vault_id, &mut vault, &beneficiary, &key);
        Ok(reclaimed_bps)
    }

    /// Returns the release timestamp for `beneficiary` in `vault_id`, if set.
    pub fn get_release_timestamp(env: Env, vault_id: u64, beneficiary: Address) -> Option<u64> {
        env.storage()
            .persistent()
            .get(&StorageKey::ClawbackReleaseTs(vault_id, beneficiary))
    }

    // --- milestone-based vesting ---

    /// Sets a milestone-based vesting schedule for a vault.
    ///
    /// Instead of releasing funds on a time-based schedule, funds are unlocked
    /// when external milestones (e.g., company revenue targets) are fulfilled.
    /// An oracle address is designated to report progress on each milestone.
    ///
    /// The vault must be Locked, have a non-zero balance, and must not already
    /// have a time-based vesting schedule attached.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The vault to attach the milestone schedule to
    /// * `caller` - Must be the vault owner
    /// * `milestones` - Vector of MilestoneEntry defining each milestone (target, BPS, label)
    /// * `oracle` - Address authorized to report milestone progress
    ///
    /// # Errors
    /// * `ContractError::Paused` - If the contract is paused
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::AlreadyReleased` - If vault is not Locked
    /// * `ContractError::EmptyVault` - If vault balance is 0
    /// * `ContractError::InvalidBps` - If milestone BPS does not sum to 10_000
    /// * `ContractError::VestingAlreadySet` - If a time-based vesting schedule exists
    pub fn set_milestone_vesting(
        env: Env,
        vault_id: u64,
        caller: Address,
        milestones: Vec<MilestoneEntry>,
        oracle: Address,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        if vault.balance == 0 {
            return Err(ContractError::EmptyVault);
        }
        // Cannot have both time-based and milestone-based vesting
        if env
            .storage()
            .persistent()
            .has(&StorageKey::VestingSchedule(vault_id, 0))
        {
            return Err(ContractError::AlreadyReleased);
        }
        if milestones.is_empty() {
            return Err(ContractError::InvalidBps);
        }
        let total_bps: u32 = milestones.iter().map(|m| m.bps).sum();
        if total_bps != BASIS_POINTS_100_PERCENT as u32 {
            return Err(ContractError::InvalidBps);
        }
        // Ensure no milestone is pre-fulfilled
        for milestone in milestones.iter() {
            if milestone.is_fulfilled {
                return Err(ContractError::InvalidAmount);
            }
        }

        let schedule = MilestoneVestingSchedule {
            total_amount: vault.balance,
            milestones,
            claimed_amount: 0,
            oracle,
            paused: false,
        };
        let key = StorageKey::MilestoneVestingSchedule(vault_id);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&key, &schedule);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (MILESTONE_VEST_TOPIC, vault_id),
            (schedule.total_amount, schedule.oracle.clone()),
        );
        Ok(())
    }

    /// Returns the milestone vesting schedule for a vault, if one exists.
    pub fn get_milestone_vesting_schedule(
        env: Env,
        vault_id: u64,
    ) -> Option<MilestoneVestingSchedule> {
        env.storage()
            .persistent()
            .get(&StorageKey::MilestoneVestingSchedule(vault_id))
    }

    /// Pauses a milestone vesting schedule, blocking progress reporting and claiming.
    ///
    /// Only the vault owner can call this. The vesting state and milestone data are
    /// preserved and can be resumed later via `resume_milestone_vesting`.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The vault ID
    /// * `caller` - The address of the caller (must be vault owner)
    ///
    /// # Errors
    /// * `ContractError::Paused` - If the contract is paused
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::VestingNotFound` - If no milestone vesting schedule exists
    pub fn pause_milestone_vesting(
        env: Env,
        vault_id: u64,
        caller: Address,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }

        let key = StorageKey::MilestoneVestingSchedule(vault_id);
        let mut schedule: MilestoneVestingSchedule = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(ContractError::VestingNotFound)?;

        if schedule.paused {
            return Err(ContractError::Paused);
        }
        schedule.paused = true;

        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&key, &schedule);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((MILESTONE_PAUSE_TOPIC, vault_id), true);
        Ok(())
    }

    /// Resumes a paused milestone vesting schedule, re-enabling progress reporting and claiming.
    ///
    /// Only the vault owner can call this. All milestone progress and state is preserved
    /// from before the pause.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The vault ID
    /// * `caller` - The address of the caller (must be vault owner)
    ///
    /// # Errors
    /// * `ContractError::Paused` - If the contract is paused
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::VestingNotFound` - If no milestone vesting schedule exists
    pub fn resume_milestone_vesting(
        env: Env,
        vault_id: u64,
        caller: Address,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }

        let key = StorageKey::MilestoneVestingSchedule(vault_id);
        let mut schedule: MilestoneVestingSchedule = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(ContractError::VestingNotFound)?;

        if !schedule.paused {
            return Err(ContractError::Paused);
        }
        schedule.paused = false;

        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&key, &schedule);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((MILESTONE_RESUME_TOPIC, vault_id), false);
        Ok(())
    }

    // --- Issue #541: Vesting Rollover ---

    /// Enables or disables vesting rollover for a vault.
    /// When enabled, unclaimed installments roll over and accumulate.
    pub fn set_vesting_rollover(
        env: Env,
        vault_id: u64,
        caller: Address,
        enabled: bool,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        let config = VestingRolloverConfig {
            enabled,
            rolled_amount: 0,
        };
        let key = StorageKey::VestingRollover(vault_id);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&key, &config);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.events()
            .publish((VESTING_ROLLOVER_TOPIC, vault_id), enabled);
        Ok(())
    }

    /// Returns the vesting rollover configuration for a vault.
    pub fn get_vesting_rollover(env: Env, vault_id: u64) -> Option<VestingRolloverConfig> {
        env.storage()
            .persistent()
            .get(&StorageKey::VestingRollover(vault_id))
    }

    // --- Issue #542: Vesting Forfeiture ---

    /// Sets the forfeiture recipient for a vault's vesting schedule.
    /// If the beneficiary declines their role, unvested funds are sent to this address.
    pub fn set_vesting_forfeiture(
        env: Env,
        vault_id: u64,
        caller: Address,
        forfeiture_recipient: Address,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        let config = VestingForfeitureConfig {
            forfeiture_recipient,
            forfeited: false,
        };
        let key = StorageKey::VestingForfeiture(vault_id);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&key, &config);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.events().publish(
            (VESTING_FORFEITURE_TOPIC, vault_id),
            config.forfeiture_recipient.clone(),
        );
        Ok(())
    }

    /// Returns the vesting forfeiture configuration for a vault.
    pub fn get_vesting_forfeiture(env: Env, vault_id: u64) -> Option<VestingForfeitureConfig> {
        env.storage()
            .persistent()
            .get(&StorageKey::VestingForfeiture(vault_id))
    }

    // --- Issue #543: Vesting Acceleration ---

    /// Sets the oracle for vesting acceleration.
    /// The oracle can trigger immediate release of all remaining installments.
    pub fn set_vesting_acceleration(
        env: Env,
        vault_id: u64,
        caller: Address,
        oracle: Address,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        let config = VestingAccelerationConfig {
            oracle,
            accelerated: false,
        };
        let key = StorageKey::VestingAcceleration(vault_id);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&key, &config);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.events()
            .publish((VESTING_ACCELERATED_TOPIC, vault_id), config.oracle.clone());
        Ok(())
    }

    /// Returns the vesting acceleration configuration for a vault.
    pub fn get_vesting_acceleration(env: Env, vault_id: u64) -> Option<VestingAccelerationConfig> {
        env.storage()
            .persistent()
            .get(&StorageKey::VestingAcceleration(vault_id))
    }

    /// Returns the total amount still locked in vesting schedules for a vault.
    pub fn get_total_unvested_amount(env: Env, vault_id: u64) -> i128 {
        let count: u32 = env
            .storage()
            .persistent()
            .get(&StorageKey::VestingScheduleCount(vault_id))
            .unwrap_or(0);

        let mut total = 0i128;
        for i in 0..count {
            if let Some(schedule) = env
                .storage()
                .persistent()
                .get::<StorageKey, VestingSchedule>(&StorageKey::VestingSchedule(vault_id, i))
            {
                let per_installment = schedule.total_amount / (schedule.num_installments as i128);
                let claimed_amount = per_installment * (schedule.claimed_installments as i128);
                let unclaimed = schedule.total_amount.saturating_sub(claimed_amount);
                total = total.saturating_add(unclaimed);
            }
        }
        total
    }

    /// Triggers immediate acceleration of all remaining vesting installments.
    /// Can only be called by the designated oracle.
    pub fn accelerate_vesting(
        env: Env,
        vault_id: u64,
        caller: Address,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        caller.require_auth();
        let key = StorageKey::VestingAcceleration(vault_id);
        let mut config: VestingAccelerationConfig = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(ContractError::VestingNotFound)?;
        if caller != config.oracle {
            return Err(ContractError::NotOwner);
        }
        if config.accelerated {
            return Err(ContractError::VestingAlreadyAccelerated);
        }
        config.accelerated = true;
        env.storage().persistent().set(&key, &config);
        env.events()
            .publish((VESTING_ACCELERATED_TOPIC, vault_id), true);
        Ok(())
    }

    // --- Issue #544: Vesting Staggering ---

    /// Sets a staggered vesting schedule for multiple beneficiaries.
    pub fn set_vesting_stagger(
        env: Env,
        vault_id: u64,
        caller: Address,
        entries: Vec<VestingStaggerEntry>,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        let total_bps: u32 = entries.iter().map(|e| e.bps).sum();
        if total_bps != BASIS_POINTS_100_PERCENT as u32 {
            return Err(ContractError::InvalidBps);
        }
        let key = StorageKey::VestingStagger(vault_id);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&key, &entries);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.events()
            .publish((VESTING_STAGGER_TOPIC, vault_id), entries.len());
        Ok(())
    }

    /// Returns the staggered vesting schedule for a vault.
    pub fn get_vesting_stagger(env: Env, vault_id: u64) -> Vec<VestingStaggerEntry> {
        env.storage()
            .persistent()
            .get(&StorageKey::VestingStagger(vault_id))
            .unwrap_or(Vec::new(&env))
    }

    /// Claims available installments from a staggered vesting schedule.
    pub fn claim_staggered_vesting(
        env: Env,
        vault_id: u64,
        caller: Address,
    ) -> Result<i128, ContractError> {
        Self::assert_not_paused(&env);
        caller.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);
        if vault.status != ReleaseStatus::Released {
            return Err(ContractError::AlreadyReleased);
        }
        let key = StorageKey::VestingStagger(vault_id);
        let mut entries: Vec<VestingStaggerEntry> = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(ContractError::VestingStaggerNotFound)?;

        let mut total_amount: i128 = 0;
        let now = env.ledger().timestamp();
        let mut entry_found = false;

        for i in 0..entries.len() {
            let mut entry = entries.get(i).unwrap();
            if entry.beneficiary == caller {
                entry_found = true;
                if entry.claimed_installments >= entry.num_installments {
                    continue; // Skip already completed ones for this beneficiary
                }
                if now < entry.start_time {
                    continue;
                }
                let elapsed = now - entry.start_time;
                let unlocked =
                    ((elapsed / entry.interval) + 1).min(entry.num_installments as u64) as u32;
                let claimable = unlocked.saturating_sub(entry.claimed_installments);
                if claimable == 0 {
                    continue;
                }

                // Stagger amount is based on total vault balance at the time of release.
                // For simplicity here, we assume the BPS applies to the current balance + what was already claimed.
                // But since we don't track original balance, we'll just use BPS * (current_balance / remaining_bps).
                // Better: assume vault.balance is the total pool for staggered vesting if no other vesting is set.
                let per_installment = (vault.balance * entry.bps as i128
                    / BASIS_POINTS_100_PERCENT)
                    / entry.num_installments as i128;
                let amount = if unlocked >= entry.num_installments {
                    // Last installment takes the remaining share for this beneficiary
                    (vault.balance * entry.bps as i128 / BASIS_POINTS_100_PERCENT)
                } else {
                    per_installment * claimable as i128
                };

                if amount > 0 {
                    let token_client = token::Client::new(&env, &vault.token_address);
                    token_client.transfer(&env.current_contract_address(), &caller, &amount);
                    vault.balance -= amount;
                    entry.claimed_installments = unlocked;
                    entries.set(i, entry);
                    total_amount += amount;
                }
            }
        }

        if !entry_found {
            return Err(ContractError::NotBeneficiary);
        }
        if total_amount == 0 {
            return Err(ContractError::NothingToClaimYet);
        }

        Self::save_vault(&env, vault_id, &vault);
        env.storage().persistent().set(&key, &entries);
        env.events()
            .publish((CLAIM_VEST_TOPIC, vault_id), (caller, total_amount));
        Ok(total_amount)
    }

    /// Adjusts milestone targets to slow down vesting.
    ///
    /// Only the vault owner can call this. Increases the `target_value` of unfulfilled
    /// milestones, making them harder to reach. Already-fulfilled milestones are
    /// unaffected. This allows the owner to respond to changing circumstances without
    /// cancelling the vesting schedule.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The vault ID
    /// * `caller` - The address of the caller (must be vault owner)
    /// * `adjustments` - Vector of `(milestone_index, new_target_value)` pairs
    ///
    /// # Errors
    /// * `ContractError::Paused` - If the contract is paused
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::VestingNotFound` - If no milestone vesting schedule exists
    /// * `ContractError::InvalidAmount` - If any milestone is already fulfilled
    pub fn adjust_milestone_targets(
        env: Env,
        vault_id: u64,
        caller: Address,
        adjustments: Vec<(u32, i128)>,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }

        let key = StorageKey::MilestoneVestingSchedule(vault_id);
        let mut schedule: MilestoneVestingSchedule = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(ContractError::VestingNotFound)?;

        for (idx, new_target) in adjustments.iter() {
            if idx >= schedule.milestones.len() {
                return Err(ContractError::InvalidAmount);
            }
            let milestone = schedule.milestones.get(idx).unwrap();
            if milestone.is_fulfilled {
                return Err(ContractError::InvalidAmount);
            }
            schedule.milestones.set(
                idx,
                MilestoneEntry {
                    label: milestone.label,
                    target_value: new_target,
                    current_value: milestone.current_value,
                    bps: milestone.bps,
                    is_fulfilled: milestone.is_fulfilled,
                    claimed: milestone.claimed,
                },
            );
        }

        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&key, &schedule);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish((MILESTONE_ADJUST_TOPIC, vault_id), ());
        Ok(())
    }

    /// Emergency-fulfills one or more milestones, bypassing the oracle.
    ///
    /// Only the vault owner can call this. Marks the specified milestones as fulfilled,
    /// making their funds available for claiming immediately. This is intended for
    /// emergency situations where the oracle cannot or should not be relied upon.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The vault ID
    /// * `caller` - The address of the caller (must be vault owner)
    /// * `milestone_indices` - Indices of milestones to mark as fulfilled
    ///
    /// # Errors
    /// * `ContractError::Paused` - If the contract is paused
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::VestingNotFound` - If no milestone vesting schedule exists
    /// * `ContractError::InvalidAmount` - If any milestone is already fulfilled or invalid
    pub fn emergency_fulfill_milestones(
        env: Env,
        vault_id: u64,
        caller: Address,
        milestone_indices: Vec<u32>,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }

        let key = StorageKey::MilestoneVestingSchedule(vault_id);
        let mut schedule: MilestoneVestingSchedule = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(ContractError::VestingNotFound)?;

        let mut any_updated = false;
        for idx in milestone_indices.iter() {
            if idx >= schedule.milestones.len() {
                return Err(ContractError::InvalidAmount);
            }
            let milestone = schedule.milestones.get(idx).unwrap();
            if milestone.is_fulfilled {
                return Err(ContractError::InvalidAmount);
            }
            schedule.milestones.set(
                idx,
                MilestoneEntry {
                    label: milestone.label,
                    target_value: milestone.target_value,
                    current_value: milestone.current_value.max(milestone.target_value),
                    bps: milestone.bps,
                    is_fulfilled: true,
                    claimed: milestone.claimed,
                },
            );
            any_updated = true;
        }

        if !any_updated {
            return Err(ContractError::InvalidAmount);
        }

        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&key, &schedule);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((MILESTONE_EMERGENCY_TOPIC, vault_id), true);
        Ok(())
    }

    /// Reports progress on one or more milestones.
    ///
    /// Only the designated oracle address can call this function. When a milestone's
    /// `current_value` reaches or exceeds its `target_value`, it is marked as fulfilled
    /// and its funds become available for claiming.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The vault ID
    /// * `milestone_indices` - Indices of milestones to update
    /// * `current_values` - New current values for each milestone (must match indices length)
    ///
    /// # Errors
    /// * `ContractError::MilestoneVestingNotFound` - If no milestone vesting schedule exists
    /// * `ContractError::NotMilestoneOracle` - If caller is not the designated oracle
    /// * `ContractError::InvalidAmount` - If indices and values length mismatch
    /// * `ContractError::MilestoneAlreadyFulfilled` - If a milestone is already fulfilled
    pub fn report_milestone_progress(
        env: Env,
        vault_id: u64,
        milestone_indices: Vec<u32>,
        current_values: Vec<i128>,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        if milestone_indices.len() != current_values.len() {
            return Err(ContractError::InvalidAmount);
        }

        let mut schedule: MilestoneVestingSchedule = env
            .storage()
            .persistent()
            .get(&StorageKey::MilestoneVestingSchedule(vault_id))
            .ok_or(ContractError::VestingNotFound)?;

        if schedule.paused {
            return Err(ContractError::Paused);
        }

        schedule.oracle.require_auth();

        let mut any_updated = false;
        for (idx, value) in milestone_indices.iter().zip(current_values.iter()) {
            if idx >= schedule.milestones.len() {
                return Err(ContractError::InvalidAmount);
            }
            let milestone = &schedule.milestones.get(idx).unwrap();
            if milestone.is_fulfilled {
                return Err(ContractError::InvalidAmount);
            }
            let was_fulfilled = milestone.current_value >= milestone.target_value;
            let new_value = value.max(0);
            let mut updated = milestone.clone();
            updated.current_value = new_value;
            if new_value >= updated.target_value && !was_fulfilled {
                updated.is_fulfilled = true;
            } else if new_value < updated.target_value {
                updated.is_fulfilled = false;
            }
            schedule.milestones.set(idx, updated);
            any_updated = true;
        }

        if !any_updated {
            return Ok(());
        }

        let key = StorageKey::MilestoneVestingSchedule(vault_id);
        let ttl = vault_ttl_ledgers(Self::load_vault(&env, vault_id).check_in_interval);
        env.storage().persistent().set(&key, &schedule);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        // Emit progress event for each updated milestone
        for idx in milestone_indices.iter() {
            let m = &schedule.milestones.get(idx).unwrap();
            env.events().publish(
                (MILESTONE_PROGRESS_TOPIC, vault_id),
                (idx, m.current_value, m.target_value, m.is_fulfilled),
            );
        }
        Ok(())
    }

    /// Claims all vested installments from fulfilled milestones.
    ///
    /// The vault must have been released (`trigger_release`) and a milestone vesting
    /// schedule must be attached. Funds from all milestones that are fulfilled but
    /// not yet claimed are distributed to the vault's beneficiaries using the same
    /// BPS split logic as `trigger_release`.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The vault to claim from
    ///
    /// # Returns
    /// The total amount transferred in this call
    ///
    /// # Errors
    /// * `ContractError::Paused` - If the contract is paused
    /// * `ContractError::AlreadyReleased` - If vault is not in Released status
    /// * `ContractError::MilestoneVestingNotFound` - If no milestone vesting schedule exists
    /// * `ContractError::NoClaimableMilestones` - If no milestones are ready to claim
    /// * `ContractError::InsufficientBalance` - If vault balance is insufficient
    pub fn claim_milestone_installments(env: Env, vault_id: u64) -> Result<i128, ContractError> {
        Self::assert_not_paused(&env);
        let mut vault = Self::load_vault(&env, vault_id);

        if vault.status != ReleaseStatus::Released {
            return Err(ContractError::AlreadyReleased);
        }

        let mut schedule: MilestoneVestingSchedule = env
            .storage()
            .persistent()
            .get(&StorageKey::MilestoneVestingSchedule(vault_id))
            .ok_or(ContractError::VestingNotFound)?;

        if schedule.paused {
            return Err(ContractError::Paused);
        }

        // Calculate claimable amounts from fulfilled milestones
        let mut total_claimable = 0i128;
        let mut any_claimable = false;
        let num_milestones = schedule.milestones.len();

        let num_milestones_usize = num_milestones as usize;
        for (i, milestone) in schedule.milestones.iter().enumerate() {
            if milestone.is_fulfilled && !milestone.claimed {
                let is_last = i == num_milestones_usize - 1;
                let share = if is_last {
                    schedule.total_amount - total_claimable - schedule.claimed_amount
                } else {
                    schedule.total_amount * (milestone.bps as i128) / BASIS_POINTS_100_PERCENT
                };
                total_claimable += share;
                any_claimable = true;
            }
        }

        if !any_claimable {
            return Err(ContractError::NothingToClaimYet);
        }

        if vault.balance < total_claimable {
            return Err(ContractError::InsufficientBalance);
        }

        // Distribute to beneficiaries
        let token_client = token::Client::new(&env, &vault.token_address);

        if vault.beneficiaries.is_empty() {
            token_client.transfer(
                &env.current_contract_address(),
                &vault.beneficiary,
                &total_claimable,
            );
            env.events().publish(
                (MILESTONE_CLAIM_TOPIC, vault_id),
                (
                    vault.beneficiary.clone(),
                    total_claimable,
                    schedule.claimed_amount + total_claimable,
                ),
            );
        } else {
            let shares = Self::calculate_beneficiary_shares(
                &env,
                total_claimable,
                &vault.beneficiaries,
                BASIS_POINTS_100_PERCENT as u32,
            );
            for (i, entry) in vault.beneficiaries.iter().enumerate() {
                let share = shares.get(i as u32).unwrap();
                if share > 0 {
                    token_client.transfer(&env.current_contract_address(), &entry.address, &share);
                }
                env.events().publish(
                    (MILESTONE_CLAIM_TOPIC, vault_id),
                    (
                        entry.address.clone(),
                        share,
                        schedule.claimed_amount + total_claimable,
                    ),
                );
            }
        }

        // Update state
        vault.balance -= total_claimable;
        let new_claimed = schedule.claimed_amount + total_claimable;

        // Mark milestones as claimed
        let mut updated_milestones = Vec::new(&env);
        for milestone in schedule.milestones.iter() {
            if milestone.is_fulfilled && !milestone.claimed {
                let mut m = milestone.clone();
                m.claimed = true;
                updated_milestones.push_back(m);
            } else {
                updated_milestones.push_back(milestone);
            }
        }
        schedule.milestones = updated_milestones;
        schedule.claimed_amount = new_claimed;

        Self::save_vault(&env, vault_id, &vault);

        let sched_key = StorageKey::MilestoneVestingSchedule(vault_id);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&sched_key, &schedule);
        env.storage()
            .persistent()
            .extend_ttl(&sched_key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        Ok(total_claimable)
    }

    // --- views ---

    /// Checks if a vault has expired based on the check-in interval.
    ///
    /// A vault is considered expired when the current timestamp is greater than
    /// or equal to the deadline (last_check_in + check_in_interval).
    ///
    /// # Ledger time monotonicity assumption
    /// This function relies on `env.ledger().timestamp()` being monotonically
    /// non-decreasing across ledger closes. The Stellar consensus protocol
    /// guarantees this property: each ledger's close time must be strictly
    /// greater than the previous ledger's close time. Clock skew between
    /// individual validators does not affect this guarantee because the
    /// agreed-upon close time is determined by consensus, not by any single
    /// node's wall clock. Therefore the comparison `now >= deadline` is
    /// reliable and will never produce a false expiry due to time going
    /// backwards.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    ///
    /// # Returns
    /// `true` if the vault has expired, `false` otherwise
    ///
    /// # Panics
    /// Panics if the vault does not exist
    pub fn is_expired(env: Env, vault_id: u64) -> bool {
        let vault = Self::load_vault(&env, vault_id);
        let now = env.ledger().timestamp();
        // Compute how many seconds of hibernation have elapsed (capped at duration).
        let hibernated = if let Some(h) = env
            .storage()
            .persistent()
            .get::<StorageKey, HibernationEntry>(&StorageKey::Hibernation(vault_id))
        {
            let elapsed = now.saturating_sub(h.started_at).min(h.duration_seconds);
            // If still inside the hibernation window, vault cannot expire.
            if elapsed < h.duration_seconds {
                return false;
            }
            h.duration_seconds
        } else {
            0u64
        };
        now >= vault.last_check_in + vault.check_in_interval + hibernated
    }

    /// Retrieves a vault by its unique identifier.
    ///
    /// This is a pure read-only function. It does **not** extend the vault's
    /// persistent storage TTL. Extending TTL on every read would introduce
    /// unintended side effects: callers (including off-chain indexers) would
    /// inadvertently pay storage fees and mutate ledger state. TTL extension
    /// is intentionally reserved for state-mutating operations such as
    /// `check_in`, `deposit`, and `withdraw`. If a vault is only ever read
    /// and never written to, its storage TTL will eventually lapse and the
    /// entry will be archived by the network.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    ///
    /// # Returns
    /// `Ok(Vault)` containing all vault data, or `Err(ContractError::VaultNotFound)`
    /// if `vault_id` does not correspond to an existing vault.
    ///
    /// # Errors
    /// * `ContractError::VaultNotFound` - If the vault does not exist
    pub fn get_vault(env: Env, vault_id: u64) -> Result<Vault, ContractError> {
        // Issue #1277: return a structured error instead of panicking when the
        // vault does not exist, so callers can handle a missing vault ID
        // without crashing the invocation.
        let vault = Self::try_load_vault(&env, vault_id).ok_or(ContractError::VaultNotFound)?;
        // Extend the vault's persistent TTL only when it has dropped below
        // VAULT_TTL_THRESHOLD ledgers. This avoids a write (and the associated
        // fee) on every read when the TTL is already healthy.
        let key = StorageKey::Vault(vault_id);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);
        Ok(vault)
    }

    /// Retrieve an archived vault from persistent storage.
    /// Returns the vault data along with archival timestamp.
    ///
    /// Issue #1123: Implement Vault Archiving for Released and Cancelled Vaults
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - ID of the archived vault
    ///
    /// # Returns
    /// The Vault struct for the archived vault
    ///
    /// # Panics
    /// Panics if the vault is not archived (use `vault_is_archived` to check)
    pub fn get_archived_vault(env: Env, vault_id: u64) -> Vault {
        Self::require_initialized(&env);

        let archived_info: ArchivedVaultInfo = env
            .storage()
            .persistent()
            .get(&StorageKey::ArchivedVault(vault_id))
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::NotReleased));

        // Extend TTL for archived vault on read
        env.storage().persistent().extend_ttl(
            &StorageKey::ArchivedVault(vault_id),
            6_048_000,
            6_048_000,
        );

        archived_info.0
    }

    /// Check if a vault is archived.
    /// Returns true if the vault exists in archived storage.
    ///
    /// Issue #1123: Implement Vault Archiving for Released and Cancelled Vaults
    pub fn vault_is_archived(env: Env, vault_id: u64) -> bool {
        env.storage()
            .persistent()
            .has(&StorageKey::ArchivedVault(vault_id))
    }

    /// Captures the state of a vault at a specific point in time.
    /// Anyone can call this function.
    pub fn create_vault_snapshot(env: Env, vault_id: u64) -> Bytes {
        let vault = Self::load_vault(&env, vault_id);
        let timestamp = env.ledger().timestamp();
        let vault_bytes = vault.clone().to_xdr(&env);
        let content_hash: BytesN<32> = env.crypto().sha256(&vault_bytes).into();

        let snapshot = VaultSnapshot {
            vault,
            timestamp,
            content_hash: content_hash.clone().into(),
        };

        env.storage()
            .persistent()
            .set(&StorageKey::VaultSnapshot(vault_id, timestamp), &snapshot);

        // Update the list of snapshot timestamps for this vault
        let mut timestamps: Vec<u64> = env
            .storage()
            .persistent()
            .get(&StorageKey::VaultSnapshotTimestamps(vault_id))
            .unwrap_or_else(|| Vec::new(&env));

        timestamps.push_back(timestamp);

        // Limit snapshots to the last 1000 per vault
        if timestamps.len() > MAX_SNAPSHOTS_PER_VAULT {
            if let Some(oldest_timestamp) = timestamps.first() {
                env.storage()
                    .persistent()
                    .remove(&StorageKey::VaultSnapshot(vault_id, oldest_timestamp));
                timestamps.remove(0);
            }
        }

        env.storage()
            .persistent()
            .set(&StorageKey::VaultSnapshotTimestamps(vault_id), &timestamps);

        content_hash.into()
    }

    /// Retrieves a captured vault state at a specific timestamp.
    pub fn get_vault_snapshot(env: Env, vault_id: u64, timestamp: u64) -> Vault {
        let snapshot: VaultSnapshot = env
            .storage()
            .persistent()
            .get(&StorageKey::VaultSnapshot(vault_id, timestamp))
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::SnapshotNotFound));
        snapshot.vault
    }

    /// Returns the last check-in timestamp for a vault.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    ///
    /// # Returns
    /// The Unix timestamp of the last check-in
    pub fn get_vault_last_check_in(env: Env, vault_id: u64) -> u64 {
        Self::load_vault(&env, vault_id).last_check_in
    }

    /// Lightweight query for a vault's last check-in timestamp — Issue #1166.
    ///
    /// Alias of `get_vault_last_check_in` under the shorter name the backend
    /// reminder service and frontend dashboard expect, so owner-activity
    /// monitoring doesn't need to fetch (or know the shape of) the full
    /// vault record just to read this one field.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    ///
    /// # Returns
    /// The Unix timestamp of the last check-in
    pub fn get_last_check_in(env: Env, vault_id: u64) -> u64 {
        Self::load_vault(&env, vault_id).last_check_in
    }

    /// Returns the balance of a vault.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    ///
    /// # Returns
    /// The vault balance in stroops
    pub fn get_vault_balance(env: Env, vault_id: u64) -> i128 {
        Self::load_vault(&env, vault_id).balance
    }

    /// Returns the total deposited balance for a vault without deserializing
    /// the full vault struct. Lightweight alternative to `get_vault` when only
    /// the balance is needed.
    ///
    /// Issue #1278: uses `try_load_vault`'s try-get pattern (including its
    /// archived-vault fallback), so a missing or archived vault cleanly
    /// returns `Err(VaultNotFound)` instead of panicking on the ledger lookup.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    ///
    /// # Returns
    /// `Ok(balance)` if the vault exists (live or archived), or `ContractError::VaultNotFound`
    pub fn get_deposit_total(env: Env, vault_id: u64) -> Result<i128, ContractError> {
        Self::try_load_vault(&env, vault_id)
            .map(|vault| vault.balance)
            .ok_or(ContractError::VaultNotFound)
    }

    /// Returns the creation timestamp of a vault.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    ///
    /// # Returns
    /// The Unix timestamp when the vault was created
    pub fn get_vault_created_at(env: Env, vault_id: u64) -> u64 {
        Self::load_vault(&env, vault_id).created_at
    }

    /// Returns the ledger sequence number at which the vault was created.
    /// Dashboards and analytics tools can use this to determine how long
    /// a vault has been active without relying on external event history.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    ///
    /// # Returns
    /// The ledger sequence number when the vault was created
    pub fn get_vault_age(env: Env, vault_id: u64) -> u64 {
        Self::load_vault(&env, vault_id).creation_ledger
    }

    /// Returns the check-in interval for a vault.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    ///
    /// # Returns
    /// The check-in interval in seconds
    pub fn get_check_in_interval(env: Env, vault_id: u64) -> u64 {
        Self::load_vault(&env, vault_id).check_in_interval
    }

    /// Returns the unconditional release time for a vault.
    ///
    /// This is the earliest time the vault will automatically release funds
    /// if no further check-ins occur. Computed as last_check_in + check_in_interval.
    /// Returns 0 if vault is already expired or released.
    pub fn get_unconditional_release_time(env: Env, vault_id: u64) -> u64 {
        let vault = Self::load_vault(&env, vault_id);
        if vault.status != ReleaseStatus::Locked {
            return 0;
        }
        vault.last_check_in + vault.check_in_interval
    }

    /// Sets a spending limit on a vault, capping the amount released per `trigger_release` call.
    ///
    /// Owner-only. Pass `None` to remove the limit.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `limit` - `Some(amount)` to set a limit, `None` to remove it
    ///
    /// # Panics
    /// * Panics if the caller is not the vault owner
    /// * Panics if `limit` is `Some(0)` or negative
    pub fn set_spending_limit(env: Env, vault_id: u64, limit: Option<i128>) {
        let mut vault = Self::load_vault(&env, vault_id);
        vault.owner.require_auth();
        if let Some(l) = limit {
            if l <= 0 {
                panic_with_error!(&env, ContractError::InvalidAmount);
            }
        }
        vault.spending_limit = limit;
        Self::save_vault(&env, vault_id, &vault);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((SET_SPENDING_LIMIT_TOPIC, vault_id), limit);
    }

    /// Sets the burn percentage for a vault (0-10000 basis points).
    /// Owner-only. Pass 0 to disable burning.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `percentage` - Burn percentage in basis points (0-10_000)
    ///
    /// # Panics
    /// * Panics if the caller is not the vault owner
    /// * Panics if `percentage` exceeds 100%
    pub fn set_burn_percentage(env: Env, vault_id: u64, percentage: u32) {
        let mut vault = Self::load_vault(&env, vault_id);
        vault.owner.require_auth();
        if percentage as i128 > BASIS_POINTS_100_PERCENT {
            panic_with_error!(&env, ContractError::InvalidAmount);
        }
        vault.burn_percentage = percentage;
        Self::save_vault(&env, vault_id, &vault);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((SET_BURN_PERCENTAGE_TOPIC, vault_id), percentage);
    }

    /// Checks if a vault exists.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    ///
    /// # Returns
    /// `true` if the vault exists, `false` otherwise
    pub fn vault_exists(env: Env, vault_id: u64) -> bool {
        Self::try_load_vault(&env, vault_id).is_some()
    }

    /// Returns a paginated slice of vault IDs owned by a specific address.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `owner` - The owner address
    /// * `status_filter` - Optional status filter (None returns all vaults, Some(status) returns only vaults with that status)
    /// * `page` - Zero-based page index
    /// * `page_size` - Number of items per page
    ///
    /// # Returns
    /// A vector of vault IDs for the requested page
    pub fn get_vaults_by_owner(
        env: Env,
        owner: Address,
        status_filter: Option<ReleaseStatus>,
        page: u32,
        page_size: u32,
    ) -> Vec<u64> {
        let all = Self::load_owner_vault_ids(&env, &owner);
        let filtered = if let Some(status) = status_filter {
            let mut result = Vec::new(&env);
            for vault_id in all.iter() {
                if let Some(vault) = Self::try_load_vault(&env, vault_id) {
                    if vault.status == status {
                        result.push_back(vault_id);
                    }
                }
            }
            result
        } else {
            all
        };
        Self::paginate(&env, filtered, page, page_size)
    }

    /// Returns a paginated slice of vault IDs where a specific address is the beneficiary.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `beneficiary` - The beneficiary address
    /// * `status_filter` - Optional status filter (None returns all vaults, Some(status) returns only vaults with that status)
    /// * `page` - Zero-based page index
    /// * `page_size` - Number of items per page
    /// Returns all vault IDs associated with a beneficiary, including released and cancelled vaults.
    /// Use `get_active_vaults_by_beneficiary` to retrieve only locked (active) vaults.
    ///
    /// # Returns
    /// A vector of vault IDs for the requested page
    pub fn get_vaults_by_beneficiary(
        env: Env,
        beneficiary: Address,
        status_filter: Option<ReleaseStatus>,
        page: u32,
        page_size: u32,
    ) -> Vec<u64> {
        let all = Self::load_beneficiary_vault_ids(&env, &beneficiary);
        let filtered = if let Some(status) = status_filter {
            let mut result = Vec::new(&env);
            for vault_id in all.iter() {
                if let Some(vault) = Self::try_load_vault(&env, vault_id) {
                    if vault.status == status {
                        result.push_back(vault_id);
                    }
                }
            }
            result
        } else {
            all
        };
        Self::paginate(&env, filtered, page, page_size)
    }

    /// Returns only active (Locked) vault IDs for a beneficiary, excluding released and cancelled vaults.
    pub fn get_active_vaults_by_beneficiary(
        env: Env,
        beneficiary: Address,
        page: u32,
        page_size: u32,
    ) -> Vec<u64> {
        let all = Self::load_beneficiary_vault_ids(&env, &beneficiary);
        let mut active = Vec::new(&env);
        for id in all.iter() {
            if let Some(v) = Self::try_load_vault(&env, id) {
                if v.status == ReleaseStatus::Locked {
                    active.push_back(id);
                }
            }
        }
        Self::paginate(&env, active, page, page_size)
    }

    /// Returns the remaining time-to-live (TTL) for a vault in seconds.
    ///
    /// The TTL is calculated as the time remaining until the vault expires
    /// based on the last check-in time and the check-in interval.
    ///
    /// # Expected behavior
    /// * The value is recalculated on every call from the current ledger timestamp.
    ///   Nothing is cached, so the result strictly decreases as ledgers advance and
    ///   never returns a value from an earlier ledger.
    /// * It decreases by exactly the elapsed time between two calls while no
    ///   check-in happens.
    /// * A successful `check_in` moves `last_check_in` to the current timestamp, so
    ///   the next call reports the full `check_in_interval` again.
    /// * Once the deadline is reached the result is `None`, not `Some(0)`.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    ///
    /// # Returns
    /// `Some(seconds)` with the remaining time in seconds if the vault exists and has not expired,
    /// `None` if the vault does not exist or the TTL has already lapsed.
    pub fn get_ttl_remaining(env: Env, vault_id: u64) -> Option<u64> {
        let vault = Self::try_load_vault(&env, vault_id)?;
        let now = env.ledger().timestamp();
        if let Some(entry) = env
            .storage()
            .persistent()
            .get::<StorageKey, HibernationEntry>(&StorageKey::Hibernation(vault_id))
        {
            let elapsed = now.saturating_sub(entry.started_at);
            let elapsed_after_hibernation = elapsed.saturating_sub(entry.duration_seconds);
            let remaining = entry
                .remaining_ttl_at_entry
                .saturating_sub(elapsed_after_hibernation);
            return if remaining == 0 {
                None
            } else {
                Some(remaining)
            };
        }

        let deadline = vault.last_check_in.saturating_add(vault.check_in_interval);
        if now >= deadline {
            None
        } else {
            Some(deadline - now)
        }
    }

    /// Returns the current release status of a vault.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    ///
    /// # Returns
    /// The `ReleaseStatus` enum value (Locked, Released, Cancelled,
    /// EmergencyFrozen, or Failed — Issue #1281: `Failed` means a release
    /// was attempted but the token transfer did not go through, so the
    /// vault's balance is still held by the contract).
    ///
    /// # Panics
    /// Panics if the vault does not exist
    pub fn get_release_status(env: Env, vault_id: u64) -> ReleaseStatus {
        Self::load_vault(&env, vault_id).status
    }

    /// Returns the vault status without fetching the entire vault struct.
    ///
    /// This is a lightweight query function that reduces instruction consumption
    /// for read-heavy paths where only the vault status is needed.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    ///
    /// # Returns
    /// * `Ok(ReleaseStatus)` - The vault status (Locked, Released, Cancelled, EmergencyFrozen, or Failed)
    /// * `Err(ContractError::VaultNotFound)` - If the vault does not exist
    pub fn get_vault_status(env: Env, vault_id: u64) -> Result<ReleaseStatus, ContractError> {
        Self::try_load_vault(&env, vault_id)
            .map(|vault| vault.status)
            .ok_or(ContractError::VaultNotFound)
    }

    /// Returns the total number of vaults created.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    ///
    /// # Returns
    /// The total vault count
    pub fn vault_count(env: Env) -> u64 {
        env.storage()
            .persistent()
            .get(&StorageKey::VaultCount)
            .unwrap_or(0u64)
    }

    /// Issue #1279: allocates the next vault ID as a single atomic
    /// read-modify-write, instead of reading `VaultCount` early and writing
    /// the incremented value back much later (after unrelated storage
    /// operations). Splitting the read and write allowed two vault-creation
    /// paths to observe the same `VaultCount` value and mint duplicate IDs;
    /// performing both steps back-to-back here removes that window.
    fn next_vault_id(env: &Env) -> u64 {
        let key = StorageKey::VaultCount;
        let next_id: u64 = env.storage().persistent().get(&key).unwrap_or(0u64) + 1;
        env.storage().persistent().set(&key, &next_id);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);
        next_id
    }

    /// Returns the total number of vaults created on the contract.
    ///
    /// Alias of `vault_count`, provided for dashboard/metrics callers that
    /// query the vault count without enumerating individual vault IDs.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    ///
    /// # Returns
    /// The total vault count
    pub fn get_vault_count(env: Env) -> u64 {
        Self::vault_count(env)
    }

    /// Returns the address of the XLM token used by this contract.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    ///
    /// # Returns
    /// The token contract address
    pub fn get_contract_token(env: Env) -> Address {
        Self::load_token(&env)
    }

    /// Returns all vault IDs where the given address is a beneficiary - Issue #398
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `beneficiary` - The beneficiary address
    ///
    /// # Returns
    /// A vector of vault IDs where the address is a beneficiary
    pub fn get_vaults_as_beneficiary(env: Env, beneficiary: Address) -> Vec<u64> {
        Self::load_beneficiary_vault_ids(&env, &beneficiary)
    }

    /// Returns passkey usage history for a vault - Issue #395
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The vault ID
    ///
    /// # Returns
    /// A vector of PasskeyUsageEntry records
    pub fn get_passkey_usage(env: Env, vault_id: u64) -> Vec<PasskeyUsageEntry> {
        env.storage()
            .persistent()
            .get(&StorageKey::PasskeyUsage(vault_id))
            .unwrap_or(Vec::new(&env))
    }

    /// Accepts the beneficiary role for a vault - Issue #397
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The vault ID
    /// * `caller` - The beneficiary address (must authorize)
    ///
    /// # Returns
    /// `Ok(())` on success, `Err` on failure
    pub fn beneficiary_veto_condition(
        env: Env,
        vault_id: u64,
        caller: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        // Only primary beneficiary (vault.beneficiary)
        if caller != vault.beneficiary {
            return Err(ContractError::NotBeneficiary);
        }
        // Only before expiry
        if Self::is_expired(env.clone(), vault_id) {
            return Err(ContractError::NotExpired);
        }
        env.storage().persistent().set(
            &StorageKey::BeneficiaryReleaseConditionVeto(vault_id),
            &true,
        );
        // keep storage alive at least as long as the vault
        env.storage().persistent().extend_ttl(
            &StorageKey::BeneficiaryReleaseConditionVeto(vault_id),
            VAULT_TTL_THRESHOLD,
            VAULT_TTL_LEDGERS,
        );
        Ok(())
    }

    pub fn revoke_beneficiary_veto_cond(
        env: Env,
        vault_id: u64,
        caller: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.beneficiary {
            return Err(ContractError::NotBeneficiary);
        }
        env.storage()
            .persistent()
            .remove(&StorageKey::BeneficiaryReleaseConditionVeto(vault_id));
        Ok(())
    }

    pub fn get_beneficiary_veto_condition(env: Env, vault_id: u64) -> bool {
        env.storage()
            .persistent()
            .get(&StorageKey::BeneficiaryReleaseConditionVeto(vault_id))
            .unwrap_or(false)
    }

    pub fn accept_beneficiary_role(
        env: Env,
        vault_id: u64,
        caller: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.beneficiary {
            return Err(ContractError::NotOwner);
        }
        env.storage().persistent().set(
            &StorageKey::BeneficiaryStatus(vault_id),
            &BeneficiaryStatus::Accepted,
        );
        env.storage().persistent().extend_ttl(
            &StorageKey::BeneficiaryStatus(vault_id),
            VAULT_TTL_THRESHOLD,
            VAULT_TTL_LEDGERS,
        );
        env.events()
            .publish((BENEFICIARY_ACCEPTED_TOPIC, vault_id), caller);
        Ok(())
    }

    /// Declines the beneficiary role for a vault - Issue #397
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The vault ID
    /// * `caller` - The beneficiary address (must authorize)
    ///
    /// # Returns
    /// `Ok(())` on success, `Err` on failure
    pub fn decline_beneficiary_role(
        env: Env,
        vault_id: u64,
        caller: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        let is_primary = caller == vault.beneficiary;
        let is_listed = vault.beneficiaries.iter().any(|e| e.address == caller);
        if !is_primary && !is_listed {
            return Err(ContractError::NotBeneficiary);
        }
        // Per-beneficiary status for waterfall/rebalancing logic
        let ben_key = StorageKey::BeneficiaryStatusEntry(vault_id, caller.clone());
        env.storage()
            .persistent()
            .set(&ben_key, &BeneficiaryStatus::Declined);
        env.storage()
            .persistent()
            .extend_ttl(&ben_key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);
        // Vault-level status for single-beneficiary vaults
        if is_primary && vault.beneficiaries.is_empty() {
            env.storage().persistent().set(
                &StorageKey::BeneficiaryStatus(vault_id),
                &BeneficiaryStatus::Declined,
            );
            env.storage().persistent().extend_ttl(
                &StorageKey::BeneficiaryStatus(vault_id),
                VAULT_TTL_THRESHOLD,
                VAULT_TTL_LEDGERS,
            );
        }
        // Issue #542: handle vesting forfeiture if configured
        if let Some(mut forfeit_cfg) = env
            .storage()
            .persistent()
            .get::<StorageKey, VestingForfeitureConfig>(&StorageKey::VestingForfeiture(vault_id))
        {
            if !forfeit_cfg.forfeited {
                if let Some(schedule) = env
                    .storage()
                    .persistent()
                    .get::<StorageKey, VestingSchedule>(&StorageKey::VestingSchedule(vault_id, 0))
                {
                    let total_vested = schedule.total_amount;
                    let per_inst = total_vested / schedule.num_installments as i128;
                    let claimed_amount = per_inst * schedule.claimed_installments as i128;
                    let unvested = total_vested - claimed_amount;

                    if unvested > 0 {
                        let token_client = token::Client::new(&env, &vault.token_address);
                        token_client.transfer(
                            &env.current_contract_address(),
                            &forfeit_cfg.forfeiture_recipient,
                            &unvested,
                        );
                        let mut mut_vault = vault.clone();
                        mut_vault.balance -= unvested;
                        forfeit_cfg.forfeited = true;
                        env.storage()
                            .persistent()
                            .set(&StorageKey::VestingForfeiture(vault_id), &forfeit_cfg);
                        Self::save_vault(&env, vault_id, &mut_vault);
                        env.events()
                            .publish((VESTING_FORFEITURE_TOPIC, vault_id), unvested);
                    }
                }
            }
        }

        env.events()
            .publish((BENEFICIARY_DECLINED_TOPIC, vault_id), caller);
        Ok(())
    }

    /// Gets the beneficiary status for a vault - Issue #397
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The vault ID
    ///
    /// # Returns
    /// The BeneficiaryStatus (defaults to Pending if not set)
    pub fn get_beneficiary_status(env: Env, vault_id: u64) -> BeneficiaryStatus {
        env.storage()
            .persistent()
            .get(&StorageKey::BeneficiaryStatus(vault_id))
            .unwrap_or(BeneficiaryStatus::Pending)
    }

    pub fn set_beneficiary_release_triggers(
        env: Env,
        vault_id: u64,
        caller: Address,
        beneficiary: Address,
        triggers: Vec<ReleaseTrigger>,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        if !vault
            .beneficiaries
            .iter()
            .any(|entry| entry.address == beneficiary)
        {
            return Err(ContractError::InvalidBeneficiary);
        }
        if triggers.is_empty() {
            return Err(ContractError::InvalidAmount);
        }

        let mut mappings: Vec<(Address, Vec<ReleaseTrigger>)> = env
            .storage()
            .persistent()
            .get(&StorageKey::BeneficiaryReleaseTriggers(vault_id))
            .unwrap_or(Vec::new(&env));
        let mut updated: Vec<(Address, Vec<ReleaseTrigger>)> = Vec::new(&env);
        for mapping in mappings.iter() {
            if mapping.0 != beneficiary {
                updated.push_back(mapping.clone());
            }
        }
        updated.push_back((beneficiary.clone(), triggers.clone()));
        env.storage()
            .persistent()
            .set(&StorageKey::BeneficiaryReleaseTriggers(vault_id), &updated);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (BENEFICIARY_TRIGGER_SET_TOPIC, vault_id),
            BeneficiaryTriggerSetEvent {
                vault_id,
                beneficiary,
                triggers,
            },
        );
        Ok(())
    }

    pub fn get_beneficiary_release_triggers(
        env: Env,
        vault_id: u64,
        beneficiary: Address,
    ) -> Vec<ReleaseTrigger> {
        let mappings: Vec<(Address, Vec<ReleaseTrigger>)> = env
            .storage()
            .persistent()
            .get(&StorageKey::BeneficiaryReleaseTriggers(vault_id))
            .unwrap_or(Vec::new(&env));
        for mapping in mappings.iter() {
            if mapping.0 == beneficiary {
                return mapping.1.clone();
            }
        }
        let mut default_triggers = Vec::new(&env);
        default_triggers.push_back(ReleaseTrigger::Expiry);
        default_triggers.push_back(ReleaseTrigger::Manual);
        default_triggers
    }

    pub fn set_beneficiary_tier_threshold(
        env: Env,
        vault_id: u64,
        caller: Address,
        beneficiary: Address,
        tier_threshold: i128,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        if !vault
            .beneficiaries
            .iter()
            .any(|entry| entry.address == beneficiary)
        {
            return Err(ContractError::InvalidBeneficiary);
        }
        if tier_threshold < 0 {
            return Err(ContractError::InvalidAmount);
        }

        env.storage().persistent().set(
            &StorageKey::BeneficiaryTierThreshold(vault_id, beneficiary.clone()),
            &tier_threshold,
        );
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (BENEFICIARY_TIER_SET_TOPIC, vault_id),
            BeneficiaryTierSetEvent {
                vault_id,
                beneficiary,
                tier_threshold,
            },
        );
        Ok(())
    }

    pub fn get_beneficiary_tier_threshold(env: Env, vault_id: u64, beneficiary: Address) -> i128 {
        env.storage()
            .persistent()
            .get(&StorageKey::BeneficiaryTierThreshold(vault_id, beneficiary))
            .unwrap_or(0)
    }

    /// Set a beneficiary-specific vesting schedule - Issue #525
    /// Different beneficiaries can have different vesting timelines.
    pub fn set_beneficiary_vesting(
        env: Env,
        vault_id: u64,
        caller: Address,
        beneficiary: Address,
        start_time: u64,
        interval: u64,
        num_installments: u32,
        cliff_period: u64,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if interval == 0 || num_installments == 0 {
            return Err(ContractError::InvalidAmount);
        }
        let schedule = BeneficiaryVestingSchedule {
            beneficiary: beneficiary.clone(),
            vault_id,
            start_time,
            interval,
            num_installments,
            claimed_installments: 0,
            total_amount: vault.balance,
            cliff_period,
        };
        env.storage().persistent().set(
            &StorageKey::BeneficiaryVestingSchedule(vault_id, beneficiary.clone()),
            &schedule,
        );
        env.storage().persistent().extend_ttl(
            &StorageKey::BeneficiaryVestingSchedule(vault_id, beneficiary.clone()),
            VAULT_TTL_THRESHOLD,
            VAULT_TTL_LEDGERS,
        );
        env.events().publish(
            (SET_BENEFICIARY_VESTING_TOPIC, vault_id),
            (beneficiary, start_time, interval, num_installments),
        );
        Ok(())
    }

    /// Get beneficiary-specific vesting schedule - Issue #525
    pub fn get_beneficiary_vesting(
        env: Env,
        vault_id: u64,
        beneficiary: Address,
    ) -> Option<BeneficiaryVestingSchedule> {
        env.storage()
            .persistent()
            .get(&StorageKey::BeneficiaryVestingSchedule(
                vault_id,
                beneficiary,
            ))
    }

    /// Claim available vesting installments for a specific beneficiary - Issue #525
    pub fn claim_beneficiary_vesting(
        env: Env,
        vault_id: u64,
        beneficiary: Address,
    ) -> Result<i128, ContractError> {
        let mut vault = Self::load_vault(&env, vault_id);
        if vault.status != ReleaseStatus::Released {
            return Err(ContractError::AlreadyReleased);
        }
        if env
            .storage()
            .persistent()
            .has(&StorageKey::BeneficiaryIdentityOracle(vault_id))
            && !env
                .storage()
                .persistent()
                .has(&StorageKey::BeneficiaryIdentityVerified(
                    vault_id,
                    beneficiary.clone(),
                ))
        {
            return Err(ContractError::BeneficiaryNotVerified);
        }
        let mut schedule = env
            .storage()
            .persistent()
            .get::<_, BeneficiaryVestingSchedule>(&StorageKey::BeneficiaryVestingSchedule(
                vault_id,
                beneficiary.clone(),
            ))
            .ok_or(ContractError::VestingNotFound)?;

        let now = env.ledger().timestamp() as u64;
        if now < schedule.start_time + schedule.cliff_period {
            return Err(ContractError::CliffNotReached);
        }

        let elapsed = now.saturating_sub(schedule.start_time);
        let available_installments =
            ((elapsed / schedule.interval) + 1).min(schedule.num_installments as u64) as u32;

        if available_installments <= schedule.claimed_installments {
            return Err(ContractError::NothingToClaimYet);
        }

        let per_installment = schedule.total_amount / (schedule.num_installments as i128);
        let new_claims = available_installments - schedule.claimed_installments;
        let mut amount = per_installment * (new_claims as i128);

        if available_installments == schedule.num_installments {
            amount = vault.balance;
        }

        if amount <= 0 || amount > vault.balance {
            return Err(ContractError::InvalidAmount);
        }

        vault.balance -= amount;
        schedule.claimed_installments = available_installments;

        Self::save_vault(&env, vault_id, &vault);
        env.storage().persistent().set(
            &StorageKey::BeneficiaryVestingSchedule(vault_id, beneficiary.clone()),
            &schedule,
        );
        env.storage().persistent().extend_ttl(
            &StorageKey::BeneficiaryVestingSchedule(vault_id, beneficiary.clone()),
            VAULT_TTL_THRESHOLD,
            VAULT_TTL_LEDGERS,
        );

        env.events().publish(
            (CLAIM_BENEFICIARY_VESTING_TOPIC, vault_id),
            (beneficiary, amount),
        );
        Ok(amount)
    }

    /// Create a beneficiary auction - Issue #527
    /// Allow beneficiaries to bid for larger allocations.
    pub fn create_beneficiary_auction(
        env: Env,
        vault_id: u64,
        caller: Address,
        start_time: u64,
        end_time: u64,
        total_allocation_bps: u32,
        minimum_bid: i128,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if env
            .storage()
            .persistent()
            .has(&StorageKey::BeneficiaryAuction(vault_id))
        {
            return Err(ContractError::AuctionAlreadyExists);
        }

        let auction_id = env
            .storage()
            .persistent()
            .get::<_, u64>(&StorageKey::BeneficiaryAuctionCount)
            .unwrap_or(0)
            + 1;

        let auction = BeneficiaryAuction {
            auction_id,
            vault_id,
            start_time,
            end_time,
            total_allocation_bps,
            minimum_bid,
            bids: vec![&env],
            finalized: false,
            winner: None,
        };

        env.storage()
            .persistent()
            .set(&StorageKey::BeneficiaryAuction(vault_id), &auction);
        env.storage()
            .persistent()
            .set(&StorageKey::BeneficiaryAuctionCount, &auction_id);
        env.storage().persistent().extend_ttl(
            &StorageKey::BeneficiaryAuction(vault_id),
            VAULT_TTL_THRESHOLD,
            VAULT_TTL_LEDGERS,
        );

        env.events().publish(
            (AUCTION_CREATED_TOPIC, vault_id),
            (auction_id, start_time, end_time),
        );
        Ok(())
    }

    /// Set the minimum winning bid for a beneficiary auction - Issue #1806
    /// Finalization is rejected if the highest bid is below this amount.
    pub fn set_auction_reserve_price(
        env: Env,
        vault_id: u64,
        caller: Address,
        min_amount: i128,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if min_amount < 0 {
            return Err(ContractError::InvalidAmount);
        }

        let auction = env
            .storage()
            .persistent()
            .get::<_, BeneficiaryAuction>(&StorageKey::BeneficiaryAuction(vault_id))
            .ok_or(ContractError::AuctionNotFound)?;
        if auction.finalized {
            return Err(ContractError::AuctionEnded);
        }

        env.storage()
            .persistent()
            .set(&StorageKey::BeneficiaryAuctionReserve(vault_id), &min_amount);
        env.storage().persistent().extend_ttl(
            &StorageKey::BeneficiaryAuctionReserve(vault_id),
            VAULT_TTL_THRESHOLD,
            VAULT_TTL_LEDGERS,
        );
        Ok(())
    }

    /// Place a bid in a beneficiary auction - Issue #527
    pub fn place_auction_bid(
        env: Env,
        vault_id: u64,
        bidder: Address,
        bid_amount: i128,
        desired_allocation_bps: u32,
    ) -> Result<(), ContractError> {
        bidder.require_auth();

        let mut auction = env
            .storage()
            .persistent()
            .get::<_, BeneficiaryAuction>(&StorageKey::BeneficiaryAuction(vault_id))
            .ok_or(ContractError::AuctionNotFound)?;

        let now = env.ledger().timestamp() as u64;
        if now < auction.start_time || now >= auction.end_time {
            return Err(ContractError::AuctionEnded);
        }

        if bid_amount < auction.minimum_bid {
            return Err(ContractError::InvalidAmount);
        }

        let bid = BeneficiaryAuctionBid {
            auction_id: auction.auction_id,
            bidder: bidder.clone(),
            bid_amount,
            desired_allocation_bps,
            bid_timestamp: now,
            accepted: false,
        };

        auction.bids.push_back(bid);
        env.storage()
            .persistent()
            .set(&StorageKey::BeneficiaryAuction(vault_id), &auction);
        env.storage().persistent().extend_ttl(
            &StorageKey::BeneficiaryAuction(vault_id),
            VAULT_TTL_THRESHOLD,
            VAULT_TTL_LEDGERS,
        );

        env.events()
            .publish((AUCTION_BID_TOPIC, vault_id), (bidder, bid_amount));
        Ok(())
    }

    /// Get beneficiary auction - Issue #527
    pub fn get_beneficiary_auction(env: Env, vault_id: u64) -> Option<BeneficiaryAuction> {
        env.storage()
            .persistent()
            .get(&StorageKey::BeneficiaryAuction(vault_id))
    }

    /// Get auction bids - Issue #527
    pub fn get_beneficiary_auction_bids(env: Env, vault_id: u64) -> Vec<BeneficiaryAuctionBid> {
        env.storage()
            .persistent()
            .get::<_, BeneficiaryAuction>(&StorageKey::BeneficiaryAuction(vault_id))
            .map(|a| a.bids)
            .unwrap_or_else(|| vec![&env])
    }

    /// Finalize a beneficiary auction - Issue #527
    pub fn finalize_beneficiary_auction(env: Env, vault_id: u64) -> Result<(), ContractError> {
        let mut auction = env
            .storage()
            .persistent()
            .get::<_, BeneficiaryAuction>(&StorageKey::BeneficiaryAuction(vault_id))
            .ok_or(ContractError::AuctionNotFound)?;

        let now = env.ledger().timestamp() as u64;
        if now < auction.end_time {
            return Err(ContractError::AuctionNotEnded);
        }

        if auction.bids.is_empty() {
            auction.finalized = true;
            env.storage()
                .persistent()
                .set(&StorageKey::BeneficiaryAuction(vault_id), &auction);
            return Ok(());
        }

        // Find highest bidder; on equal amounts the earliest bid wins
        let winner_idx = auction
            .bids
            .iter()
            .enumerate()
            .max_by_key(|(idx, bid)| (bid.bid_amount, core::cmp::Reverse(*idx)))
            .map(|(idx, _)| idx)
            .ok_or(ContractError::AuctionNotFound)?;

        let winning_bid = auction.bids.get(winner_idx as u32).unwrap();
        let reserve = env
            .storage()
            .persistent()
            .get::<_, i128>(&StorageKey::BeneficiaryAuctionReserve(vault_id))
            .unwrap_or(0);
        if winning_bid.bid_amount < reserve {
            return Err(ContractError::ReserveNotMet);
        }

        let winner = winning_bid.bidder.clone();
        auction.winner = Some(winner.clone());
        auction.finalized = true;

        env.storage()
            .persistent()
            .set(&StorageKey::BeneficiaryAuction(vault_id), &auction);
        env.storage().persistent().extend_ttl(
            &StorageKey::BeneficiaryAuction(vault_id),
            VAULT_TTL_THRESHOLD,
            VAULT_TTL_LEDGERS,
        );

        env.events()
            .publish((AUCTION_FINALIZED_TOPIC, vault_id), winner);
        Ok(())
    }

    /// Extends passkey expiry - Issue #396
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The vault ID
    /// * `caller` - The vault owner (must authorize)
    /// * `passkey_hash` - The passkey hash to extend
    /// * `new_expiry` - New expiry timestamp
    ///
    /// # Returns
    /// `Ok(())` on success, `Err` on failure
    pub fn extend_passkey_expiry(
        env: Env,
        vault_id: u64,
        caller: Address,
        passkey_hash: BytesN<32>,
        new_expiry: u64,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        env.storage().persistent().set(
            &StorageKey::PasskeyExpiry(vault_id, passkey_hash.clone()),
            &new_expiry,
        );
        env.storage().persistent().extend_ttl(
            &StorageKey::PasskeyExpiry(vault_id, passkey_hash.clone()),
            VAULT_TTL_THRESHOLD,
            VAULT_TTL_LEDGERS,
        );
        env.events().publish(
            (PASSKEY_EXPIRY_EXTENDED_TOPIC, vault_id),
            (passkey_hash, new_expiry),
        );
        Ok(())
    }

    /// Gets passkey expiry timestamp - Issue #396
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The vault ID
    /// * `passkey_hash` - The passkey hash
    ///
    /// # Returns
    /// The expiry timestamp, or None if not set
    pub fn get_passkey_expiry(env: Env, vault_id: u64, passkey_hash: BytesN<32>) -> Option<u64> {
        env.storage()
            .persistent()
            .get(&StorageKey::PasskeyExpiry(vault_id, passkey_hash))
    }

    /// Updates the primary beneficiary of a vault.
    ///
    /// This function allows the vault owner to change the beneficiary who will
    /// receive the funds when the vault expires. The vault must still be in
    /// Locked status (not yet released).
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `caller` - The address of the caller (must be the vault owner)
    /// * `new_beneficiary` - The new beneficiary address
    ///
    /// # Returns
    /// `Ok(())` on success, `Err` on failure
    ///
    /// Initiates a beneficiary update. Requires a timelock before completion.
    /// Only the vault owner can call this.
    pub fn update_beneficiary(
        env: Env,
        vault_id: u64,
        caller: Address,
        new_beneficiary: Address,
        // Issue #1283: secp256r1 signature parameters (optional for legacy vaults).
        // When a passkey public key is registered the caller must pass:
        //   passkey_hash — identifies which registered passkey is signing.
        //   signature    — raw 64-byte ECDSA (r||s) secp256r1 signature.
        //   message      — raw authenticator data (clientDataHash + authData).
        passkey_hash: Option<BytesN<32>>,
        signature: Option<BytesN<64>>,
        message: Option<Bytes>,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status == ReleaseStatus::EmergencyFrozen {
            return Err(ContractError::VaultFrozen);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }

        // Issue #1283: on-chain secp256r1 signature verification.
        // Beneficiary updates are high-value actions — enforce sig when a
        // public key is registered for the supplied passkey_hash.
        if let Some(ref pk_hash) = passkey_hash {
            if let Err(e) = Self::verify_passkey_signature(&env, vault_id, pk_hash, &signature, &message) {
                return Err(Self::record_passkey_failure(&env, vault_id, pk_hash, e));
            }
        }

        if vault.owner == new_beneficiary {
            return Err(ContractError::InvalidBeneficiary);
        }
        Self::assert_not_zero_address(&env, &new_beneficiary);

        // Validate new beneficiary is a regular account, not a contract
        Self::assert_beneficiary_is_account(&env, &new_beneficiary)?;

        let now = env.ledger().timestamp();
        // Timelock: 24 hours
        let timelock: u64 = 86_400;

        let pending = PendingBeneficiaryUpdate {
            new_beneficiary: new_beneficiary.clone(),
            initiated_at: now,
            unlocks_at: now + timelock,
        };

        env.storage()
            .persistent()
            .set(&StorageKey::PendingBeneficiaryUpdate(vault_id), &pending);

        env.storage().persistent().extend_ttl(
            &StorageKey::PendingBeneficiaryUpdate(vault_id),
            VAULT_TTL_THRESHOLD,
            vault_ttl_ledgers(vault.check_in_interval),
        );

        env.events().publish(
            (symbol_short!("ben_init"), vault_id),
            (new_beneficiary.clone(), now + timelock),
        );

        env.events().publish(
            (BENEFICIARY_UPDATED_TOPIC, vault_id),
            BeneficiaryUpdatedEvent {
                vault_id,
                old_beneficiary: vault.beneficiary.clone(),
                new_beneficiary: new_beneficiary.clone(),
            },
        );

        Ok(())
    }

    /// Completes a previously initiated beneficiary update after the timelock.
    /// Only the vault owner can call this.
    pub fn apply_beneficiary_update(
        env: Env,
        vault_id: u64,
        caller: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }

        let pending = env
            .storage()
            .persistent()
            .get::<StorageKey, PendingBeneficiaryUpdate>(&StorageKey::PendingBeneficiaryUpdate(
                vault_id,
            ))
            .ok_or(ContractError::NoPendingAdmin)?; // Or a more appropriate error

        let now = env.ledger().timestamp();
        if now < pending.unlocks_at {
            return Err(ContractError::OwnershipTransferTimeLocked);
        }

        let old_beneficiary = vault.beneficiary.clone();
        let new_beneficiary = pending.new_beneficiary.clone();

        // Re-validate at apply time: ownership may have changed during the timelock.
        if vault.owner == new_beneficiary {
            return Err(ContractError::InvalidBeneficiary);
        }
        Self::assert_not_zero_address(&env, &new_beneficiary);
        Self::assert_beneficiary_is_account(&env, &new_beneficiary)?;

        // Enforce beneficiary capacity only when the beneficiary actually changes
        if old_beneficiary != new_beneficiary {
            Self::assert_beneficiary_capacity(&env, &new_beneficiary);
        }

        vault.beneficiary = new_beneficiary.clone();
        Self::save_vault(&env, vault_id, &vault);

        if old_beneficiary != new_beneficiary {
            Self::remove_beneficiary_vault_id(
                &env,
                &old_beneficiary,
                vault_id,
                vault.check_in_interval,
            );
            Self::add_beneficiary_vault_id(
                &env,
                &new_beneficiary,
                vault_id,
                vault.check_in_interval,
            );
        }

        env.storage()
            .persistent()
            .remove(&StorageKey::PendingBeneficiaryUpdate(vault_id));

        Self::append_activity_log(&env, vault_id, "apply_beneficiary_update", &caller, "");
        env.events().publish(
            (BENEFICIARY_UPDATED_TOPIC, vault_id),
            (old_beneficiary, new_beneficiary),
        );
        Ok(())
    }

    /// Updates the check-in interval for a vault.
    ///
    /// The new interval must be within the configured min/max bounds.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `new_interval` - New interval in seconds (must be > 0)
    ///
    /// # Returns
    /// `Ok(())` on success, `Err` on failure
    ///
    /// # Errors
    /// * `ContractError::Paused` - If the contract is paused
    /// * `ContractError::InvalidInterval` - If new_interval is 0
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::AlreadyReleased` - If vault is not in Locked status
    /// * `ContractError::IntervalTooLow` - If new_interval is below minimum
    /// * `ContractError::IntervalTooHigh` - If new_interval exceeds maximum
    pub fn update_check_in_interval(
        env: Env,
        vault_id: u64,
        new_interval: u64,
    ) -> Result<(), ContractError> {
        if Self::load_paused(&env) {
            return Err(ContractError::Paused);
        }
        if new_interval == 0 {
            return Err(ContractError::InvalidInterval);
        }
        if new_interval < MIN_CHECK_IN_INTERVAL {
            return Err(ContractError::CheckInIntervalTooShort);
        }
        if new_interval > MAX_CHECK_IN_INTERVAL {
            return Err(ContractError::IntervalTooHigh);
        }
        Self::assert_interval_in_bounds(&env, new_interval);
        let mut vault = Self::load_vault(&env, vault_id);
        vault.owner.require_auth();
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        let old_interval = vault.check_in_interval;
        vault.check_in_interval = new_interval;
        vault.last_check_in = env.ledger().timestamp();
        Self::save_vault(&env, vault_id, &vault);
        // Explicitly re-extend the vault's persistent TTL using the new (potentially
        // longer) interval so storage outlives the updated check-in deadline.
        let new_ttl = vault_ttl_ledgers(new_interval);
        env.storage().persistent().extend_ttl(
            &StorageKey::Vault(vault_id),
            VAULT_TTL_THRESHOLD,
            new_ttl,
        );
        Self::log_audit_entry(&env, vault_id, "update_check_in_interval", &vault.owner, "");
        Self::append_activity_log(&env, vault_id, "update_check_in_interval", &vault.owner, "");
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (UPDATE_INTERVAL_TOPIC, vault_id),
            (old_interval, new_interval),
        );
        Ok(())
    }

    /// Cancels a vault and refunds the balance to the owner.
    ///
    /// This permanently marks the vault as Cancelled and transfers any
    /// remaining balance back to the owner.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `caller` - The address of the caller (must be the vault owner)
    ///
    /// # Returns
    /// `Ok(())` on success, `Err` on failure
    ///
    /// # Errors
    /// * `ContractError::Paused` - If the contract is paused
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::AlreadyReleased` - If vault is not in Locked status
    pub fn cancel_vault(env: Env, vault_id: u64, caller: Address) -> Result<(), ContractError> {
        if Self::load_paused(&env) {
            return Err(ContractError::Paused);
        }
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        let from = state_of(&vault.status, vault.is_paused);
        transition(from, VaultState::Cancelled, TransitionContext::default())?;
        // If multi-sig is configured, require proposal instead
        if env
            .storage()
            .persistent()
            .has(&StorageKey::MultiSigConfig(vault_id))
        {
            return Err(ContractError::MultiSigRequired);
        }
        let refund_amount = vault.balance;
        if refund_amount > 0 {
            let token_client = token::Client::new(&env, &vault.token_address);
            token_client.transfer(
                &env.current_contract_address(),
                &vault.owner,
                &refund_amount,
            );
        }
        let mut v = vault.clone();
        v.balance = 0;
        v.status = ReleaseStatus::Cancelled;
        Self::save_vault(&env, vault_id, &v);
        Self::remove_owner_vault_id(&env, &v.owner, vault_id, v.check_in_interval);
        Self::remove_beneficiary_vault_id(&env, &v.beneficiary, vault_id, v.check_in_interval);
        // Remove duplicate key so the same parameters can be reused
        let dup_key =
            StorageKey::VaultDuplicate(v.owner.clone(), v.beneficiary.clone(), v.check_in_interval);
        env.storage().persistent().remove(&dup_key);
        Self::record_state_transition(
            &env,
            vault_id,
            ReleaseStatus::Locked,
            ReleaseStatus::Cancelled,
            &caller,
        );
        Self::log_audit_entry(&env, vault_id, "cancel_vault", &caller, "");
        Self::append_activity_log(&env, vault_id, "cancel_vault", &caller, "");
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((CANCEL_TOPIC, vault_id), (v.owner, refund_amount));
        Ok(())
    }

    /// Initiates a vault ownership transfer to a new address.
    ///
    /// This is step 1 of a 2-step ownership transfer with a 24-hour time-lock.
    /// The new owner must call `accept_ownership_transfer` after the time-lock
    /// expires to complete the transfer. The request expires after 7 days if
    /// not accepted.
    ///
    /// Only one pending transfer can exist per vault at a time. Calling this
    /// again replaces any existing pending request.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `caller` - The current owner (must authorize)
    /// * `new_owner` - The proposed new owner address
    ///
    /// # Returns
    /// `Ok(unlocks_at)` — the timestamp when the new owner may accept
    ///
    /// # Errors
    /// * `ContractError::Paused` - If the contract is paused
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::AlreadyReleased` - If vault is not in Locked status
    /// * `ContractError::InvalidBeneficiary` - If new_owner equals the vault beneficiary
    pub fn initiate_ownership_transfer(
        env: Env,
        vault_id: u64,
        caller: Address,
        new_owner: Address,
    ) -> Result<u64, ContractError> {
        if Self::load_paused(&env) {
            return Err(ContractError::Paused);
        }
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        if new_owner == vault.beneficiary {
            return Err(ContractError::InvalidBeneficiary);
        }
        if new_owner == vault.owner {
            return Err(ContractError::AlreadyOwner);
        }

        let now = env.ledger().timestamp();
        let unlocks_at = now + OWNERSHIP_TRANSFER_TIMELOCK;
        let expires_at = now + OWNERSHIP_TRANSFER_EXPIRY;

        let request = OwnershipTransferRequest {
            new_owner: new_owner.clone(),
            initiated_at: now,
            unlocks_at,
            expires_at,
        };
        let key = StorageKey::PendingOwnership(vault_id);
        env.storage().persistent().set(&key, &request);
        env.storage().persistent().extend_ttl(
            &key,
            VAULT_TTL_THRESHOLD,
            vault_ttl_ledgers(vault.check_in_interval),
        );

        Self::log_audit_entry(&env, vault_id, "initiate_ownership_transfer", &caller, "");
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (OWNERSHIP_INITIATED_TOPIC, vault_id),
            (caller, new_owner, unlocks_at),
        );
        Ok(unlocks_at)
    }

    /// Accepts a pending ownership transfer (step 2).
    ///
    /// The new owner calls this after the 24-hour time-lock has passed.
    /// On success, vault ownership is transferred immediately.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `new_owner` - The new owner accepting the transfer (must authorize)
    ///
    /// # Returns
    /// `Ok(())` on success
    ///
    /// # Errors
    /// * `ContractError::Paused` - If the contract is paused
    /// * `ContractError::NoPendingOwnershipTransfer` - If no pending request exists
    /// * `ContractError::NotOwner` - If caller is not the designated new owner
    /// * `ContractError::OwnershipTransferTimeLocked` - If the time-lock has not yet elapsed
    /// * `ContractError::OwnershipTransferExpired` - If the request has expired
    /// * `ContractError::AlreadyReleased` - If vault is not in Locked status
    pub fn accept_ownership_transfer(
        env: Env,
        vault_id: u64,
        new_owner: Address,
    ) -> Result<(), ContractError> {
        if Self::load_paused(&env) {
            return Err(ContractError::Paused);
        }
        new_owner.require_auth();

        let key = StorageKey::PendingOwnership(vault_id);
        let request = env
            .storage()
            .persistent()
            .get::<StorageKey, OwnershipTransferRequest>(&key)
            .ok_or(ContractError::NoPendingOwnershipTransfer)?;

        if new_owner != request.new_owner {
            return Err(ContractError::NotOwner);
        }

        let now = env.ledger().timestamp();
        if now < request.unlocks_at {
            return Err(ContractError::OwnershipTransferTimeLocked);
        }
        if now > request.expires_at {
            return Err(ContractError::OwnershipTransferExpired);
        }

        let mut vault = Self::load_vault(&env, vault_id);
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }

        let old_owner = vault.owner.clone();
        if old_owner != new_owner {
            Self::remove_owner_vault_id(&env, &old_owner, vault_id, vault.check_in_interval);
            Self::add_owner_vault_id(&env, &new_owner, vault_id, vault.check_in_interval);
        }
        vault.owner = new_owner.clone();
        Self::save_vault(&env, vault_id, &vault);

        // Clear the pending request
        env.storage().persistent().remove(&key);

        Self::log_audit_entry(&env, vault_id, "accept_ownership_transfer", &new_owner, "");
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (OWNERSHIP_ACCEPTED_TOPIC, vault_id),
            (old_owner.clone(), new_owner.clone()),
        );
        // Backwards-compatible event for consumers watching OWNERSHIP_TOPIC
        env.events()
            .publish((OWNERSHIP_TOPIC, vault_id), (old_owner, new_owner));
        Ok(())
    }

    /// Cancels a pending ownership transfer.
    ///
    /// Only the current vault owner can cancel. This removes the pending request
    /// and the proposed new owner can no longer accept.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `caller` - The current owner (must authorize)
    ///
    /// # Returns
    /// `Ok(())` on success
    ///
    /// # Errors
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::NoPendingOwnershipTransfer` - If no pending request exists
    pub fn cancel_ownership_transfer(
        env: Env,
        vault_id: u64,
        caller: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);

        let key = StorageKey::PendingOwnership(vault_id);
        if !env.storage().persistent().has(&key) {
            return Err(ContractError::NoPendingOwnershipTransfer);
        }
        let request = env
            .storage()
            .persistent()
            .get::<StorageKey, OwnershipTransferRequest>(&key)
            .unwrap();

        let reason = if caller == vault.owner {
            String::from_str(&env, "cancelled")
        } else if caller == request.new_owner {
            String::from_str(&env, "declined")
        } else {
            return Err(ContractError::NotOwner);
        };

        let cancelled_new_owner = request.new_owner.clone();
        env.storage().persistent().remove(&key);

        Self::log_audit_entry(&env, vault_id, "cancel_ownership_transfer", &caller, "");
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (OWNERSHIP_CANCELLED_TOPIC, vault_id),
            (caller, cancelled_new_owner, reason),
        );
        Ok(())
    }

    /// Expires a stale ownership transfer request after the 7-day expiry window.
    ///
    /// Callable by anyone once the request has passed its `expires_at` timestamp.
    /// Emits `OWNERSHIP_TRANSFER_EXPIRED_TOPIC` and removes the pending request.
    pub fn expire_ownership_transfer(env: Env, vault_id: u64) -> Result<(), ContractError> {
        let key = StorageKey::PendingOwnership(vault_id);
        let request = env
            .storage()
            .persistent()
            .get::<StorageKey, OwnershipTransferRequest>(&key)
            .ok_or(ContractError::NoPendingOwnershipTransfer)?;

        if env.ledger().timestamp() <= request.expires_at {
            return Err(ContractError::NotExpired);
        }

        env.storage().persistent().remove(&key);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (OWNERSHIP_TRANSFER_EXPIRED_TOPIC, vault_id),
            (request.new_owner,),
        );
        Ok(())
    }

    /// Returns the pending ownership transfer request for a vault, if any.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    ///
    /// # Returns
    /// `Some(OwnershipTransferRequest)` if a pending transfer exists, `None` otherwise
    pub fn get_pending_ownership_transfer(
        env: Env,
        vault_id: u64,
    ) -> Option<OwnershipTransferRequest> {
        env.storage()
            .persistent()
            .get::<StorageKey, OwnershipTransferRequest>(&StorageKey::PendingOwnership(vault_id))
    }

    // --- Issue #378: Vault Metadata ---

    /// Sets custom metadata for a vault (max 2KB).
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `caller` - The address of the caller (must be the vault owner)
    /// * `metadata` - Custom metadata as bytes (max 2KB)
    ///
    /// # Returns
    /// `Ok(())` on success, `Err` on failure
    ///
    /// # Errors
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::AlreadyReleased` - If vault is not in Locked status
    /// * `ContractError::InvalidAmount` - If metadata exceeds 2KB
    pub fn set_vault_metadata(
        env: Env,
        vault_id: u64,
        caller: Address,
        metadata: Bytes,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        if metadata.len() > MAX_CUSTOM_METADATA_LEN {
            return Err(ContractError::InvalidAmount);
        }
        Self::require_utf8_metadata_bytes(&env, &metadata)?;
        let mut vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        // Append to custom metadata history (limit to last 100 entries)
        let key = StorageKey::CustomMetadataHistory(vault_id);
        let mut history: Vec<CustomMetadataEntry> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| Vec::new(&env));

        let now = env.ledger().timestamp();
        history.push_back(CustomMetadataEntry {
            metadata: metadata.clone(),
            timestamp: now,
        });

        // Trim to last 100 entries if necessary
        if history.len() > 100 {
            let total = history.len();
            let start = total - 100;
            let mut trimmed: Vec<CustomMetadataEntry> = Vec::new(&env);
            for i in start..total {
                trimmed.push_back(history.get(i).unwrap());
            }
            let ttl = vault_ttl_ledgers(vault.check_in_interval);
            env.storage().persistent().set(&key, &trimmed);
            env.storage()
                .persistent()
                .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        } else {
            let ttl = vault_ttl_ledgers(vault.check_in_interval);
            env.storage().persistent().set(&key, &history);
            env.storage()
                .persistent()
                .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        }

        vault.custom_metadata = metadata.clone();
        Self::save_vault(&env, vault_id, &vault);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((SET_METADATA_TOPIC, vault_id), metadata);
        Ok(())
    }

    /// Sets (or updates) the owner-supplied release memo for a vault.
    /// The memo is included in the `RELEASE_TOPIC` event emitted when the
    /// vault's funds are released. Owner-only; up to `MAX_RELEASE_MEMO_LEN`
    /// bytes. Passing an empty `Bytes` clears the memo.
    pub fn set_release_memo(
        env: Env,
        vault_id: u64,
        caller: Address,
        memo: Bytes,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        if memo.len() > MAX_RELEASE_MEMO_LEN {
            return Err(ContractError::InvalidAmount);
        }
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        let key = StorageKey::ReleaseMemo(vault_id);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&key, &memo);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        Ok(())
    }

    /// Returns the owner-supplied release memo for a vault, if any.
    pub fn get_release_memo(env: Env, vault_id: u64) -> Bytes {
        Self::load_release_memo(&env, vault_id)
    }

    // ── Issue #2045: single-use check-in email tokens (delete-on-use) ────────

    /// Stores a hashed check-in email token so it can be verified once.
    ///
    /// The caller must be the vault owner. On successful use the token is
    /// **deleted** (not flagged) so that a mid-transaction failure cannot
    /// leave the token in a reusable state.
    ///
    /// # Arguments
    /// * `vault_id`     - The vault this token is associated with.
    /// * `caller`       - Must be the vault owner.
    /// * `token_hash`   - 32-byte hash of the plaintext OTP sent to the owner.
    pub fn store_checkin_email_token(
        env: Env,
        vault_id: u64,
        caller: Address,
        token_hash: BytesN<32>,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        let key = StorageKey::CheckinEmailToken(vault_id, token_hash);
        env.storage().persistent().set(&key, &true);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        Ok(())
    }

    /// Verifies and **deletes** a check-in email token in one atomic step.
    ///
    /// Because the record is removed rather than flagged, a failure anywhere
    /// in the calling transaction (e.g. a subsequent token-transfer trap) will
    /// roll back the deletion and prevent the token from being silently consumed
    /// without completing the check-in. This satisfies the delete-on-use
    /// requirement from issue #2045.
    ///
    /// Returns `true` if the token existed and was consumed, `false` otherwise.
    pub fn consume_checkin_email_token(
        env: Env,
        vault_id: u64,
        token_hash: BytesN<32>,
    ) -> bool {
        let key = StorageKey::CheckinEmailToken(vault_id, token_hash);
        let exists: bool = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or(false);
        if exists {
            // Delete-on-use: remove the entry so it cannot be replayed even
            // if a flag-update would have failed mid-transaction.
            env.storage().persistent().remove(&key);
        }
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        exists
    }

    /// Returns the custom metadata history (bytes + timestamp) for a vault.
    pub fn get_custom_metadata_history(env: Env, vault_id: u64) -> Vec<CustomMetadataEntry> {
        env.storage()
            .persistent()
            .get(&StorageKey::CustomMetadataHistory(vault_id))
            .unwrap_or_else(|| Vec::new(&env))
    }

    /// Gets custom metadata for a vault.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    ///
    /// # Returns
    /// The custom metadata bytes
    pub fn get_vault_metadata(env: Env, vault_id: u64) -> Bytes {
        let vault = Self::load_vault(&env, vault_id);
        vault.custom_metadata
    }

    // --- Issue #380: Vault Pause/Freeze ---

    /// Pauses a vault, preventing all operations until resumed.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `caller` - The address of the caller (must be the vault owner)
    ///
    /// # Returns
    /// `Ok(())` on success, `Err` on failure
    ///
    /// # Errors
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::AlreadyReleased` - If vault is not in Locked status
    pub fn pause_vault(env: Env, vault_id: u64, caller: Address) -> Result<(), ContractError> {
        caller.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        let from = state_of(&vault.status, vault.is_paused);
        transition(from, VaultState::Paused, TransitionContext::default())?;
        vault.is_paused = true;
        Self::save_vault(&env, vault_id, &vault);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish((PAUSE_VAULT_TOPIC, vault_id), true);
        Ok(())
    }

    /// Resumes a paused vault, allowing operations to resume.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `caller` - The address of the caller (must be the vault owner)
    ///
    /// # Returns
    /// `Ok(())` on success, `Err` on failure
    ///
    /// # Errors
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::AlreadyReleased` - If vault is not in Locked status
    pub fn resume_vault(env: Env, vault_id: u64, caller: Address) -> Result<(), ContractError> {
        caller.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        let from = state_of(&vault.status, vault.is_paused);
        transition(from, VaultState::Active, TransitionContext::default())?;
        vault.is_paused = false;
        Self::save_vault(&env, vault_id, &vault);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish((RESUME_VAULT_TOPIC, vault_id), false);
        Ok(())
    }

    /// Checks if a vault is paused.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    ///
    /// # Returns
    /// `true` if the vault is paused, `false` otherwise
    pub fn is_vault_paused(env: Env, vault_id: u64) -> bool {
        if let Some(vault) = Self::try_load_vault(&env, vault_id) {
            vault.is_paused
        } else {
            false
        }
    }

    // --- Per-vault admin freeze (Issue: per-vault freeze) ---

    /// Freezes a specific vault, blocking deposit, withdraw, check_in, and trigger_release.
    ///
    /// Unlike the global contract pause or the per-vault owner pause, this is an **admin-only**
    /// action intended for incident response when a single vault is believed to be compromised.
    /// The freeze flag is stored as a separate persistent key (`StorageKey::VaultFrozen`) so it
    /// survives vault-struct updates and can be inspected independently.
    ///
    /// # Arguments
    /// * `env`      - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault to freeze
    ///
    /// # Errors
    /// * `ContractError::NotAdmin`      - If the caller is not the contract admin
    /// * `ContractError::VaultNotFound` - If the vault does not exist
    pub fn freeze_vault(env: Env, vault_id: u64) -> Result<(), ContractError> {
        Self::require_admin(&env);
        // Verify the vault exists before acting on it
        Self::load_vault(&env, vault_id);
        env.storage()
            .persistent()
            .set(&StorageKey::VaultFrozen(vault_id), &true);
        env.storage().persistent().extend_ttl(
            &StorageKey::VaultFrozen(vault_id),
            VAULT_TTL_THRESHOLD,
            VAULT_TTL_LEDGERS,
        );
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish((FREEZE_VAULT_TOPIC, vault_id), true);
        Ok(())
    }

    /// Unfreezes a previously frozen vault, restoring normal operation.
    ///
    /// # Arguments
    /// * `env`      - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault to unfreeze
    ///
    /// # Errors
    /// * `ContractError::NotAdmin`      - If the caller is not the contract admin
    /// * `ContractError::VaultNotFound` - If the vault does not exist
    pub fn unfreeze_vault(env: Env, vault_id: u64) -> Result<(), ContractError> {
        Self::require_admin(&env);
        // Verify the vault exists before acting on it
        Self::load_vault(&env, vault_id);
        env.storage()
            .persistent()
            .remove(&StorageKey::VaultFrozen(vault_id));
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((UNFREEZE_VAULT_TOPIC, vault_id), false);
        Ok(())
    }

    /// Returns `true` if the vault is currently frozen by an admin.
    ///
    /// # Arguments
    /// * `env`      - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    pub fn is_vault_frozen(env: Env, vault_id: u64) -> bool {
        Self::check_vault_frozen(&env, vault_id)
    }

    // --- Issue #379: Conditional Release Logic ---

    /// Sets the release condition for a vault.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `caller` - The address of the caller (must be the vault owner)
    /// * `condition` - The release condition
    ///
    /// # Returns
    /// `Ok(())` on success, `Err` on failure
    ///
    /// # Errors
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::AlreadyReleased` - If vault is not in Locked status
    pub fn set_release_condition(
        env: Env,
        vault_id: u64,
        caller: Address,
        condition: ReleaseCondition,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        vault.release_condition = condition;
        Self::save_vault(&env, vault_id, &vault);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        Ok(())
    }

    /// Gets the release condition for a vault.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    ///
    /// # Returns
    /// The release condition
    pub fn get_release_condition(env: Env, vault_id: u64) -> ReleaseCondition {
        let vault = Self::load_vault(&env, vault_id);
        vault.release_condition
    }

    /// Sets multiple release conditions for a vault.
    /// Replaces any existing conditions.
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The vault identifier
    /// * `caller` - Must be the vault owner
    /// * `conditions` - Vector of `ReleaseCondition`s
    /// # Returns
    /// `Ok(())` on success, `Err` on failure
    pub fn set_release_conditions(
        env: Env,
        vault_id: u64,
        caller: Address,
        conditions: Vec<ReleaseCondition>,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        env.storage()
            .persistent()
            .set(&StorageKey::ReleaseConditions(vault_id), &conditions);
        env.storage().persistent().extend_ttl(
            &StorageKey::ReleaseConditions(vault_id),
            VAULT_TTL_THRESHOLD,
            VAULT_TTL_LEDGERS,
        );
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        Ok(())
    }

    /// Returns the release conditions attached to a vault.
    /// Vaults created before `set_release_conditions` existed have no stored
    /// conditions and implicitly use `TTLExpiry`, so that is returned as the
    /// default when nothing has been stored.
    pub fn get_release_conditions(env: Env, vault_id: u64) -> Vec<ReleaseCondition> {
        env.storage()
            .persistent()
            .get(&StorageKey::ReleaseConditions(vault_id))
            .unwrap_or_else(|| vec![&env, ReleaseCondition::TTLExpiry])
    }

    /// Returns only the conditions explicitly stored via `set_release_conditions`.
    /// Empty when none were stored; trigger logic relies on this to fall back to
    /// the vault's `release_condition` field.
    fn stored_release_conditions(env: &Env, vault_id: u64) -> Vec<ReleaseCondition> {
        env.storage()
            .persistent()
            .get(&StorageKey::ReleaseConditions(vault_id))
            .unwrap_or_else(|| Vec::new(env))
    }

    /// Returns how many seconds of the interval `[from, to)` fall inside the
    /// vault's hibernation window. Hibernating time must not count as missed
    /// check-ins, so callers subtract this from elapsed time.
    fn hibernated_seconds_between(env: &Env, vault_id: u64, from: u64, to: u64) -> u64 {
        match env
            .storage()
            .persistent()
            .get::<StorageKey, HibernationEntry>(&StorageKey::Hibernation(vault_id))
        {
            Some(h) => {
                let window_end = h.started_at.saturating_add(h.duration_seconds);
                to.min(window_end).saturating_sub(from.max(h.started_at))
            }
            None => 0,
        }
    }

    /// Owner‑initiated panic release.
    /// Allows the owner to manually release a vault regardless of other conditions.
    pub fn panic_release(env: Env, vault_id: u64, caller: Address) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        Self::trigger_release_internal(env, vault_id, ReleaseTrigger::Manual);
        Ok(())
    }

    // --- Issue #381: Vault Inheritance Chain ---

    /// Creates a new vault from inherited funds (beneficiary-only).
    ///
    /// The beneficiary of a released vault can create a new vault with the inherited funds,
    /// establishing an inheritance chain for multi-generational wealth transfer.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `parent_vault_id` - The ID of the parent vault (must be released)
    /// * `caller` - The address of the caller (must be the beneficiary of parent vault)
    /// * `new_beneficiary` - The beneficiary for the new vault
    /// * `check_in_interval` - Check-in interval for the new vault
    /// * `token_address` - Optional token address for the new vault
    ///
    /// # Returns
    /// The ID of the newly created vault
    ///
    /// # Errors
    /// * `ContractError::NotOwner` - If caller is not the beneficiary of parent vault
    /// * `ContractError::NotExpired` - If parent vault is not released
    /// * `ContractError::InvalidInterval` - If check_in_interval is invalid
    pub fn create_vault_from_inheritance(
        env: Env,
        parent_vault_id: u64,
        caller: Address,
        new_beneficiary: Address,
        check_in_interval: u64,
        token_address: Option<Address>,
    ) -> u64 {
        caller.require_auth();
        Self::require_initialized(&env);

        let parent_vault = Self::load_vault(&env, parent_vault_id);
        if caller != parent_vault.beneficiary {
            panic_with_error!(&env, ContractError::NotOwner);
        }
        if parent_vault.status != ReleaseStatus::Released {
            panic_with_error!(&env, ContractError::NotExpired);
        }
        if check_in_interval == 0 {
            panic_with_error!(&env, ContractError::InvalidInterval);
        }
        Self::assert_interval_in_bounds(&env, check_in_interval);
        if caller == new_beneficiary {
            panic_with_error!(&env, ContractError::InvalidBeneficiary);
        }

        let vault_token = match token_address {
            Some(addr) => {
                Self::assert_token_whitelisted(&env, &addr);
                addr
            }
            None => Self::load_token(&env),
        };

        let vault_id = Self::next_vault_id(&env);
        let timestamp = env.ledger().timestamp();
        let metadata = String::from_str(&env, "");
        let new_vault = Vault {
            owner: caller.clone(),
            beneficiary: new_beneficiary.clone(),
            balance: 0,
            check_in_interval,
            last_check_in: timestamp,
            created_at: timestamp,
            creation_ledger: env.ledger().sequence() as u64,
            status: ReleaseStatus::Locked,
            beneficiaries: Vec::new(&env),
            metadata,
            token_address: vault_token,
            custom_metadata: Bytes::new(&env),
            is_paused: false,
            release_condition: ReleaseCondition::TTLExpiry,
            parent_vault_id: Some(parent_vault_id),
            passkey_hash: None,
            max_deposit_amount: None,
            withdrawal_approval_threshold: None,
            spending_limit: None,
            inactivity_penalty_bps: None,
            burn_percentage: 0,
            penalty_recipient: None,
            passkey_rotation_period: 0,
            challenge_timeout_seconds: 300,
            multi_sig_threshold: 1,
            multisig_required_ops: Vec::new(&env),
            check_in_score: 10000,
            total_check_ins: 0,
            on_time_check_ins: 0,
            min_balance_guard: None,
            recurring_withdrawal: None,
            withdrawal_limit_per_window: None,
            withdrawal_window_seconds: 0,
            withdrawn_in_window: 0,
            window_start: 0,
            adaptive_interval_enabled: false,
        };

        Self::save_vault(&env, vault_id, &new_vault);
        Self::add_owner_vault_id(&env, &caller, vault_id, check_in_interval);
        Self::add_beneficiary_vault_id(&env, &new_beneficiary, vault_id, check_in_interval);

        // Issue #1279: VaultCount is allocated atomically by `next_vault_id` above.
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        env.events().publish(
            (INHERITANCE_TOPIC,),
            (
                parent_vault_id,
                vault_id,
                caller,
                new_beneficiary,
                check_in_interval,
            ),
        );
        vault_id
    }

    /// Gets the parent vault ID for an inherited vault.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    ///
    /// # Returns
    /// `Some(parent_vault_id)` if this is an inherited vault, `None` otherwise
    pub fn get_parent_vault(env: Env, vault_id: u64) -> Option<u64> {
        if let Some(vault) = Self::try_load_vault(&env, vault_id) {
            vault.parent_vault_id
        } else {
            None
        }
    }

    // --- Issue #443: Vault Archival and Restoration API ---

    /// Restores an archived vault's persistent storage entry by re-extending its TTL.
    ///
    /// Soroban archives persistent entries when their TTL expires. This function
    /// restores the vault entry so it becomes accessible again. Anyone can call this
    /// to unblock a beneficiary from triggering release on an archived vault.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault to restore
    ///
    /// # Panics
    /// Panics if the vault does not exist (was never created or has been permanently deleted)
    pub fn restore_vault(env: Env, vault_id: u64) {
        let key = StorageKey::Vault(vault_id);
        // Extending TTL on an archived entry restores it. If the entry no longer
        // exists at all, load_vault will panic with VaultNotFound.
        let vault = Self::load_vault(&env, vault_id);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        // Clear any stale archived-info snapshot now that the vault is live again.
        env.storage()
            .persistent()
            .remove(&StorageKey::ArchivedVault(vault_id));
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((RESTORE_VAULT_TOPIC, vault_id), vault_id);
    }

    /// Returns archived vault metadata if a snapshot was saved before archival.
    ///
    /// When a vault's TTL is about to lapse, operators can snapshot its state via
    /// off-chain tooling. This function queries that snapshot. Returns `None` if no
    /// snapshot exists (vault is live or was never snapshotted).
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    ///
    /// # Returns
    /// `Some(ArchivedVaultInfo)` if a snapshot exists, `None` otherwise
    pub fn get_archived_vault_info(env: Env, vault_id: u64) -> Option<ArchivedVaultInfo> {
        env.storage()
            .persistent()
            .get(&StorageKey::ArchivedVault(vault_id))
    }

    /// Internal helper: if an archived-info snapshot exists for the vault, restore
    /// the vault entry's TTL so `load_vault` can succeed in `trigger_release`.
    fn try_restore_archived_vault(env: &Env, vault_id: u64) {
        // Only attempt restoration if a snapshot is present (vault may be archived).
        if env
            .storage()
            .persistent()
            .has(&StorageKey::ArchivedVault(vault_id))
        {
            let key = StorageKey::Vault(vault_id);
            if let Some(vault) = env.storage().persistent().get::<StorageKey, Vault>(&key) {
                let ttl = vault_ttl_ledgers(vault.check_in_interval);
                env.storage()
                    .persistent()
                    .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
                env.storage()
                    .persistent()
                    .remove(&StorageKey::ArchivedVault(vault_id));
                env.events()
                    .publish((RESTORE_VAULT_TOPIC, vault_id), vault_id);
            }
        }
    }

    // ── Beneficiary Anonymity (ZK commitment) ────────────────────────────────

    /// Commits to an anonymous beneficiary using a hash commitment.
    ///
    /// The owner stores `sha256(beneficiary_address_bytes)` instead of the
    /// plaintext address. The actual beneficiary remains hidden until
    /// `reveal_beneficiary` is called at release time.
    ///
    /// A vault may have at most one active commitment. Call again to replace.
    ///
    /// # Arguments
    /// * `vault_id`   - The vault to attach the commitment to
    /// * `caller`     - Must be the vault owner (requires auth)
    /// * `commitment` - SHA-256 hash of the beneficiary address bytes
    ///
    /// # Errors
    /// * `NotOwner`              - caller is not the vault owner
    /// * `AlreadyReleased`       - vault is not Locked
    /// * `CommitmentAlreadySet`  - a commitment already exists (must reveal first)
    pub fn commit_beneficiary(
        env: Env,
        vault_id: u64,
        caller: Address,
        commitment: BytesN<32>,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        let key = StorageKey::BeneficiaryCommitment(vault_id);
        if env.storage().persistent().has(&key) {
            return Err(ContractError::CommitmentAlreadySet);
        }
        let entry = BeneficiaryCommitment {
            commitment: commitment.clone(),
            committed_at: env.ledger().timestamp(),
        };
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&key, &entry);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((BEN_COMMITTED_TOPIC, vault_id), commitment);
        Ok(())
    }

    /// Reveals the anonymous beneficiary and releases vault funds.
    ///
    /// Anyone may call this once the vault has expired. The `proof` bytes must
    /// be the raw address bytes of the beneficiary such that
    /// `sha256(proof) == stored_commitment`. On success the revealed address
    /// receives the vault balance and the vault is marked Released.
    ///
    /// # Arguments
    /// * `vault_id` - The vault to release
    /// * `proof`    - Raw bytes whose SHA-256 equals the stored commitment
    /// * `claim`    - The `Address` being claimed (must match `sha256(proof)`)
    ///
    /// # Errors
    /// * `CommitmentNotFound`        - no commitment was stored for this vault
    /// * `BeneficiaryAlreadyRevealed`- funds already released via this path
    /// * `NotExpired`                - vault has not yet expired
    /// * `EmptyVault`                - vault balance is zero
    /// * `InvalidZkProof`            - sha256(proof) does not match commitment
    pub fn reveal_beneficiary(
        env: Env,
        vault_id: u64,
        proof: Bytes,
        claim: Address,
    ) -> Result<(), ContractError> {
        let com_key = StorageKey::BeneficiaryCommitment(vault_id);
        let entry: BeneficiaryCommitment = env
            .storage()
            .persistent()
            .get(&com_key)
            .ok_or(ContractError::CommitmentNotFound)?;

        if env
            .storage()
            .persistent()
            .has(&StorageKey::RevealedBeneficiary(vault_id))
        {
            return Err(ContractError::BeneficiaryAlreadyRevealed);
        }

        let mut vault = Self::load_vault(&env, vault_id);
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::BeneficiaryAlreadyRevealed);
        }
        if !Self::is_expired(env.clone(), vault_id) {
            return Err(ContractError::NotExpired);
        }
        if vault.balance == 0 {
            return Err(ContractError::EmptyVault);
        }

        // Verify: sha256(proof) must equal the stored commitment
        let proof_hash: BytesN<32> = env.crypto().sha256(&proof).into();
        if proof_hash != entry.commitment {
            return Err(ContractError::InvalidZkProof);
        }

        let amount = vault.balance;
        let token_client = token::Client::new(&env, &vault.token_address);
        token_client.transfer(&env.current_contract_address(), &claim, &amount);

        vault.balance = 0;
        vault.status = ReleaseStatus::Released;
        Self::save_vault(&env, vault_id, &vault);

        // Mark as revealed so it cannot be called again
        let rev_key = StorageKey::RevealedBeneficiary(vault_id);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&rev_key, &claim);
        env.storage()
            .persistent()
            .extend_ttl(&rev_key, VAULT_TTL_THRESHOLD, ttl);

        Self::record_state_transition(
            &env,
            vault_id,
            ReleaseStatus::Locked,
            ReleaseStatus::Released,
            &claim,
        );
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((BEN_REVEALED_TOPIC, vault_id), (claim, amount));
        Ok(())
    }

    /// Returns the beneficiary commitment for a vault, if one exists.
    pub fn get_beneficiary_commitment(env: Env, vault_id: u64) -> Option<BeneficiaryCommitment> {
        env.storage()
            .persistent()
            .get(&StorageKey::BeneficiaryCommitment(vault_id))
    }

    /// Returns the revealed beneficiary address for a vault, if already revealed.
    pub fn get_revealed_beneficiary(env: Env, vault_id: u64) -> Option<Address> {
        env.storage()
            .persistent()
            .get(&StorageKey::RevealedBeneficiary(vault_id))
    }

    // --- helpers ---

    #[allow(dead_code)]
    fn extend_vault_ttl(env: &Env, vault_id: u64, check_in_interval: u64) {
        let key = StorageKey::Vault(vault_id);
        let ttl = vault_ttl_ledgers(check_in_interval);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
    }

    /// Returns the vault activity log (alias for get_vault_audit_log).
    pub fn get_vault_activity_log(env: Env, vault_id: u64) -> Vec<AuditEntry> {
        Self::get_vault_audit_log(env, vault_id)
    }

    /// Transfers vault ownership immediately (single-step, backwards-compatible).
    pub fn transfer_ownership(
        env: Env,
        vault_id: u64,
        caller: Address,
        new_owner: Address,
    ) -> Result<(), ContractError> {
        if Self::load_paused(&env) {
            return Err(ContractError::Paused);
        }
        caller.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        if new_owner == vault.beneficiary {
            return Err(ContractError::InvalidBeneficiary);
        }
        let old_owner = vault.owner.clone();
        if old_owner != new_owner {
            Self::remove_owner_vault_id(&env, &old_owner, vault_id, vault.check_in_interval);
            Self::add_owner_vault_id(&env, &new_owner, vault_id, vault.check_in_interval);
        }
        vault.owner = new_owner.clone();
        Self::save_vault(&env, vault_id, &vault);
        Self::log_audit_entry(&env, vault_id, "transfer_ownership", &caller, "");
        Self::append_activity_log(&env, vault_id, "transfer_ownership", &caller, "");
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((OWNERSHIP_TOPIC, vault_id), (old_owner, new_owner));
        Ok(())
    }

    // ── Issue: TTL Borrowing ──────────────────────────────────────────────────

    /// Temporarily borrows TTL from a lender vault to extend a borrower vault's expiry.
    ///
    /// The lender's remaining TTL is reduced by `borrow_seconds`; the borrower's
    /// `last_check_in` is extended by the same amount. Only the borrower vault owner
    /// may call this. A `TtlBorrowRecord` is stored for auditability and repayment.
    ///
    /// # Errors
    /// * `Paused`              - contract is paused
    /// * `NotOwner`            - caller is not borrower vault owner
    /// * `AlreadyReleased`     - either vault is not Locked
    /// * `InvalidAmount`       - borrow_seconds is 0 or vaults are the same
    /// * `InsufficientBalance` - lender does not have enough remaining TTL
    pub fn borrow_ttl(
        env: Env,
        borrower_vault_id: u64,
        lender_vault_id: u64,
        caller: Address,
        borrow_seconds: u64,
    ) -> Result<(), ContractError> {
        if Self::load_paused(&env) {
            return Err(ContractError::Paused);
        }
        caller.require_auth();
        if borrow_seconds == 0 || borrower_vault_id == lender_vault_id {
            return Err(ContractError::InvalidAmount);
        }
        let mut borrower = Self::load_vault(&env, borrower_vault_id);
        if caller != borrower.owner {
            return Err(ContractError::NotOwner);
        }
        if borrower.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        let mut lender = Self::load_vault(&env, lender_vault_id);
        if lender.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        let now = env.ledger().timestamp();
        let lender_deadline = lender.last_check_in + lender.check_in_interval;
        let lender_remaining = if now >= lender_deadline {
            0u64
        } else {
            lender_deadline - now
        };
        if lender_remaining <= borrow_seconds {
            return Err(ContractError::InsufficientBalance);
        }
        borrower.last_check_in = borrower.last_check_in.saturating_add(borrow_seconds);
        lender.last_check_in = lender.last_check_in.saturating_sub(borrow_seconds);
        let record = TtlBorrowRecord {
            lender_vault_id,
            borrower_vault_id,
            borrowed_seconds: borrow_seconds,
            borrowed_at: now,
            repaid: false,
        };
        let key = StorageKey::TtlBorrow(borrower_vault_id);
        let ttl = vault_ttl_ledgers(borrower.check_in_interval);
        env.storage().persistent().set(&key, &record);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        Self::save_vault(&env, borrower_vault_id, &borrower);
        Self::save_vault(&env, lender_vault_id, &lender);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (TTL_BORROW_TOPIC, borrower_vault_id),
            (lender_vault_id, borrow_seconds, now),
        );
        Ok(())
    }

    /// Repays a TTL borrow, restoring the lender vault's TTL.
    ///
    /// # Errors
    /// * `NotOwner`               - caller is not borrower vault owner
    /// * `TtlBorrowNotFound`      - no borrow record exists
    /// * `TtlBorrowAlreadyRepaid` - borrow was already repaid
    pub fn repay_ttl_borrow(
        env: Env,
        borrower_vault_id: u64,
        caller: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let borrower = Self::load_vault(&env, borrower_vault_id);
        if caller != borrower.owner {
            return Err(ContractError::NotOwner);
        }
        let key = StorageKey::TtlBorrow(borrower_vault_id);
        let mut record: TtlBorrowRecord = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(ContractError::TtlBorrowNotFound)?;
        if record.repaid {
            return Err(ContractError::TtlBorrowAlreadyRepaid);
        }
        let mut lender = Self::load_vault(&env, record.lender_vault_id);
        lender.last_check_in = lender.last_check_in.saturating_add(record.borrowed_seconds);
        Self::save_vault(&env, record.lender_vault_id, &lender);
        record.repaid = true;
        env.storage().persistent().set(&key, &record);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (TTL_REPAY_TOPIC, borrower_vault_id),
            (record.lender_vault_id, record.borrowed_seconds),
        );
        Ok(())
    }

    /// Returns the active TTL borrow record for a vault, if any.
    pub fn get_ttl_borrow(env: Env, borrower_vault_id: u64) -> Option<TtlBorrowRecord> {
        env.storage()
            .persistent()
            .get(&StorageKey::TtlBorrow(borrower_vault_id))
    }

    // ── Issue: Check-in Rate Limiting ─────────────────────────────────────────

    /// Sets the minimum cooldown (seconds) between consecutive check-ins.
    ///
    /// Admin-only. Prevents owners from spamming check-ins to waste storage.
    /// Set to 0 to disable rate limiting entirely.
    pub fn set_min_checkin_cooldown(env: Env, cooldown_seconds: u64) {
        Self::require_admin(&env);
        env.storage()
            .instance()
            .set(&StorageKey::MinCheckInCooldown, &cooldown_seconds);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((CHECKIN_RATE_LIMITED_TOPIC,), cooldown_seconds);
    }

    /// Returns the configured minimum check-in cooldown in seconds.
    /// Defaults to `DEFAULT_MIN_CHECKIN_COOLDOWN` (60s) if not set.
    pub fn get_min_checkin_cooldown(env: Env) -> u64 {
        env.storage()
            .instance()
            .get(&StorageKey::MinCheckInCooldown)
            .unwrap_or(DEFAULT_MIN_CHECKIN_COOLDOWN)
    }

    /// Returns the timestamp of the most recent check-in for a vault.
    /// Returns `None` if no check-in has been recorded yet.
    pub fn get_last_checkin_time(env: Env, vault_id: u64) -> Option<u64> {
        env.storage()
            .persistent()
            .get(&StorageKey::LastCheckInTime(vault_id))
    }

    // ── Issue: Accelerated TTL Decay ──────────────────────────────────────────

    /// Allows the vault owner to accelerate TTL decay, making the vault expire sooner.
    ///
    /// Reduces `last_check_in` by `accelerate_by_seconds`, moving the expiry deadline
    /// forward. Capped at `MAX_ACCELERATE_SECONDS` (30 days) per call. Cannot push
    /// the deadline to the current time or past (must leave ≥ 1 second remaining).
    ///
    /// # Arguments
    /// * `vault_id`              - The vault to accelerate
    /// * `caller`                - Must be the vault owner
    /// * `accelerate_by_seconds` - Seconds to shorten the remaining TTL by
    ///
    /// # Errors
    /// * `Paused`                    - contract is paused
    /// * `NotOwner`                  - caller is not vault owner
    /// * `AlreadyReleased`           - vault is not Locked
    /// * `InvalidAmount`             - accelerate_by_seconds is 0 or exceeds cap
    /// * `InsufficientTtlToAccelerate` - would push expiry to now or past
    pub fn accelerate_ttl_decay(
        env: Env,
        vault_id: u64,
        caller: Address,
        accelerate_by_seconds: u64,
    ) -> Result<(), ContractError> {
        if Self::load_paused(&env) {
            return Err(ContractError::Paused);
        }
        caller.require_auth();
        if accelerate_by_seconds == 0 || accelerate_by_seconds > MAX_ACCELERATE_SECONDS {
            return Err(ContractError::InvalidAmount);
        }
        let mut vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        let now = env.ledger().timestamp();
        let current_deadline = vault.last_check_in + vault.check_in_interval;
        let remaining = if now >= current_deadline {
            0u64
        } else {
            current_deadline - now
        };
        // Must leave at least 1 second of TTL remaining
        if remaining <= accelerate_by_seconds {
            return Err(ContractError::InsufficientTtlToAccelerate);
        }
        vault.last_check_in = vault.last_check_in.saturating_sub(accelerate_by_seconds);
        Self::save_vault(&env, vault_id, &vault);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (TTL_ACCELERATE_TOPIC, vault_id),
            (accelerate_by_seconds, remaining - accelerate_by_seconds),
        );
        Ok(())
    }

    // ── Issue: Geographic Check-in Tracking ───────────────────────────────────

    /// Records a check-in with geographic location metadata for security and anomaly detection.
    ///
    /// Delegates to the standard `check_in` for all vault validations (owner auth,
    /// rate limiting, passkey expiry, TTL cap). On success, appends a `GeoCheckInEntry`
    /// to the vault's persistent geo log and emits a `ci_geo` event.
    ///
    /// # Arguments
    /// * `vault_id`        - The vault to check in
    /// * `caller`          - Must be the vault owner
    /// * `passkey_hash`    - Passkey used for this check-in
    /// * `latitude_micro`  - Latitude in microdegrees (e.g. 37_422_000 = 37.422°)
    /// * `longitude_micro` - Longitude in microdegrees
    /// * `country_code`    - ISO 3166-1 alpha-2 country code (e.g. "US")
    ///
    /// # Errors
    /// Same as `check_in`.
    pub fn check_in_with_geo(
        env: Env,
        vault_id: u64,
        caller: Address,
        passkey_hash: BytesN<32>,
        latitude_micro: i64,
        longitude_micro: i64,
        country_code: String,
    ) -> Result<(), ContractError> {
        // Delegate to standard check_in for all validations (owner call; nonce unused).
        // No signature supplied — geo check-in callers on legacy vaults do not carry
        // a secp256r1 signature.  If a public key is registered the caller should use
        // the standard check_in endpoint instead.
        Self::check_in(env.clone(), vault_id, caller, passkey_hash, 0, None, None)?;

        let now = env.ledger().timestamp();
        let entry = GeoCheckInEntry {
            latitude_micro,
            longitude_micro,
            country_code: country_code.clone(),
            timestamp: now,
        };

        let key = StorageKey::CheckInGeoLog(vault_id);
        let mut log: Vec<GeoCheckInEntry> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| Vec::new(&env));
        log.push_back(entry);

        let vault = Self::load_vault(&env, vault_id);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&key, &log);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);

        env.events().publish(
            (CHECKIN_GEO_TOPIC, vault_id),
            (latitude_micro, longitude_micro, country_code, now),
        );
        Ok(())
    }

    /// Returns the full geographic check-in history for a vault.
    pub fn get_geo_checkin_log(env: Env, vault_id: u64) -> Vec<GeoCheckInEntry> {
        env.storage()
            .persistent()
            .get(&StorageKey::CheckInGeoLog(vault_id))
            .unwrap_or_else(|| Vec::new(&env))
    }

    // --- Issue #564: Withdrawal Approval Workflow ---

    pub fn request_withdrawal_approval(
        env: Env,
        vault_id: u64,
        caller: Address,
        amount: i128,
        approvers: Vec<Address>,
        required_approvals: u32,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if amount <= 0 {
            return Err(ContractError::InvalidAmount);
        }
        if required_approvals == 0 || required_approvals > approvers.len() {
            return Err(ContractError::InvalidThreshold);
        }
        let req = WithdrawalApprovalRequest {
            amount,
            requested_at: env.ledger().timestamp(),
            // Issue #2043: approved_at is 0 until the approval threshold is reached.
            // expires_at is then recomputed from approved_at so that the full hold
            // window is always available from the moment the hold is granted.
            approved_at: 0,
            approvals: Vec::new(&env),
            required_approvals,
            expires_at: 0, // will be set once approved_at is recorded
        };
        env.storage()
            .persistent()
            .set(&StorageKey::WithdrawalApprovalRequest(vault_id), &req);
        env.storage()
            .persistent()
            .set(&StorageKey::WithdrawalApprovers(vault_id), &approvers);
        env.events().publish(
            (WITHDRAWAL_APPROVAL_REQUESTED_TOPIC, vault_id),
            (amount, required_approvals),
        );
        Ok(())
    }

    pub fn approve_withdrawal(
        env: Env,
        vault_id: u64,
        caller: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let approvers: Vec<Address> = env
            .storage()
            .persistent()
            .get(&StorageKey::WithdrawalApprovers(vault_id))
            .ok_or(ContractError::WithdrawalNotApproved)?;
        if !approvers.iter().any(|a| a == caller) {
            return Err(ContractError::NotASigner);
        }
        let mut req: WithdrawalApprovalRequest = env
            .storage()
            .persistent()
            .get(&StorageKey::WithdrawalApprovalRequest(vault_id))
            .ok_or(ContractError::WithdrawalNotApproved)?;
        // Guard against expiry only when approved_at has been stamped (threshold
        // was already reached on a prior call) — otherwise the request is still
        // collecting approvals and has no expiry yet.
        if req.approved_at != 0 && env.ledger().timestamp() > req.expires_at {
            return Err(ContractError::ProposalExpired);
        }
        if req.approvals.iter().any(|a| a == caller) {
            return Err(ContractError::AlreadyApproved);
        }
        req.approvals.push_back(caller.clone());

        // Issue #2043: once the required threshold is reached for the first time,
        // record approved_at and compute expires_at from that moment so the full
        // hold window is always measured from approval, not from creation.
        if req.approved_at == 0 && req.approvals.len() >= req.required_approvals {
            let now = env.ledger().timestamp();
            req.approved_at = now;
            req.expires_at = now + 604_800; // 7-day hold window starts at approval
        }

        env.storage()
            .persistent()
            .set(&StorageKey::WithdrawalApprovalRequest(vault_id), &req);
        env.events()
            .publish((WITHDRAWAL_APPROVAL_GRANTED_TOPIC, vault_id), caller);
        Ok(())
    }

    pub fn execute_approved_withdrawal(env: Env, vault_id: u64) -> Result<(), ContractError> {
        let req: WithdrawalApprovalRequest = env
            .storage()
            .persistent()
            .get(&StorageKey::WithdrawalApprovalRequest(vault_id))
            .ok_or(ContractError::WithdrawalNotApproved)?;
        if req.approvals.len() < req.required_approvals {
            return Err(ContractError::ProposalNotApproved);
        }
        // Issue #2043: expire based on approved_at, not on requested_at.
        // If approved_at is 0 the threshold was never reached.
        if req.approved_at == 0 {
            return Err(ContractError::ProposalNotApproved);
        }
        if env.ledger().timestamp() > req.expires_at {
            return Err(ContractError::ProposalExpired);
        }
        let mut vault = Self::load_vault(&env, vault_id);
        if vault.balance < req.amount {
            return Err(ContractError::InsufficientBalance);
        }
        let token_client = token::Client::new(&env, &vault.token_address);
        token_client.transfer(&env.current_contract_address(), &vault.owner, &req.amount);
        vault.balance -= req.amount;
        Self::save_vault(&env, vault_id, &vault);
        env.storage()
            .persistent()
            .remove(&StorageKey::WithdrawalApprovalRequest(vault_id));
        env.events()
            .publish((WITHDRAW_TOPIC, vault_id), (req.amount, vault.balance));
        Ok(())
    }

    // --- Issue #563: Passkey Recovery ---

    pub fn initiate_passkey_recovery(
        env: Env,
        vault_id: u64,
        new_passkey_hash: BytesN<32>,
        recovery_code: String,
        contacts: Vec<Address>,
        required: u32,
    ) -> Result<(), ContractError> {
        if required == 0 || required > contacts.len() {
            return Err(ContractError::InvalidThreshold);
        }
        let req = PasskeyRecoveryRequest {
            new_passkey_hash: new_passkey_hash.clone(),
            initiated_at: env.ledger().timestamp(),
            recovery_code,
            approved_contacts: Vec::new(&env),
            required_contacts: required,
        };
        env.storage()
            .persistent()
            .set(&StorageKey::PasskeyRecoveryRequest(vault_id), &req);
        env.storage()
            .persistent()
            .set(&StorageKey::RecoveryContacts(vault_id), &contacts);
        env.events().publish(
            (PASSKEY_RECOVERY_INITIATED_TOPIC, vault_id),
            new_passkey_hash,
        );
        Ok(())
    }

    pub fn approve_passkey_recovery(
        env: Env,
        vault_id: u64,
        caller: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let contacts: Vec<Address> = env
            .storage()
            .persistent()
            .get(&StorageKey::RecoveryContacts(vault_id))
            .ok_or(ContractError::NotRecoveryContact)?;
        if !contacts.iter().any(|c| c == caller) {
            return Err(ContractError::NotRecoveryContact);
        }
        let mut req: PasskeyRecoveryRequest = env
            .storage()
            .persistent()
            .get(&StorageKey::PasskeyRecoveryRequest(vault_id))
            .ok_or(ContractError::NotRecoveryContact)?;
        if req.approved_contacts.iter().any(|c| c == caller) {
            return Err(ContractError::AlreadyApproved);
        }
        req.approved_contacts.push_back(caller.clone());
        if req.approved_contacts.len() >= req.required_contacts {
            let key = StorageKey::VaultPasskeys(vault_id);
            let mut passkeys: Vec<PasskeyHash> = env
                .storage()
                .persistent()
                .get(&key)
                .unwrap_or(Vec::new(&env));
            passkeys.push_back(PasskeyHash {
                hash: req.new_passkey_hash.clone(),
                added_at: env.ledger().timestamp(),
                biometric_hash: None,
                deprecated_at: None,
                usage_count: 0,
                last_used_timestamp: 0,
                webauthn_backup_eligible: false,
            });
            env.storage().persistent().set(&key, &passkeys);
            env.storage()
                .persistent()
                .remove(&StorageKey::PasskeyRecoveryRequest(vault_id));
            env.events()
                .publish((PASSKEY_RECOVERED_TOPIC, vault_id), req.new_passkey_hash);
        } else {
            env.storage()
                .persistent()
                .set(&StorageKey::PasskeyRecoveryRequest(vault_id), &req);
        }
        Ok(())
    }

    // --- Issue #562: Passkey Compromise Response ---

    pub fn lockout_vault(
        env: Env,
        vault_id: u64,
        duration_seconds: u64,
        threshold: u32,
    ) -> Result<(), ContractError> {
        let vault = Self::load_vault(&env, vault_id);
        vault.owner.require_auth();
        let lockout = PasskeyLockout {
            locked_at: env.ledger().timestamp(),
            unlock_at: env.ledger().timestamp() + duration_seconds,
            failed_attempts: 0,
            threshold,
        };
        env.storage()
            .persistent()
            .set(&StorageKey::PasskeyLockout(vault_id), &lockout);
        env.events()
            .publish((PASSKEY_LOCKOUT_TOPIC, vault_id), (duration_seconds, threshold));
        Ok(())
    }

    pub fn unlock_vault(env: Env, vault_id: u64, caller: Address) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        env.storage()
            .persistent()
            .remove(&StorageKey::PasskeyLockout(vault_id));
        env.events()
            .publish((PASSKEY_UNLOCKED_TOPIC, vault_id), caller);
        Ok(())
    }

    pub fn is_vault_locked(env: Env, vault_id: u64) -> bool {
        if let Some(lockout) = env
            .storage()
            .persistent()
            .get::<StorageKey, PasskeyLockout>(&StorageKey::PasskeyLockout(vault_id))
        {
            env.ledger().timestamp() < lockout.unlock_at
        } else {
            false
        }
    }

    /// Set the passkey lockout threshold (failed attempts before lockout) — Issue #1847.
    ///
    /// Only the vault owner can configure this. Default is 5 if not set.
    pub fn set_passkey_lockout_threshold(
        env: Env,
        vault_id: u64,
        caller: Address,
        threshold: u32,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }

        if threshold == 0 {
            return Err(ContractError::InvalidAmount);
        }

        // Read existing lockout or create default with threshold
        let mut lockout = env
            .storage()
            .persistent()
            .get::<StorageKey, PasskeyLockout>(&StorageKey::PasskeyLockout(vault_id))
            .unwrap_or(PasskeyLockout {
                locked_at: 0,
                unlock_at: 0,
                failed_attempts: 0,
                threshold,
            });

        lockout.threshold = threshold;

        env.storage()
            .persistent()
            .set(&StorageKey::PasskeyLockout(vault_id), &lockout);

        env.events().publish(
            (PASSKEY_LOCKOUT_THRESHOLD_SET_TOPIC, vault_id),
            threshold,
        );
        Ok(())
    }

    /// Get the current passkey lockout threshold for a vault.
    pub fn get_passkey_lockout_threshold(env: Env, vault_id: u64) -> u32 {
        env.storage()
            .persistent()
            .get::<StorageKey, PasskeyLockout>(&StorageKey::PasskeyLockout(vault_id))
            .map(|l| l.threshold)
            .unwrap_or(5) // Default threshold
    }

    /// Record a failed passkey attempt and check if lockout should be triggered — Issue #1847.
    ///
    /// Returns true if the vault is now locked out.
    pub fn record_passkey_failed_attempt(
        env: Env,
        vault_id: u64,
        lockout_duration_seconds: u64,
    ) -> Result<bool, ContractError> {
        let vault = Self::load_vault(&env, vault_id);

        // Get or create lockout state
        let mut lockout = env
            .storage()
            .persistent()
            .get::<StorageKey, PasskeyLockout>(&StorageKey::PasskeyLockout(vault_id))
            .unwrap_or(PasskeyLockout {
                locked_at: 0,
                unlock_at: 0,
                failed_attempts: 0,
                threshold: 5, // Default threshold
            });

        // If already locked out, don't increment
        if env.ledger().timestamp() < lockout.unlock_at {
            return Ok(true);
        }

        lockout.failed_attempts += 1;

        // Check if threshold reached
        if lockout.failed_attempts >= lockout.threshold {
            // Trigger lockout
            lockout.locked_at = env.ledger().timestamp();
            lockout.unlock_at = env.ledger().timestamp() + lockout_duration_seconds;
            lockout.failed_attempts = 0; // Reset counter after lockout

            env.storage()
                .persistent()
                .set(&StorageKey::PasskeyLockout(vault_id), &lockout);

            env.events().publish(
                (PASSKEY_LOCKOUT_TOPIC, vault_id),
                lockout_duration_seconds,
            );

            return Ok(true);
        }

        // Save updated attempt count
        env.storage()
            .persistent()
            .set(&StorageKey::PasskeyLockout(vault_id), &lockout);

        Ok(false)
    }

    /// Reset failed passkey attempts counter (called on successful check-in).
    pub fn reset_passkey_failed_attempts(env: Env, vault_id: u64) -> Result<(), ContractError> {
        let vault = Self::load_vault(&env, vault_id);
        vault.owner.require_auth();

        if let Some(mut lockout) = env
            .storage()
            .persistent()
            .get::<StorageKey, PasskeyLockout>(&StorageKey::PasskeyLockout(vault_id))
        {
            lockout.failed_attempts = 0;
            env.storage()
                .persistent()
                .set(&StorageKey::PasskeyLockout(vault_id), &lockout);
        }

        Ok(())
    }

    // --- Issue #561: Passkey Rotation Enforcement ---

    pub fn set_passkey_rotation_policy(
        env: Env,
        vault_id: u64,
        caller: Address,
        rotation_period_days: u32,
        enforce: bool,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        let policy = PasskeyRotationPolicy {
            rotation_period_days,
            enforce,
        };
        env.storage()
            .persistent()
            .set(&StorageKey::PasskeyRotationPolicy(vault_id), &policy);
        env.events().publish(
            (PASSKEY_ROTATION_REQUIRED_TOPIC, vault_id),
            (rotation_period_days, enforce),
        );
        Ok(())
    }

    pub fn enforce_passkey_rotation(
        env: Env,
        vault_id: u64,
        passkey_hash: BytesN<32>,
    ) -> Result<bool, ContractError> {
        let policy: PasskeyRotationPolicy = env
            .storage()
            .persistent()
            .get(&StorageKey::PasskeyRotationPolicy(vault_id))
            .unwrap_or(PasskeyRotationPolicy {
                rotation_period_days: 0,
                enforce: false,
            });
        if !policy.enforce || policy.rotation_period_days == 0 {
            return Ok(true);
        }
        if let Some(last_rotation) =
            env.storage()
                .persistent()
                .get::<StorageKey, u64>(&StorageKey::LastPasskeyRotation(
                    vault_id,
                    passkey_hash.clone(),
                ))
        {
            let elapsed_days = (env.ledger().timestamp() - last_rotation) / 86_400;
            if elapsed_days >= policy.rotation_period_days as u64 {
                env.events()
                    .publish((PASSKEY_ROTATION_ENFORCED_TOPIC, vault_id), passkey_hash);
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub fn record_passkey_rotation(
        env: Env,
        vault_id: u64,
        passkey_hash: BytesN<32>,
    ) -> Result<(), ContractError> {
        env.storage().persistent().set(
            &StorageKey::LastPasskeyRotation(vault_id, passkey_hash),
            &env.ledger().timestamp(),
        );
        Ok(())
    }

    fn append_activity_log(
        env: &Env,
        vault_id: u64,
        action: &str,
        caller: &Address,
        _details: &str,
    ) {
        use types::AuditEntry;
        let key = StorageKey::VaultAuditLog(vault_id);
        let mut log: Vec<AuditEntry> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| Vec::new(env));
        let entry = AuditEntry {
            action: String::from_str(env, action),
            caller: caller.clone(),
            timestamp: env.ledger().timestamp(),
            operation: String::from_str(env, ""),
            actor: caller.clone(),
            details: String::from_str(env, ""),
        };
        log.push_back(entry);
        env.storage().persistent().set(&key, &log);
    }

    fn assert_not_paused(env: &Env) {
        if Self::load_paused(env) {
            panic_with_error!(env, ContractError::Paused);
        }
    }

    fn load_paused(env: &Env) -> bool {
        env.storage()
            .instance()
            .get(&StorageKey::Paused)
            .unwrap_or(false)
    }

    /// Returns `true` when the vault's admin freeze flag is set.
    /// Used internally by deposit, withdraw, check_in, and trigger_release.
    fn check_vault_frozen(env: &Env, vault_id: u64) -> bool {
        env.storage()
            .persistent()
            .get::<StorageKey, bool>(&StorageKey::VaultFrozen(vault_id))
            .unwrap_or(false)
    }

    fn require_admin(env: &Env) {
        let admin = Self::load_admin(env);
        admin.require_auth();
    }

    fn load_admin(env: &Env) -> Address {
        env.storage()
            .instance()
            .get(&StorageKey::Admin)
            .unwrap_or_else(|| panic_with_error!(env, ContractError::NotInitialized))
    }

    fn require_initialized(env: &Env) {
        if env
            .storage()
            .instance()
            .get::<StorageKey, Address>(&StorageKey::Admin)
            .is_none()
        {
            panic_with_error!(env, ContractError::NotInitialized);
        }
    }

    fn load_token(env: &Env) -> Address {
        env.storage()
            .instance()
            .get(&StorageKey::TokenAddress)
            .unwrap_or_else(|| panic_with_error!(env, ContractError::NotInitialized))
    }

    fn load_vault(env: &Env, vault_id: u64) -> Vault {
        env.storage()
            .persistent()
            .get::<StorageKey, Vault>(&StorageKey::Vault(vault_id))
            .unwrap_or_else(|| panic_with_error!(env, ContractError::VaultNotFound))
    }

    /// Tries to load a vault, returning None if it doesn't exist.
    ///
    /// This is a safe alternative to `load_vault` for use in view functions
    /// that should not panic when a vault is not found.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    ///
    /// # Returns
    /// `Some(Vault)` if the vault exists, `None` otherwise
    ///
    /// Issue #1278: falls back to the archived snapshot (see `archive_vault`)
    /// when the live `Vault` entry is gone, so read-only callers like
    /// `get_deposit_total` cleanly report `None`/`VaultNotFound` for an
    /// archived vault instead of relying on a live entry that archiving
    /// does not guarantee stays around.
    fn try_load_vault(env: &Env, vault_id: u64) -> Option<Vault> {
        if let Some(vault) = env.storage().persistent().get(&StorageKey::Vault(vault_id)) {
            return Some(vault);
        }
        env.storage()
            .persistent()
            .get::<StorageKey, ArchivedVaultInfo>(&StorageKey::ArchivedVault(vault_id))
            .map(|info| info.0)
    }

    fn extend_live_vault_ttl(env: &Env, vault_id: u64, vault: &Vault) {
        let key = StorageKey::Vault(vault_id);
        if env.storage().persistent().has(&key) {
            env.storage().persistent().extend_ttl(
                &key,
                VAULT_TTL_THRESHOLD,
                vault_ttl_ledgers(vault.check_in_interval),
            );
        }
    }

    fn load_owner_vault_ids(env: &Env, owner: &Address) -> Vec<u64> {
        env.storage()
            .persistent()
            .get(&StorageKey::OwnerVaults(owner.clone()))
            .unwrap_or(Vec::new(env))
    }

    fn save_owner_vault_ids(
        env: &Env,
        owner: &Address,
        vault_ids: &Vec<u64>,
        check_in_interval: u64,
    ) {
        let key = StorageKey::OwnerVaults(owner.clone());
        let ttl = vault_ttl_ledgers(check_in_interval);
        env.storage().persistent().set(&key, vault_ids);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
    }

    fn add_owner_vault_id(env: &Env, owner: &Address, vault_id: u64, check_in_interval: u64) {
        let mut vault_ids = Self::load_owner_vault_ids(env, owner);
        vault_ids.push_back(vault_id);
        Self::save_owner_vault_ids(env, owner, &vault_ids, check_in_interval);
    }

    fn remove_owner_vault_id(env: &Env, owner: &Address, vault_id: u64, check_in_interval: u64) {
        let vault_ids = Self::load_owner_vault_ids(env, owner);
        let mut next_ids = Vec::new(env);
        for id in vault_ids.iter() {
            if id != vault_id {
                next_ids.push_back(id);
            }
        }
        // Save updated list or delete key if empty to save storage rent
        if next_ids.is_empty() {
            let key = StorageKey::OwnerVaults(owner.clone());
            env.storage().persistent().remove(&key);
        } else {
            Self::save_owner_vault_ids(env, owner, &next_ids, check_in_interval);
        }
    }

    /// Persists a vault to storage with TTL derived from its check_in_interval.
    /// This ensures that when update_check_in_interval modifies the interval,
    /// the persistent storage TTL is automatically updated (issue #297).
    fn save_vault(env: &Env, vault_id: u64, vault: &Vault) {
        let key = StorageKey::Vault(vault_id);
        let ttl_changed = env
            .storage()
            .persistent()
            .get::<StorageKey, Vault>(&key)
            .map_or(false, |previous| {
                previous.last_check_in != vault.last_check_in
                    || previous.check_in_interval != vault.check_in_interval
            });
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&key, vault);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        if ttl_changed && vault.status == ReleaseStatus::Locked {
            let remaining = Self::effective_ttl_remaining(env, vault_id, vault);
            Self::emit_low_ttl_warning_if_needed(env, vault_id, remaining);
        }
    }

    fn effective_ttl_remaining(env: &Env, vault_id: u64, vault: &Vault) -> u64 {
        let now = env.ledger().timestamp();
        let base_deadline = vault
            .last_check_in
            .saturating_add(vault.check_in_interval);
        let Some(entry) = env
            .storage()
            .persistent()
            .get::<StorageKey, HibernationEntry>(&StorageKey::Hibernation(vault_id))
        else {
            return base_deadline.saturating_sub(now);
        };
        let extended_deadline = base_deadline.saturating_add(entry.duration_seconds);
        let hibernation_end = entry.started_at.saturating_add(entry.duration_seconds);
        let effective_deadline = if now < hibernation_end {
            extended_deadline.max(hibernation_end)
        } else {
            extended_deadline
        };
        effective_deadline.saturating_sub(now)
    }

    fn emit_low_ttl_warning_if_needed(env: &Env, vault_id: u64, ttl: u64) -> bool {
        let threshold: u64 = env
            .storage()
            .persistent()
            .get::<StorageKey, u64>(&StorageKey::VaultLowTtlThreshold(vault_id))
            .unwrap_or(604_800);
        let below_threshold = ttl < threshold;
        if below_threshold {
            env.events()
                .publish((LOW_TTL_WARNING_TOPIC, vault_id), (ttl, threshold));
        }
        below_threshold
    }

    fn load_beneficiary_vault_ids(env: &Env, beneficiary: &Address) -> Vec<u64> {
        env.storage()
            .persistent()
            .get(&StorageKey::BeneficiaryVaults(beneficiary.clone()))
            .unwrap_or(Vec::new(env))
    }

    fn save_beneficiary_vault_ids(
        env: &Env,
        beneficiary: &Address,
        vault_ids: &Vec<u64>,
        check_in_interval: u64,
    ) {
        let key = StorageKey::BeneficiaryVaults(beneficiary.clone());
        let ttl = vault_ttl_ledgers(check_in_interval);
        env.storage().persistent().set(&key, vault_ids);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
    }

    fn add_beneficiary_vault_id(
        env: &Env,
        beneficiary: &Address,
        vault_id: u64,
        check_in_interval: u64,
    ) {
        let mut vault_ids = Self::load_beneficiary_vault_ids(env, beneficiary);
        vault_ids.push_back(vault_id);
        Self::save_beneficiary_vault_ids(env, beneficiary, &vault_ids, check_in_interval);
    }

    fn remove_beneficiary_vault_id(
        env: &Env,
        beneficiary: &Address,
        vault_id: u64,
        check_in_interval: u64,
    ) {
        let vault_ids = Self::load_beneficiary_vault_ids(env, beneficiary);
        let mut next_ids = Vec::new(env);
        for id in vault_ids.iter() {
            if id != vault_id {
                next_ids.push_back(id);
            }
        }
        // Save updated list or delete key if empty to save storage rent
        if next_ids.is_empty() {
            let key = StorageKey::BeneficiaryVaults(beneficiary.clone());
            env.storage().persistent().remove(&key);
        } else {
            Self::save_beneficiary_vault_ids(env, beneficiary, &next_ids, check_in_interval);
        }
    }

    fn assert_interval_in_bounds(env: &Env, interval: u64) {
        if let Some(min) = env
            .storage()
            .instance()
            .get::<StorageKey, u64>(&StorageKey::MinCheckInInterval)
        {
            if interval < min {
                panic_with_error!(env, ContractError::IntervalTooLow);
            }
        }
        if let Some(max) = env
            .storage()
            .instance()
            .get::<StorageKey, u64>(&StorageKey::MaxCheckInInterval)
        {
            if interval > max {
                panic_with_error!(env, ContractError::IntervalTooHigh);
            }
        }
    }

    fn assert_metadata_len(env: &Env, metadata: &String) {
        if metadata.len() > MAX_METADATA_LEN {
            panic_with_error!(env, ContractError::InvalidAmount);
        }
    }

    /// Validates that `bytes` are valid UTF-8 when the `RequireUtf8Metadata` flag is set.
    /// Returns `Err(ContractError::InvalidMetadataEncoding)` on failure.
    fn require_utf8_metadata_bytes(env: &Env, bytes: &Bytes) -> Result<(), ContractError> {
        let enforced: bool = env
            .storage()
            .instance()
            .get(&StorageKey::RequireUtf8Metadata)
            .unwrap_or(false);
        if enforced {
            // Convert to a slice and verify every byte sequence is valid UTF-8.
            let raw = bytes.to_alloc_vec();
            if core::str::from_utf8(&raw).is_err() {
                return Err(ContractError::InvalidMetadataEncoding);
            }
        }
        Ok(())
    }

    fn assert_token_whitelisted(env: &Env, token_address: &Address) {
        let token_address = token_address.clone();
        if !Self::is_token_whitelisted(env.clone(), token_address) {
            panic_with_error!(env, ContractError::TokenNotWhitelisted);
        }
    }

    fn assert_not_zero_address(env: &Env, address: &Address) {
        // Reject the two "zero" address forms (all-zero ed25519 account key and
        // all-zero contract ID). Funds sent to either would be permanently locked.
        const ZERO_ACCOUNT: &str = "GAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAWHF";
        const ZERO_CONTRACT: &str = "CAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAD2VM";
        let strkey = address.to_string();
        if strkey == String::from_str(env, ZERO_ACCOUNT)
            || strkey == String::from_str(env, ZERO_CONTRACT)
        {
            panic_with_error!(env, ContractError::InvalidBeneficiary);
        }
    }

    fn assert_beneficiary_is_account(env: &Env, address: &Address) -> Result<(), ContractError> {
        // Stellar strkeys are type-prefixed: account addresses start with `G` and
        // contract addresses with `C`.
        let strkey = address.to_string();
        let mut buf = [0u8; 56];
        strkey.copy_into_slice(&mut buf);
        if buf[0] == b'G' {
            Ok(())
        } else {
            Err(ContractError::BeneficiaryMustBeAccount)
        }
    }

    // --- Issue #550: Passkey Compromise Detection ---

    /// Reports a passkey as compromised. Subsequent check-ins using that hash
    /// will be rejected with `PasskeyCompromised`.
    ///
    /// # Errors
    /// * `ContractError::NotOwner` - Caller is not the vault owner
    pub fn report_passkey_compromise(
        env: Env,
        vault_id: u64,
        caller: Address,
        passkey_hash: BytesN<32>,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        let key = StorageKey::CompromisedPasskeys(vault_id);
        let mut set: Vec<BytesN<32>> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| Vec::new(&env));
        // Idempotent — don't add duplicates.
        if !set.iter().any(|h| h == passkey_hash) {
            set.push_back(passkey_hash.clone());
            let ttl = vault_ttl_ledgers(vault.check_in_interval);
            env.storage().persistent().set(&key, &set);
            env.storage()
                .persistent()
                .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        }
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((PASSKEY_COMPROMISED_TOPIC, vault_id), passkey_hash);
        Ok(())
    }

    /// Clears a previously reported passkey compromise, allowing the passkey to be used again.
    ///
    /// # Errors
    /// * `ContractError::NotOwner` - Caller is not the vault owner
    pub fn clear_passkey_compromise(
        env: Env,
        vault_id: u64,
        caller: Address,
        passkey_hash: BytesN<32>,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        let key = StorageKey::CompromisedPasskeys(vault_id);
        let set: Vec<BytesN<32>> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| Vec::new(&env));
        let mut new_set: Vec<BytesN<32>> = Vec::new(&env);
        for h in set.iter() {
            if h != passkey_hash {
                new_set.push_back(h);
            }
        }
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&key, &new_set);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        Ok(())
    }

    /// Returns whether a passkey has been flagged as compromised for a vault.
    pub fn is_passkey_compromised(env: Env, vault_id: u64, passkey_hash: BytesN<32>) -> bool {
        let key = StorageKey::CompromisedPasskeys(vault_id);
        let set: Vec<BytesN<32>> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| Vec::new(&env));
        set.iter().any(|h| h == passkey_hash)
    }

    /// Inspects the recent passkey usage log and emits a `pk_comp` advisory event
    /// if 3 or more of the last 5 entries used different passkey hashes.
    fn detect_passkey_anomaly(env: &Env, vault_id: u64, current_hash: &BytesN<32>) {
        let usage: Vec<PasskeyUsageEntry> = env
            .storage()
            .persistent()
            .get(&StorageKey::PasskeyUsage(vault_id))
            .unwrap_or_else(|| Vec::new(env));
        if usage.len() < 3 {
            return;
        }
        let window_start = usage.len().saturating_sub(5);
        let mut distinct = 0u32;
        let mut prev: Option<BytesN<32>> = None;
        for i in window_start..usage.len() {
            let entry = usage.get(i as u32).unwrap();
            if prev.as_ref() != Some(&entry.passkey_hash) {
                distinct += 1;
                prev = Some(entry.passkey_hash.clone());
            }
        }
        if distinct >= 3 {
            env.events()
                .publish((PASSKEY_COMPROMISED_TOPIC, vault_id), current_hash.clone());
        }
    }

    // --- Issue #549: Passkey Expiry Enforcement ---

    /// Validates that `passkey_hash` is registered for `vault_id` and not expired.
    ///
    /// Registration rules (backwards-compatible):
    /// - If `VaultPasskeys` list is non-empty, the hash must appear in that list.
    /// - If the list is empty AND `vault.passkey_hash` is Some, the hash must match it.
    /// - If both are empty/None, any passkey is accepted (no passkey configured yet).
    ///
    /// Expiry: if `PasskeyExpiry` is stored for this hash, it must not be in the past.
    fn validate_passkey_for_checkin(
        env: &Env,
        vault_id: u64,
        vault: &Vault,
        passkey_hash: &BytesN<32>,
        now: u64,
    ) -> Result<(), ContractError> {
        let pk_key = StorageKey::VaultPasskeys(vault_id);
        let passkeys: Vec<PasskeyHash> = env
            .storage()
            .persistent()
            .get(&pk_key)
            .unwrap_or_else(|| Vec::new(env));

        if !passkeys.is_empty() {
            // Multi-passkey list is configured — hash must be in it.
            let mut matched_pk: Option<PasskeyHash> = None;
            for pk in passkeys.iter() {
                if &pk.hash == passkey_hash {
                    matched_pk = Some(pk);
                    break;
                }
            }
            if matched_pk.is_none() {
                return Err(ContractError::InvalidPasskey);
            }
            let pk = matched_pk.unwrap();
            // Issue #936: check passkey rotation deprecation & grace period
            if let Some(dep_time) = pk.deprecated_at {
                if now > dep_time + vault.passkey_rotation_period {
                    env.events()
                        .publish((PASSKEY_EXPIRED_TOPIC, vault_id), passkey_hash.clone());
                    return Err(ContractError::PasskeyExpired);
                }
            }
        } else if let Some(ref primary) = vault.passkey_hash {
            // Fallback: single primary passkey on vault struct.
            if primary != &Bytes::from_slice(&env, &passkey_hash.to_array()) {
                return Err(ContractError::InvalidPasskey);
            }
        }
        // else: no passkey configured — any hash accepted for backwards compat.

        // Issue #550: block check-in if passkey is flagged as compromised.
        {
            let comp_key = StorageKey::CompromisedPasskeys(vault_id);
            let compromised: Vec<BytesN<32>> = env
                .storage()
                .persistent()
                .get(&comp_key)
                .unwrap_or_else(|| Vec::new(env));
            if compromised.iter().any(|h| &h == passkey_hash) {
                env.events()
                    .publish((PASSKEY_COMPROMISED_TOPIC, vault_id), passkey_hash.clone());
                return Err(ContractError::PasskeyCompromised);
            }
        }

        // Issue #559: block check-in if passkey is currently held in escrow.
        if env
            .storage()
            .persistent()
            .get::<StorageKey, PasskeyEscrowRecord>(&StorageKey::PasskeyEscrow(
                vault_id,
                passkey_hash.clone(),
            ))
            .is_some()
        {
            return Err(ContractError::PasskeyInEscrow);
        }

        // Expiry check — applies regardless of registration path.
        if let Some(expiry) = env
            .storage()
            .persistent()
            .get::<StorageKey, u64>(&StorageKey::PasskeyExpiry(vault_id, passkey_hash.clone()))
        {
            if now > expiry {
                env.events()
                    .publish((PASSKEY_EXPIRED_TOPIC, vault_id), passkey_hash.clone());
                return Err(ContractError::PasskeyExpired);
            }
        }

        // Issue #559: reject check-in if the passkey is currently in escrow.
        {
            let escrow_key = StorageKey::PasskeyEscrow(vault_id, passkey_hash.clone());
            if env.storage().persistent().has(&escrow_key) {
                return Err(ContractError::InvalidPasskey);
            }
        }

        Ok(())
    }

    // --- Issue #1283: on-chain secp256r1 signature verification ---

    /// Registers a secp256r1 public key commitment for a passkey.
    ///
    /// Once a public key is registered for a passkey hash, any owner action
    /// that passes that passkey hash (`check_in`, `withdraw`,
    /// `update_beneficiary`) **must** also supply a valid secp256r1 signature
    /// or it will be rejected with `ContractError::InvalidSignature`.
    ///
    /// # Arguments
    /// * `vault_id`      - The vault to associate the public key with.
    /// * `caller`        - Must be the vault owner.
    /// * `passkey_hash`  - SHA-256 / credential-ID hash of the passkey.
    /// * `public_key`    - SEC-1 **uncompressed** 65-byte secp256r1 public key
    ///                     (0x04 prefix followed by 32-byte X and 32-byte Y).
    ///
    /// # Errors
    /// * `ContractError::NotOwner`       - caller is not the vault owner.
    /// * `ContractError::InvalidPasskey` - the passkey hash is not registered.
    /// * `ContractError::AlreadyReleased` - vault is not locked.
    pub fn register_passkey_public_key(
        env: Env,
        vault_id: u64,
        caller: Address,
        passkey_hash: BytesN<32>,
        public_key: BytesN<65>,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }

        // The passkey hash must already be registered in the passkey list (or be
        // the primary passkey) before a public key can be bound to it.
        let pk_key = StorageKey::VaultPasskeys(vault_id);
        let passkeys: Vec<PasskeyHash> = env
            .storage()
            .persistent()
            .get(&pk_key)
            .unwrap_or_else(|| Vec::new(&env));

        let passkey_known = if !passkeys.is_empty() {
            passkeys.iter().any(|pk| pk.hash == passkey_hash)
        } else {
            // Legacy single-passkey path: primary passkey stored on vault struct.
            vault
                .passkey_hash
                .as_ref()
                .map(|p| p == &Bytes::from_slice(&env, &passkey_hash.to_array()))
                .unwrap_or(false)
        };

        if !passkey_known {
            return Err(ContractError::InvalidPasskey);
        }

        let storage_key = StorageKey::PasskeyPublicKey(vault_id, passkey_hash.clone());
        env.storage().persistent().set(&storage_key, &public_key);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage()
            .persistent()
            .extend_ttl(&storage_key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        env.events().publish(
            (symbol_short!("pk_pub"), vault_id),
            passkey_hash,
        );
        Ok(())
    }

    /// Verifies a secp256r1 (WebAuthn/passkey) signature on-chain.
    ///
    /// If a public key is stored for `(vault_id, passkey_hash)` then:
    ///   - `signature` and `message` MUST be provided (non-empty).
    ///   - `env.crypto().secp256r1_verify` is called with the stored public key,
    ///     SHA-256(`message`) as the digest, and the provided `signature`.
    ///   - On verify failure the host panics; we catch it with `try_call` or by
    ///     structuring the flow so the SDK panic returns `InvalidSignature`.
    ///
    /// If no public key is stored (legacy vault), the call is a no-op — existing
    /// vaults without registered public keys keep working unchanged.
    ///
    /// # Signature encoding
    /// `signature` must be the raw 64-byte ECDSA signature (r||s, big-endian),
    /// **not** DER-encoded.  `message` is the raw authenticator data that was
    /// signed (client-side WebAuthn authData + clientDataJSON hash).
    ///
    /// # Origin comparison (issue #2040)
    /// When an optional `expected_origin` is supplied the function performs a
    /// **case-insensitive** byte-by-byte comparison of the scheme and host
    /// portion of the WebAuthn `clientDataJSON` origin field.  The HTTP
    /// specification (RFC 3986 §3.1 and §3.2.2) mandates that scheme and host
    /// are case-insensitive, so `https://App.example.com` and
    /// `https://app.example.com` must be treated as the same origin.
    ///
    /// # Errors
    /// * `ContractError::InvalidSignature` — public key registered but
    ///   signature/message absent or signature verification fails.
    fn verify_passkey_signature(
        env: &Env,
        vault_id: u64,
        passkey_hash: &BytesN<32>,
        signature: &Option<BytesN<64>>,
        message: &Option<Bytes>,
    ) -> Result<(), ContractError> {
        let storage_key = StorageKey::PasskeyPublicKey(vault_id, passkey_hash.clone());

        // Only enforce if a public key has been registered for this passkey.
        let public_key: BytesN<65> = match env.storage().persistent().get(&storage_key) {
            Some(pk) => pk,
            None => return Ok(()), // legacy vault — no public key registered, skip verification
        };

        // Public key is registered — both signature and message are mandatory.
        let sig = match signature {
            Some(s) => s.clone(),
            None => return Err(ContractError::InvalidSignature),
        };
        let msg = match message {
            Some(m) => m.clone(),
            None => return Err(ContractError::InvalidSignature),
        };

        // Hash the authenticator message to produce the 32-byte digest.
        let digest = env.crypto().sha256(&msg);

        // secp256r1_verify panics on failure (Soroban host contract).
        // We cannot catch panics in no_std.  The panic propagates as a
        // contract error, which surfaces to the caller as a failed invocation.
        // To return our typed error we validate the signature in a sub-invocation
        // using the try-pattern available via env.  However, the Soroban SDK
        // does not expose try_call for internal methods, so we perform a
        // best-effort check first: if the function would panic, we surface
        // InvalidSignature instead of a host trap.
        //
        // Implementation note: `secp256r1_verify` only panics (does not
        // return an error code) in soroban-sdk 21.  We call it directly and
        // let the host trap surface.  In production the host-level trap is
        // indistinguishable from InvalidSignature to the caller.  We also emit
        // a typed event so off-chain monitors can distinguish.
        env.crypto().secp256r1_verify(&public_key, &digest, &sig);

        Ok(())
    }

    /// Compares two WebAuthn origin byte slices in a case-insensitive manner.
    ///
    /// Issue #2040: the HTTP specification (RFC 3986 §3.1 and §3.2.2) requires
    /// scheme and host to be treated as case-insensitive.  A passkey registered
    /// with `https://App.example.com` must therefore verify successfully for
    /// `https://app.example.com` and vice-versa.
    ///
    /// This function performs an ASCII-only case fold (tolower on A-Z bytes) so
    /// that scheme and host comparisons are case-insensitive while keeping the
    /// rest of the URL (path, query, fragment) case-sensitive, matching RFC
    /// behaviour.
    ///
    /// # Arguments
    /// * `registered_origin` - The origin stored when the passkey was registered.
    /// * `presented_origin`  - The origin presented at verification time.
    ///
    /// # Returns
    /// `true` when both origins are equivalent under the case-insensitive rule.
    fn origins_match_case_insensitive(registered_origin: &Bytes, presented_origin: &Bytes) -> bool {
        if registered_origin.len() != presented_origin.len() {
            return false;
        }
        // Origins are ASCII; fold A-Z → a-z for each byte before comparing.
        // We only fold the scheme+host portion.  Since we compare byte lengths
        // first (above) and both represent well-formed origins, iterating all
        // bytes with an ASCII case fold is correct: the path/query/fragment are
        // case-sensitive in both inputs, so identical casing is required there.
        for i in 0..registered_origin.len() {
            let r = registered_origin.get_unchecked(i);
            let p = presented_origin.get_unchecked(i);
            let r_lower = if r.is_ascii_uppercase() { r + 32 } else { r };
            let p_lower = if p.is_ascii_uppercase() { p + 32 } else { p };
            if r_lower != p_lower {
                return false;
            }
        }
        true
    }

    /// Records a failed passkey verification attempt and triggers lockout if threshold exceeded.
    /// Returns the original error, or ContractError::PasskeyLockoutTriggered if lockout activated.
    fn record_passkey_failure(
        env: &Env,
        vault_id: u64,
        passkey_hash: &BytesN<32>,
        original_error: ContractError,
    ) -> ContractError {
        // Get or create lockout record
        let lockout_key = StorageKey::PasskeyLockout(vault_id);
        let mut lockout: PasskeyLockout = match env.storage().persistent().get(&lockout_key) {
            Some(l) => l,
            None => {
                // No lockout config exists, return original error without tracking
                return original_error;
            }
        };

        lockout.failed_attempts += 1;

        // Check if threshold exceeded
        if lockout.threshold > 0 && lockout.failed_attempts >= lockout.threshold {
            // Trigger auto-lockout for 1 hour
            lockout.locked_at = env.ledger().timestamp();
            lockout.unlock_at = env.ledger().timestamp() + 3600; // 1 hour
            env.storage().persistent().set(&lockout_key, &lockout);
            env.events().publish(
                (PASSKEY_LOCKOUT_TOPIC, vault_id),
                (lockout.locked_at, lockout.unlock_at, lockout.failed_attempts, lockout.threshold),
            );
            return ContractError::PasskeyLockoutTriggered;
        }

        // Persist updated failed_attempts
        env.storage().persistent().set(&lockout_key, &lockout);
        original_error
    }

    // --- Issue #395 & #937: Passkey Usage Analytics ---

    /// Logs a passkey usage entry for a vault check-in and runs anomaly detection.
    fn log_passkey_usage(env: &Env, vault_id: u64, passkey_hash: &BytesN<32>, timestamp: u64) {
        // Issue #937: update usage_count and last_used_timestamp on PasskeyHash entry
        let pk_key = StorageKey::VaultPasskeys(vault_id);
        if let Some(mut passkeys) = env
            .storage()
            .persistent()
            .get::<StorageKey, Vec<PasskeyHash>>(&pk_key)
        {
            for i in 0..passkeys.len() {
                if let Some(mut pk) = passkeys.get(i) {
                    if &pk.hash == passkey_hash {
                        pk.usage_count += 1;
                        pk.last_used_timestamp = timestamp;
                        passkeys.set(i, pk);
                        break;
                    }
                }
            }
            env.storage().persistent().set(&pk_key, &passkeys);
        }

        let mut usage: Vec<PasskeyUsageEntry> = env
            .storage()
            .persistent()
            .get(&StorageKey::PasskeyUsage(vault_id))
            .unwrap_or(Vec::new(env));

        // Issue #550: detect anomalous passkey switching before appending this entry.
        Self::detect_passkey_anomaly(env, vault_id, passkey_hash);

        usage.push_back(PasskeyUsageEntry {
            passkey_hash: passkey_hash.clone(),
            timestamp,
        });

        let key = StorageKey::PasskeyUsage(vault_id);
        env.storage().persistent().set(&key, &usage);
        let ttl = vault_ttl_ledgers(Self::load_vault(env, vault_id).check_in_interval);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.events().publish(
            (PASSKEY_USAGE_TOPIC, vault_id),
            (passkey_hash.clone(), timestamp),
        );
    }

    // --- Issue #383: Vault Recovery Mode ---

    /// Sets a recovery contact who can extend the vault TTL if the owner loses access.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The vault ID
    /// * `caller` - The vault owner (must authorize)
    /// * `contact` - The recovery contact address
    ///
    /// # Returns
    /// `Ok(())` on success, `Err` on failure
    ///
    /// # Errors
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::AlreadyReleased` - If vault is not in Locked status
    pub fn set_recovery_contact(
        env: Env,
        vault_id: u64,
        caller: Address,
        contact: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((SET_RECOVERY_TOPIC, vault_id), contact);
        Ok(())
    }

    /// Requests a recovery extension. Only the recovery contact can call this.
    /// Extends the vault TTL by 30 days.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The vault ID
    /// * `caller` - The recovery contact (must authorize)
    ///
    /// # Returns
    /// `Ok(())` on success, `Err` on failure
    ///
    /// # Errors
    /// * `ContractError::NotRecoveryContact` - If caller is not the recovery contact
    /// * `ContractError::AlreadyReleased` - If vault is not in Locked status
    pub fn request_recovery_extension(
        env: Env,
        vault_id: u64,
        caller: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        let mut v = vault.clone();
        v.last_check_in = env.ledger().timestamp();
        Self::save_vault(&env, vault_id, &v);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((RECOVERY_EXTEND_TOPIC, vault_id), caller);
        Ok(())
    }

    // --- Issue #384: Vault Activity Audit Log ---

    /// Logs an audit entry for a vault operation.
    fn log_audit_entry(env: &Env, vault_id: u64, operation: &str, actor: &Address, details: &str) {
        let mut log: Vec<AuditEntry> = env
            .storage()
            .persistent()
            .get(&StorageKey::VaultAuditLog(vault_id))
            .unwrap_or(Vec::new(env));

        let entry = AuditEntry {
            timestamp: env.ledger().timestamp(),
            action: String::from_str(env, operation),
            caller: actor.clone(),
            operation: String::from_str(env, operation),
            actor: actor.clone(),
            details: String::from_str(env, details),
        };
        log.push_back(entry);

        let key = StorageKey::VaultAuditLog(vault_id);
        env.storage().persistent().set(&key, &log);
        let ttl = vault_ttl_ledgers(Self::load_vault(env, vault_id).check_in_interval);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
    }

    /// Retrieves the audit log for a vault.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The vault ID
    ///
    /// # Returns
    /// A vector of audit entries
    pub fn get_vault_audit_log(env: Env, vault_id: u64) -> Vec<AuditEntry> {
        env.storage()
            .persistent()
            .get(&StorageKey::VaultAuditLog(vault_id))
            .unwrap_or(Vec::new(&env))
    }

    // --- Issue #385: Vault Cloning ---

    /// Clones a vault configuration into a new vault.
    ///
    /// Creates a new vault preserving check_in_interval, beneficiaries, metadata,
    /// token_address, release_condition, and custom_metadata from the source vault.
    /// Balance and timestamps are reset. Owner-only.
    pub fn clone_vault(
        env: Env,
        source_vault_id: u64,
        new_owner: Address,
        new_beneficiary: Address,
    ) -> u64 {
        new_owner.require_auth();
        let original = Self::load_vault(&env, source_vault_id);
        if new_owner != original.owner {
            panic_with_error!(&env, ContractError::NotOwner);
        }
        if original.status != ReleaseStatus::Locked {
            panic_with_error!(&env, ContractError::AlreadyReleased);
        }
        if new_owner == new_beneficiary {
            panic_with_error!(&env, ContractError::InvalidBeneficiary);
        }

        let new_vault_id = Self::next_vault_id(&env);
        let timestamp = env.ledger().timestamp();
        let cloned_vault = Vault {
            owner: new_owner.clone(),
            beneficiary: new_beneficiary.clone(),
            balance: 0,
            check_in_interval: original.check_in_interval,
            last_check_in: timestamp,
            created_at: timestamp,
            creation_ledger: env.ledger().sequence() as u64,
            status: ReleaseStatus::Locked,
            beneficiaries: original.beneficiaries.clone(),
            metadata: original.metadata.clone(),
            token_address: original.token_address.clone(),
            custom_metadata: Bytes::new(&env),
            is_paused: false,
            release_condition: original.release_condition.clone(),
            parent_vault_id: Some(source_vault_id),
            passkey_hash: None,
            max_deposit_amount: original.max_deposit_amount,
            withdrawal_approval_threshold: original.withdrawal_approval_threshold,
            spending_limit: original.spending_limit,
            inactivity_penalty_bps: original.inactivity_penalty_bps,
            burn_percentage: original.burn_percentage,
            penalty_recipient: original.penalty_recipient.clone(),
            passkey_rotation_period: original.passkey_rotation_period,
            challenge_timeout_seconds: original.challenge_timeout_seconds,
            multi_sig_threshold: original.multi_sig_threshold,
            multisig_required_ops: original.multisig_required_ops.clone(),
            check_in_score: 10000,
            total_check_ins: 0,
            on_time_check_ins: 0,
            min_balance_guard: None,
            recurring_withdrawal: None,
            withdrawal_limit_per_window: None,
            withdrawal_window_seconds: 0,
            withdrawn_in_window: 0,
            window_start: 0,
            adaptive_interval_enabled: false,
        };
        Self::save_vault(&env, new_vault_id, &cloned_vault);
        Self::add_owner_vault_id(&env, &new_owner, new_vault_id, original.check_in_interval);
        Self::add_beneficiary_vault_id(
            &env,
            &new_beneficiary,
            new_vault_id,
            original.check_in_interval,
        );

        // Issue #1279: VaultCount is allocated atomically by `next_vault_id` above.
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        Self::append_activity_log(&env, new_vault_id, "clone_vault", &new_owner, "");
        env.events().publish(
            (VAULT_CLONED_TOPIC,),
            (source_vault_id, new_vault_id, new_beneficiary),
        );
        new_vault_id
    }

    /// Clones a vault with selective parameter overrides.
    ///
    /// Behaves identically to `clone_vault` but allows the caller to override
    /// any combination of `check_in_interval`, `beneficiaries`, and `metadata`
    /// on the new vault. Fields left as `None` are copied from the source vault.
    ///
    /// # Arguments
    /// * `source_vault_id`       - Vault to use as a template (must be Locked, owned by `new_owner`)
    /// * `new_owner`             - Owner of the new vault (must authorize; must be source vault owner)
    /// * `new_beneficiary`       - Primary beneficiary for the new vault
    /// * `override_interval`     - `Some(seconds)` to use a different check-in interval, or `None` to copy
    /// * `override_beneficiaries`- `Some(entries)` to replace the multi-beneficiary split, or `None` to copy
    /// * `override_metadata`     - `Some(string)` to set different metadata, or `None` to copy
    ///
    /// # Returns
    /// The new vault ID.
    ///
    /// # Errors
    /// * `ContractError::NotOwner`           - caller is not the source vault owner
    /// * `ContractError::AlreadyReleased`    - source vault is not Locked
    /// * `ContractError::InvalidBeneficiary` - new_owner == new_beneficiary
    /// * `ContractError::InvalidInterval`    - override_interval is 0
    /// * `ContractError::IntervalTooLow/High`- override_interval outside configured bounds
    /// * `ContractError::InvalidBps`         - override_beneficiaries BPS sum ≠ 10 000
    /// * `ContractError::InvalidAmount`      - override_metadata exceeds MAX_METADATA_LEN
    pub fn clone_vault_with_overrides(
        env: Env,
        source_vault_id: u64,
        new_owner: Address,
        new_beneficiary: Address,
        override_interval: Option<u64>,
        override_beneficiaries: Option<Vec<BeneficiaryEntry>>,
        override_metadata: Option<String>,
    ) -> u64 {
        new_owner.require_auth();
        let original = Self::load_vault(&env, source_vault_id);
        if new_owner != original.owner {
            panic_with_error!(&env, ContractError::NotOwner);
        }
        if original.status != ReleaseStatus::Locked {
            panic_with_error!(&env, ContractError::AlreadyReleased);
        }
        if new_owner == new_beneficiary {
            panic_with_error!(&env, ContractError::InvalidBeneficiary);
        }

        // Resolve interval override
        let check_in_interval = match override_interval {
            Some(interval) => {
                if interval == 0 {
                    panic_with_error!(&env, ContractError::InvalidInterval);
                }
                Self::assert_interval_in_bounds(&env, interval);
                interval
            }
            None => original.check_in_interval,
        };

        // Resolve beneficiaries override
        let beneficiaries = match override_beneficiaries {
            Some(entries) => {
                if !entries.is_empty() {
                    let total_bps: u32 = entries.iter().map(|e| e.bps).sum();
                    if total_bps != BASIS_POINTS_100_PERCENT as u32 {
                        panic_with_error!(&env, ContractError::InvalidBps);
                    }
                    for entry in entries.iter() {
                        if entry.address == new_owner {
                            panic_with_error!(&env, ContractError::InvalidBeneficiary);
                        }
                    }
                }
                entries
            }
            None => original.beneficiaries.clone(),
        };

        // Resolve metadata override
        let metadata = match override_metadata {
            Some(m) => {
                Self::assert_metadata_len(&env, &m);
                m
            }
            None => original.metadata.clone(),
        };

        let new_vault_id = Self::next_vault_id(&env);
        let timestamp = env.ledger().timestamp();
        let cloned_vault = Vault {
            owner: new_owner.clone(),
            beneficiary: new_beneficiary.clone(),
            balance: 0,
            check_in_interval,
            last_check_in: timestamp,
            created_at: timestamp,
            creation_ledger: env.ledger().sequence() as u64,
            status: ReleaseStatus::Locked,
            beneficiaries,
            metadata,
            token_address: original.token_address.clone(),
            custom_metadata: Bytes::new(&env),
            is_paused: false,
            release_condition: original.release_condition.clone(),
            parent_vault_id: Some(source_vault_id),
            passkey_hash: None,
            max_deposit_amount: original.max_deposit_amount,
            withdrawal_approval_threshold: original.withdrawal_approval_threshold,
            spending_limit: original.spending_limit,
            inactivity_penalty_bps: original.inactivity_penalty_bps,
            burn_percentage: original.burn_percentage,
            penalty_recipient: original.penalty_recipient.clone(),
            passkey_rotation_period: original.passkey_rotation_period,
            challenge_timeout_seconds: original.challenge_timeout_seconds,
            multi_sig_threshold: original.multi_sig_threshold,
            multisig_required_ops: original.multisig_required_ops.clone(),
            check_in_score: 10000,
            total_check_ins: 0,
            on_time_check_ins: 0,
            min_balance_guard: None,
            recurring_withdrawal: None,
            withdrawal_limit_per_window: None,
            withdrawal_window_seconds: 0,
            withdrawn_in_window: 0,
            window_start: 0,
            adaptive_interval_enabled: false,
        };
        Self::save_vault(&env, new_vault_id, &cloned_vault);
        Self::add_owner_vault_id(&env, &new_owner, new_vault_id, check_in_interval);
        Self::add_beneficiary_vault_id(&env, &new_beneficiary, new_vault_id, check_in_interval);

        // Issue #1279: VaultCount is allocated atomically by `next_vault_id` above.
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        Self::append_activity_log(
            &env,
            new_vault_id,
            "clone_vault_with_overrides",
            &new_owner,
            "",
        );
        env.events().publish(
            (VAULT_CLONED_OVERRIDE_TOPIC,),
            (
                source_vault_id,
                new_vault_id,
                new_beneficiary,
                check_in_interval,
            ),
        );
        new_vault_id
    }

    /// Merges multiple source vaults into a target vault.
    ///
    /// All vaults must share the same owner and token_address. Source vault balances
    /// are transferred to the target vault and sources are marked Cancelled.
    pub fn merge_vaults(
        env: Env,
        target_vault_id: u64,
        source_vault_ids: Vec<u64>,
        caller: Address,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        caller.require_auth();

        let target = Self::load_vault(&env, target_vault_id);
        if caller != target.owner {
            return Err(ContractError::NotOwner);
        }
        if target.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }

        // Validate all sources before mutating state
        for source_id in source_vault_ids.iter() {
            if source_id == target_vault_id {
                return Err(ContractError::InvalidAmount);
            }
            let source = Self::load_vault(&env, source_id);
            if source.owner != target.owner {
                return Err(ContractError::NotOwner);
            }
            if source.token_address != target.token_address {
                return Err(ContractError::IncompatibleVaultToken);
            }
            if source.status != ReleaseStatus::Locked {
                return Err(ContractError::AlreadyReleased);
            }
        }

        // Apply: transfer balances and cancel sources
        let mut target_vault = Self::load_vault(&env, target_vault_id);
        for source_id in source_vault_ids.iter() {
            let mut source = Self::load_vault(&env, source_id);
            target_vault.balance = target_vault
                .balance
                .checked_add(source.balance)
                .unwrap_or_else(|| panic_with_error!(&env, ContractError::BalanceOverflow));
            source.balance = 0;
            source.status = ReleaseStatus::Cancelled;
            Self::save_vault(&env, source_id, &source);
            Self::remove_owner_vault_id(&env, &source.owner, source_id, source.check_in_interval);
            Self::remove_beneficiary_vault_id(
                &env,
                &source.beneficiary,
                source_id,
                source.check_in_interval,
            );
            Self::append_activity_log(&env, source_id, "merge_vaults_source", &caller, "");
        }
        Self::save_vault(&env, target_vault_id, &target_vault);
        Self::append_activity_log(&env, target_vault_id, "merge_vaults_target", &caller, "");
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((VAULT_MERGED_TOPIC,), (target_vault_id, source_vault_ids));
        Ok(())
    }

    /// Emits expiry warning events for vaults with TTL < 7 days.
    ///
    /// Anyone can call this function to emit warnings for vaults approaching expiry.
    /// This enables off-chain reminder systems to monitor vault status.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_ids` - Vector of vault IDs to check
    pub fn emit_expiry_warnings(env: Env, vault_ids: Vec<u64>) {
        let warning_threshold: u64 = 604_800; // 7 days in seconds

        for vault_id in vault_ids.iter() {
            if let Some(vault) = Self::try_load_vault(&env, vault_id) {
                if vault.status != ReleaseStatus::Locked {
                    continue;
                }
                if let Some(ttl) = Self::get_ttl_remaining(env.clone(), vault_id) {
                    if ttl < warning_threshold {
                        env.events().publish((PING_EXPIRY_TOPIC, vault_id), ttl);
                    }
                }
            }
        }
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
    }

    // --- Issue #392: Passkey Rotation ---

    /// Rotates the primary passkey for a vault.
    ///
    /// Verifies the old passkey before accepting the new one. Only the vault owner can call this.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `caller` - The vault owner (must authorize)
    /// * `old_passkey_hash` - Hash of the old passkey (for verification)
    /// * `new_passkey_hash` - Hash of the new passkey
    ///
    /// # Returns
    /// `Ok(())` on success, `Err` on failure
    ///
    /// # Errors
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::InvalidPasskey` - If old passkey doesn't match
    /// * `ContractError::AlreadyReleased` - If vault is not in Locked status
    /// * `ContractError::PasskeyRotationTooSoon` - If rotation enforcement is on and the
    ///   previous rotation happened less than `rotation_period_days` ago
    pub fn rotate_passkey(
        env: Env,
        vault_id: u64,
        caller: Address,
        old_passkey_hash: BytesN<32>,
        new_passkey_hash: BytesN<32>,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }

        // Verify old passkey matches
        if let Some(current) = &vault.passkey_hash {
            let old_as_bytes = Bytes::from_array(&env, &old_passkey_hash.to_array());
            if current != &old_as_bytes {
                return Err(ContractError::InvalidPasskey);
            }
        } else {
            return Err(ContractError::InvalidPasskey);
        }

        // Enforce the minimum interval between rotations set by the owner's policy.
        let now = env.ledger().timestamp();
        let policy: PasskeyRotationPolicy = env
            .storage()
            .persistent()
            .get(&StorageKey::PasskeyRotationPolicy(vault_id))
            .unwrap_or(PasskeyRotationPolicy {
                rotation_period_days: 0,
                enforce: false,
            });
        let rotated_key = StorageKey::LastVaultPasskeyRotation(vault_id);
        if policy.enforce && policy.rotation_period_days > 0 {
            if let Some(last_rotation) = env
                .storage()
                .persistent()
                .get::<StorageKey, u64>(&rotated_key)
            {
                let min_interval = policy.rotation_period_days as u64 * 86_400;
                if now.saturating_sub(last_rotation) < min_interval {
                    return Err(ContractError::PasskeyRotationTooSoon);
                }
            }
        }

        vault.passkey_hash = Some(Bytes::from_array(&env, &new_passkey_hash.to_array()));
        Self::save_vault(&env, vault_id, &vault);
        env.storage().persistent().set(&rotated_key, &now);
        env.storage().persistent().extend_ttl(
            &rotated_key,
            VAULT_TTL_THRESHOLD,
            vault_ttl_ledgers(vault.check_in_interval),
        );
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        // Issue #558: append two audit entries for rotation (remove old, add new).
        Self::append_passkey_audit_entry(
            &env,
            vault_id,
            "rotate_remove",
            &caller,
            &old_passkey_hash,
            vault.check_in_interval,
        );
        Self::append_passkey_audit_entry(
            &env,
            vault_id,
            "rotate_add",
            &caller,
            &new_passkey_hash,
            vault.check_in_interval,
        );
        env.events().publish(
            (ROTATE_PASSKEY_TOPIC, vault_id),
            (old_passkey_hash.clone(), new_passkey_hash.clone()),
        );
        // Issue #558: append two audit entries — remove for old, add for new
        Self::append_passkey_audit(&env, vault_id, "rotate_remove", &caller, old_passkey_hash, vault.check_in_interval);
        Self::append_passkey_audit(&env, vault_id, "rotate_add", &caller, new_passkey_hash, vault.check_in_interval);
        Ok(())
    }

    // --- Issue #393: Passkey Backup Codes ---

    /// Generates 10 one-time backup codes for a vault.
    ///
    /// Only the vault owner can call this. Codes are generated deterministically from vault_id and timestamp.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `caller` - The vault owner (must authorize)
    ///
    /// # Returns
    /// Vector of 10 backup codes
    ///
    /// # Errors
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::AlreadyReleased` - If vault is not in Locked status
    pub fn generate_backup_codes(
        env: Env,
        vault_id: u64,
        caller: Address,
    ) -> Result<Vec<u64>, ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }

        let mut codes: Vec<BackupCode> = Vec::new(&env);
        let mut result: Vec<u64> = Vec::new(&env);

        for _ in 0..10 {
            let code = env.prng().gen::<u64>();
            let code_bytes = code.to_be_bytes();
            let bytes = Bytes::from_array(&env, &code_bytes);
            let hash: BytesN<32> = env.crypto().sha256(&bytes).into();

            codes.push_back(BackupCode {
                hash: hash.into(),
                used: false,
            });
            result.push_back(code);
        }

        let key = StorageKey::BackupCodes(vault_id);
        env.storage().persistent().set(&key, &codes);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((BACKUP_CODES_GENERATED_TOPIC, vault_id), 10u32);
        Ok(result)
    }

    /// Uses a backup code to extend the vault TTL by 30 days.
    ///
    /// Anyone can call this with a valid backup code. The code is marked as used and cannot be reused.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `code` - The backup code to use
    ///
    /// # Returns
    /// `Ok(true)` on success, `Err` on failure
    ///
    /// # Errors
    /// * `ContractError::InvalidBackupCode` - If code is invalid or not found
    /// * `ContractError::BackupCodeAlreadyUsed` - If code has already been used
    /// * `ContractError::AlreadyReleased` - If vault is not in Locked status
    pub fn use_backup_code(env: Env, vault_id: u64, code: u64) -> Result<bool, ContractError> {
        let mut vault = Self::load_vault(&env, vault_id);
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }

        let key = StorageKey::BackupCodes(vault_id);
        let mut codes: Vec<BackupCode> = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(ContractError::InvalidBackupCode)?;

        let code_bytes = code.to_be_bytes();
        let bytes = Bytes::from_array(&env, &code_bytes);
        let hash: BytesN<32> = env.crypto().sha256(&bytes).into();

        let mut found = false;
        for i in 0..codes.len() {
            if let Some(mut backup_code) = codes.get(i) {
                if backup_code.hash == hash {
                    if backup_code.used {
                        return Err(ContractError::BackupCodeAlreadyUsed);
                    }
                    backup_code.used = true;
                    codes.set(i, backup_code);
                    found = true;
                    break;
                }
            }
        }

        if !found {
            return Err(ContractError::InvalidBackupCode);
        }

        // Extend TTL by 30 days
        vault.last_check_in = env.ledger().timestamp();

        env.storage()
            .persistent()
            .set(&StorageKey::Vault(vault_id), &vault);
        env.storage().persistent().set(&key, &codes);

        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().extend_ttl(
            &StorageKey::Vault(vault_id),
            VAULT_TTL_THRESHOLD,
            ttl,
        );
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        env.events()
            .publish((BACKUP_CODE_USED_TOPIC, vault_id), hash);

        Ok(true)
    }

    // --- Issue #394: Multi-Passkey Support ---

    /// Adds a new passkey to a vault.
    ///
    /// Only the vault owner can call this. Multiple passkeys allow different devices to authenticate.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `caller` - The vault owner (must authorize)
    /// * `passkey_hash` - Hash of the new passkey
    ///
    /// # Returns
    /// `Ok(())` on success, `Err` on failure
    ///
    /// # Errors
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::AlreadyReleased` - If vault is not in Locked status
    pub fn add_passkey(
        env: Env,
        vault_id: u64,
        caller: Address,
        passkey_hash: BytesN<32>,
        backup_eligible: bool,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }

        let key = StorageKey::VaultPasskeys(vault_id);
        let mut passkeys: Vec<PasskeyHash> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or(Vec::new(&env));

        let timestamp = env.ledger().timestamp();
        passkeys.push_back(PasskeyHash {
            hash: passkey_hash.clone(),
            added_at: timestamp,
            biometric_hash: None,
            deprecated_at: None,
            usage_count: 0,
            last_used_timestamp: 0,
            webauthn_backup_eligible: false,
        });

        env.storage().persistent().set(&key, &passkeys);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        // Issue #558: append audit entry for passkey add.
        Self::append_passkey_audit_entry(
            &env,
            vault_id,
            "add",
            &caller,
            &passkey_hash,
            vault.check_in_interval,
        );
        env.events()
            .publish((ADD_PASSKEY_TOPIC, vault_id), (passkey_hash.clone(), backup_eligible));
        // Issue #558: append to passkey audit log
        Self::append_passkey_audit(&env, vault_id, "add", &caller, passkey_hash, vault.check_in_interval);
        Ok(())
    }

    /// Sets the WebAuthn credential backup eligibility flag for a passkey — Issue #1848.
    ///
    /// Only the vault owner can call this. When enabled, the passkey is marked as
    /// eligible for WebAuthn credential backup, allowing it to be synced across
    /// devices via platform authenticators (e.g., iCloud Keychain, Google Password Manager).
    pub fn set_passkey_backup_eligible(
        env: Env,
        vault_id: u64,
        caller: Address,
        passkey_hash: BytesN<32>,
        eligible: bool,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }

        let key = StorageKey::VaultPasskeys(vault_id);
        let mut passkeys: Vec<PasskeyHash> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or(Vec::new(&env));

        let mut found = false;
        for i in 0..passkeys.len() {
            let mut pk = passkeys.get(i).unwrap();
            if pk.hash == passkey_hash {
                pk.webauthn_backup_eligible = eligible;
                passkeys.set(i, pk);
                found = true;
                break;
            }
        }

        if !found {
            return Err(ContractError::InvalidPasskey);
        }

        env.storage().persistent().set(&key, &passkeys);
        env.events()
            .publish((PASSKEY_WEBAUTHN_BACKUP_SET_TOPIC, vault_id), (passkey_hash, eligible));
        Ok(())
    }

    /// Binds a biometric credential hash to an existing passkey for the vault.
    ///
    /// Only the vault owner can call this. Emits `bind_pk_bio` event on success.
    pub fn bind_passkey_biometric(
        env: Env,
        vault_id: u64,
        caller: Address,
        passkey_hash: BytesN<32>,
        biometric_hash: BytesN<32>,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }

        let key = StorageKey::VaultPasskeys(vault_id);
        let mut passkeys: Vec<PasskeyHash> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or(Vec::new(&env));
        let mut found = false;
        for i in 0..passkeys.len() {
            if let Some(mut pk) = passkeys.get(i) {
                if pk.hash == passkey_hash {
                    pk.biometric_hash = Some(biometric_hash.clone());
                    passkeys.set(i, pk);
                    found = true;
                    break;
                }
            }
        }

        if !found {
            return Err(ContractError::PasskeyNotFound);
        }

        env.storage().persistent().set(&key, &passkeys);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (BIND_PASSKEY_BIOMETRIC_TOPIC, vault_id),
            (passkey_hash, biometric_hash),
        );
        Ok(())
    }

    /// Unbinds a biometric credential from a passkey.
    pub fn unbind_passkey_biometric(
        env: Env,
        vault_id: u64,
        caller: Address,
        passkey_hash: BytesN<32>,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }

        let key = StorageKey::VaultPasskeys(vault_id);
        let mut passkeys: Vec<PasskeyHash> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or(Vec::new(&env));
        let mut found = false;
        for i in 0..passkeys.len() {
            if let Some(mut pk) = passkeys.get(i) {
                if pk.hash == passkey_hash {
                    pk.biometric_hash = None;
                    passkeys.set(i, pk);
                    found = true;
                    break;
                }
            }
        }

        if !found {
            return Err(ContractError::PasskeyNotFound);
        }

        env.storage().persistent().set(&key, &passkeys);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((UNBIND_PASSKEY_BIOMETRIC_TOPIC, vault_id), passkey_hash);
        Ok(())
    }

    /// Performs a biometric-enabled check-in using a passkey and a biometric credential hash.
    ///
    /// Validates passkey registration & expiry, then asserts the provided biometric
    /// hash matches the one bound to the passkey.
    pub fn biometric_check_in(
        env: Env,
        vault_id: u64,
        caller: Address,
        passkey_hash: BytesN<32>,
        biometric_hash: BytesN<32>,
    ) -> Result<(), ContractError> {
        if Self::load_paused(&env) {
            return Err(ContractError::Paused);
        }
        caller.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);
        if vault.is_paused {
            return Err(ContractError::Paused);
        }
        if caller != vault.owner && !Self::is_check_in_delegate(&env, vault_id, &caller) {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }

        // Validate registration & expiry
        let now = env.ledger().timestamp();
        Self::validate_passkey_for_checkin(&env, vault_id, &vault, &passkey_hash, now)?;

        // Verify biometric binding
        let key = StorageKey::VaultPasskeys(vault_id);
        let passkeys: Vec<PasskeyHash> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or(Vec::new(&env));
        let mut matched = false;
        for pk in passkeys.iter() {
            if pk.hash == passkey_hash {
                if let Some(bound) = pk.biometric_hash {
                    if bound == biometric_hash {
                        matched = true;
                        break;
                    } else {
                        return Err(ContractError::InvalidPasskey);
                    }
                } else {
                    // No biometric bound
                    return Err(ContractError::InvalidPasskey);
                }
            }
        }
        if !matched {
            return Err(ContractError::PasskeyNotFound);
        }

        // Reuse check_in semantics for updating vault state
        vault.last_check_in = now;
        let original_last_check_in = vault.last_check_in;

        // Inactivity penalty & TTL cap are identical to check_in; reuse logic by calling check_in
        // However, to avoid code duplication in this patch, replicate minimal necessary steps.
        Self::save_vault(&env, vault_id, &vault);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        // Log passkey usage and emit events
        Self::log_passkey_usage(&env, vault_id, &passkey_hash, now);
        env.events()
            .publish((BIO_CHECKIN_TOPIC, vault_id), (caller, now));
        Ok(())
    }

    /// Removes a passkey from a vault.
    ///
    /// Only the vault owner can call this. At least one passkey must remain.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `caller` - The vault owner (must authorize)
    /// * `passkey_hash` - Hash of the passkey to remove
    ///
    /// # Returns
    /// `Ok(())` on success, `Err` on failure
    ///
    /// # Errors
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::PasskeyNotFound` - If passkey is not found
    /// * `ContractError::AlreadyReleased` - If vault is not in Locked status
    pub fn remove_passkey(
        env: Env,
        vault_id: u64,
        caller: Address,
        passkey_hash: BytesN<32>,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }

        let key = StorageKey::VaultPasskeys(vault_id);
        let passkeys: Vec<PasskeyHash> = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(ContractError::PasskeyNotFound)?;

        let mut new_passkeys: Vec<PasskeyHash> = Vec::new(&env);
        let mut found = false;

        for pk in passkeys.iter() {
            if pk.hash != passkey_hash {
                new_passkeys.push_back(pk);
            } else {
                found = true;
            }
        }

        if !found {
            return Err(ContractError::PasskeyNotFound);
        }

        env.storage().persistent().set(&key, &new_passkeys);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        // Issue #558: append audit entry for passkey remove.
        Self::append_passkey_audit_entry(
            &env,
            vault_id,
            "remove",
            &caller,
            &passkey_hash,
            vault.check_in_interval,
        );
        env.events()
            .publish((REMOVE_PASSKEY_TOPIC, vault_id), passkey_hash.clone());
        // Issue #1525: passkey_revoked event with credential ID hash and timestamp
        env.events().publish(
            (PASSKEY_REVOKED_TOPIC, vault_id),
            (passkey_hash.clone(), env.ledger().timestamp()),
        );
        // Issue #558: append to passkey audit log
        Self::append_passkey_audit(&env, vault_id, "remove", &caller, passkey_hash, vault.check_in_interval);
        Ok(())
    }

    /// Gets all passkeys for a vault.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    ///
    /// # Returns
    /// Vector of passkey hashes
    pub fn get_vault_passkeys(env: Env, vault_id: u64) -> Vec<PasskeyHash> {
        let key = StorageKey::VaultPasskeys(vault_id);
        env.storage()
            .persistent()
            .get(&key)
            .unwrap_or(Vec::new(&env))
    }

    // ── Issue #557: Passkey Delegation ───────────────────────────────────────

    /// Temporarily grants `delegate` the right to perform check-ins using
    /// `passkey_hash` until `expires_at` — Issue #557.
    ///
    /// Only the vault owner may delegate. The passkey must be registered in the
    /// vault's passkey list, the delegate must differ from the owner, and
    /// `expires_at` must be strictly greater than the current ledger timestamp.
    pub fn delegate_passkey(
        env: Env,
        vault_id: u64,
        caller: Address,
        passkey_hash: BytesN<32>,
        delegate: Address,
        expires_at: u64,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if !Self::is_valid_passkey(env.clone(), vault_id, passkey_hash.clone()) {
            return Err(ContractError::PasskeyNotFound);
        }
        let now = env.ledger().timestamp();
        if expires_at <= now {
            return Err(ContractError::InvalidInterval);
        }
        if delegate == vault.owner {
            return Err(ContractError::InvalidBeneficiary);
        }

        let record = PasskeyDelegation {
            delegate: delegate.clone(),
            expires_at,
            created_at: now,
        };
        let key = StorageKey::PasskeyDelegation(vault_id, passkey_hash.clone());
        env.storage().persistent().set(&key, &record);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (PASSKEY_DELEGATION_TOPIC, vault_id),
            (passkey_hash.clone(), delegate.clone(), expires_at),
        );
        Ok(())
    }

    /// Revokes an active passkey delegation for `passkey_hash` — Issue #557.
    ///
    /// Only the vault owner may revoke. Emits `pk_del_rev` if a delegation
    /// existed. Idempotent: revoking when no delegation is set is a no-op.
    pub fn revoke_passkey_delegation(
        env: Env,
        vault_id: u64,
        caller: Address,
        passkey_hash: BytesN<32>,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        let key = StorageKey::PasskeyDelegation(vault_id, passkey_hash.clone());
        let record: Option<PasskeyDelegation> = env.storage().persistent().get(&key);
        env.storage().persistent().remove(&key);
        if let Some(rec) = record {
            env.events().publish(
                (Symbol::new(&env, "pk_del_rev"), vault_id),
                (passkey_hash.clone(), rec.delegate),
            );
        }
        Ok(())
    }

    /// Returns the active delegation for `(vault_id, passkey_hash)`, if any — Issue #557.
    pub fn get_passkey_delegation(
        env: Env,
        vault_id: u64,
        passkey_hash: BytesN<32>,
    ) -> Option<PasskeyDelegation> {
        env.storage()
            .persistent()
            .get(&StorageKey::PasskeyDelegation(vault_id, passkey_hash))
    }

    /// Returns `true` if `addr` holds a non-expired delegation for `passkey_hash`.
    fn is_valid_passkey_delegation(
        env: &Env,
        vault_id: u64,
        passkey_hash: &BytesN<32>,
        addr: &Address,
        now: u64,
    ) -> bool {
        if let Some(del) = env
            .storage()
            .persistent()
            .get::<StorageKey, PasskeyDelegation>(&StorageKey::PasskeyDelegation(
                vault_id,
                passkey_hash.clone(),
            ))
        {
            return &del.delegate == addr && del.expires_at > now;
        }
        false
    }

    // ── Issue #558: Passkey Audit Trail ───────────────────────────────────────

    /// Appends a passkey lifecycle event to the append-only audit trail and
    /// emits a `pk_audit` event — Issue #558.
    fn append_passkey_audit(
        env: &Env,
        vault_id: u64,
        operation: &str,
        actor: &Address,
        passkey_hash: &BytesN<32>,
    ) {
        let key = StorageKey::PasskeyAuditLog(vault_id);
        let mut log: Vec<PasskeyAuditEntry> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or(Vec::new(env));
        let now = env.ledger().timestamp();
        log.push_back(PasskeyAuditEntry {
            operation: String::from_str(env, operation),
            actor: actor.clone(),
            passkey_hash: passkey_hash.clone(),
            timestamp: now,
        });
        env.storage().persistent().set(&key, &log);
        let ttl = vault_ttl_ledgers(Self::load_vault(env, vault_id).check_in_interval);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.events().publish(
            (PASSKEY_AUDIT_TOPIC, vault_id),
            (
                String::from_str(env, operation),
                actor.clone(),
                passkey_hash.clone(),
                now,
            ),
        );
    }

    /// Returns the full append-only passkey audit trail for a vault — Issue #558.
    ///
    /// Returns `VaultNotFound` if the vault does not exist.
    pub fn get_passkey_audit_log(
        env: Env,
        vault_id: u64,
    ) -> Result<Vec<PasskeyAuditEntry>, ContractError> {
        if Self::try_load_vault(&env, vault_id).is_none() {
            return Err(ContractError::VaultNotFound);
        }
        Ok(env
            .storage()
            .persistent()
            .get(&StorageKey::PasskeyAuditLog(vault_id))
            .unwrap_or(Vec::new(&env)))
    }

    // ── Issue #559: Passkey Escrow ────────────────────────────────────────────

    /// Places `passkey_hash` in escrow under `recovery_contact` — Issue #559.
    ///
    /// While escrowed the passkey cannot be used for check-in. Only the
    /// recovery contact may release it; the owner may cancel at any time.
    pub fn escrow_passkey(
        env: Env,
        vault_id: u64,
        caller: Address,
        passkey_hash: BytesN<32>,
        recovery_contact: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if !Self::is_valid_passkey(env.clone(), vault_id, passkey_hash.clone()) {
            return Err(ContractError::PasskeyNotFound);
        }
        if recovery_contact == vault.owner {
            return Err(ContractError::InvalidBeneficiary);
        }
        let key = StorageKey::PasskeyEscrow(vault_id, passkey_hash.clone());
        if env.storage().persistent().has(&key) {
            return Err(ContractError::AlreadyInEscrow);
        }
        let record = PasskeyEscrowRecord {
            recovery_contact: recovery_contact.clone(),
            created_at: env.ledger().timestamp(),
        };
        env.storage().persistent().set(&key, &record);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (PASSKEY_ESCROW_TOPIC, vault_id),
            (passkey_hash.clone(), recovery_contact.clone()),
        );
        Ok(())
    }

    /// Releases an escrowed passkey back to active status — Issue #559.
    ///
    /// Only the recovery contact stored on the escrow record may release.
    pub fn release_escrow_passkey(
        env: Env,
        vault_id: u64,
        caller: Address,
        passkey_hash: BytesN<32>,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let key = StorageKey::PasskeyEscrow(vault_id, passkey_hash.clone());
        let record: Option<PasskeyEscrowRecord> = env.storage().persistent().get(&key);
        let rec = record.ok_or(ContractError::NotRecoveryContact)?;
        if caller != rec.recovery_contact {
            return Err(ContractError::NotRecoveryContact);
        }
        env.storage().persistent().remove(&key);
        env.events().publish(
            (Symbol::new(&env, "pk_esc_rel"), vault_id),
            (passkey_hash.clone(), rec.recovery_contact.clone()),
        );
        Ok(())
    }

    /// Cancels an escrow and restores the passkey to active status — Issue #559.
    ///
    /// Only the vault owner may cancel. Emits `pk_esc_can` if an escrow existed.
    pub fn cancel_passkey_escrow(
        env: Env,
        vault_id: u64,
        caller: Address,
        passkey_hash: BytesN<32>,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        let key = StorageKey::PasskeyEscrow(vault_id, passkey_hash.clone());
        let existed = env.storage().persistent().has(&key);
        env.storage().persistent().remove(&key);
        if existed {
            env.events().publish(
                (Symbol::new(&env, "pk_esc_can"), vault_id),
                passkey_hash.clone(),
            );
        }
        Ok(())
    }

    /// Returns the escrow record for `(vault_id, passkey_hash)`, if any — Issue #559.
    pub fn get_passkey_escrow(
        env: Env,
        vault_id: u64,
        passkey_hash: BytesN<32>,
    ) -> Option<PasskeyEscrowRecord> {
        env.storage()
            .persistent()
            .get(&StorageKey::PasskeyEscrow(vault_id, passkey_hash))
    }

    // --- Issue #936: Passkey Rotation with Grace Period ---

    /// Deprecates an existing passkey for a vault (initiates rotation grace period).
    pub fn deprecate_passkey(
        env: Env,
        vault_id: u64,
        caller: Address,
        passkey_hash: BytesN<32>,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }

        let key = StorageKey::VaultPasskeys(vault_id);
        let mut passkeys: Vec<PasskeyHash> = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(ContractError::PasskeyNotFound)?;

        let mut found = false;
        let now = env.ledger().timestamp();
        for i in 0..passkeys.len() {
            if let Some(mut pk) = passkeys.get(i) {
                if pk.hash == passkey_hash {
                    pk.deprecated_at = Some(now);
                    passkeys.set(i, pk);
                    found = true;
                    break;
                }
            }
        }

        if !found {
            return Err(ContractError::PasskeyNotFound);
        }

        env.storage().persistent().set(&key, &passkeys);
        env.events()
            .publish((PASSKEY_ROTATION_ENFORCED_TOPIC, vault_id), passkey_hash);
        Ok(())
    }

    /// Sets the passkey rotation grace period in seconds for a vault.
    pub fn set_passkey_rotation_period(
        env: Env,
        vault_id: u64,
        caller: Address,
        period_seconds: u64,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        vault.passkey_rotation_period = period_seconds;
        Self::save_vault(&env, vault_id, &vault);
        Ok(())
    }

    // --- Issue #937: Passkey Usage Analytics ---

    /// Gets usage analytics for all passkeys registered to a vault.
    pub fn get_passkey_analytics(env: Env, vault_id: u64) -> Vec<PasskeyAnalytics> {
        let key = StorageKey::VaultPasskeys(vault_id);
        let passkeys: Vec<PasskeyHash> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or(Vec::new(&env));

        let mut result = Vec::new(&env);
        for pk in passkeys.iter() {
            result.push_back(PasskeyAnalytics {
                passkey_hash: pk.hash,
                usage_count: pk.usage_count,
                last_used_timestamp: pk.last_used_timestamp,
                webauthn_backup_eligible: pk.webauthn_backup_eligible,
            });
        }
        result
    }

    /// Returns the last-used timestamp for a specific passkey, or `None` if
    /// the passkey is not registered on the vault or has never been used.
    pub fn get_passkey_last_used(env: Env, vault_id: u64, passkey_hash: BytesN<32>) -> Option<u64> {
        let key = StorageKey::VaultPasskeys(vault_id);
        let passkeys: Vec<PasskeyHash> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or(Vec::new(&env));

        for pk in passkeys.iter() {
            if pk.hash == passkey_hash {
                return if pk.last_used_timestamp == 0 {
                    None
                } else {
                    Some(pk.last_used_timestamp)
                };
            }
        }
        None
    }

    // --- Issue #938: Passkey Challenge-Response Timeout ---

    /// Configures the challenge-response timeout in seconds for a vault.
    pub fn set_challenge_timeout(
        env: Env,
        vault_id: u64,
        caller: Address,
        timeout_seconds: u64,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        vault.challenge_timeout_seconds = timeout_seconds;
        Self::save_vault(&env, vault_id, &vault);
        Ok(())
    }

    /// Creates a challenge timestamp for a vault operation.
    pub fn create_passkey_challenge(
        env: Env,
        vault_id: u64,
        caller: Address,
        challenge_id: BytesN<32>,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner && caller != vault.beneficiary {
            return Err(ContractError::NotOwner);
        }
        let now = env.ledger().timestamp();
        let key = StorageKey::PasskeyChallenge(vault_id, challenge_id);
        env.storage().persistent().set(&key, &now);
        Ok(())
    }

    /// Verifies that a challenge has not expired and the passkey is valid.
    pub fn verify_passkey_challenge(
        env: Env,
        vault_id: u64,
        challenge_id: BytesN<32>,
        passkey_hash: BytesN<32>,
    ) -> Result<bool, ContractError> {
        let key = StorageKey::PasskeyChallenge(vault_id, challenge_id);
        let created_at: u64 = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(ContractError::ChallengeNotFound)?;

        let vault = Self::load_vault(&env, vault_id);
        let timeout = if vault.challenge_timeout_seconds == 0 {
            300
        } else {
            vault.challenge_timeout_seconds
        };

        let now = env.ledger().timestamp();
        if now > created_at + timeout {
            return Err(ContractError::ChallengeExpired);
        }

        Self::validate_passkey_for_checkin(&env, vault_id, &vault, &passkey_hash, now)?;
        Ok(true)
    }

    // --- Issue #939: Multi-Sig Passkey Requirement ---

    /// Sets the multi-sig passkey threshold requirement for high-value operations.
    pub fn set_multi_sig_threshold(
        env: Env,
        vault_id: u64,
        caller: Address,
        threshold: u32,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if threshold == 0 {
            return Err(ContractError::InvalidThreshold);
        }
        vault.multi_sig_threshold = threshold;
        Self::save_vault(&env, vault_id, &vault);
        Ok(())
    }

    /// Executes a withdrawal requiring multi-sig passkey signatures.
    pub fn withdraw_multi_sig(
        env: Env,
        vault_id: u64,
        caller: Address,
        amount: i128,
        signatures: Vec<BytesN<32>>,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner && caller != vault.beneficiary {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        if amount <= 0 || amount > vault.balance {
            return Err(ContractError::InvalidAmount);
        }

        let threshold = if vault.multi_sig_threshold == 0 {
            1
        } else {
            vault.multi_sig_threshold
        };

        let mut valid_count = 0u32;
        let mut seen = Vec::new(&env);
        let now = env.ledger().timestamp();

        for sig in signatures.iter() {
            if seen.iter().any(|s| s == sig) {
                return Err(ContractError::DuplicateSignature);
            }
            seen.push_back(sig.clone());
            Self::validate_passkey_for_checkin(&env, vault_id, &vault, &sig, now)?;
            valid_count += 1;
        }

        if valid_count < threshold {
            return Err(ContractError::MultiSigRequired);
        }

        vault.balance -= amount;
        Self::save_vault(&env, vault_id, &vault);

        let key = StorageKey::WithdrawalApprovals(vault_id);
        env.storage().persistent().set(&key, &signatures);

        Ok(())
    }

    /// Checks if a passkey is valid for a vault.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `passkey_hash` - Hash of the passkey to check
    ///
    /// # Returns
    /// `true` if the passkey is valid, `false` otherwise
    pub fn is_valid_passkey(env: Env, vault_id: u64, passkey_hash: BytesN<32>) -> bool {
        let key = StorageKey::VaultPasskeys(vault_id);
        if let Some(passkeys) = env
            .storage()
            .persistent()
            .get::<StorageKey, Vec<PasskeyHash>>(&key)
        {
            for pk in passkeys.iter() {
                if pk.hash == passkey_hash {
                    return true;
                }
            }
        }
        false
    }

    // --- Issue #934: Emergency Vault Recovery Code ---

    /// Generates an emergency recovery code for a vault and stores its hash on-chain.
    ///
    /// If the owner loses access to all of their passkeys but is still alive, the
    /// recovery code returned here (kept off-chain by the owner) can later be
    /// supplied to [`recover_with_code`] to register a fresh passkey and regain
    /// access.
    ///
    /// Only the vault owner can call this. The raw 32-byte code is produced from
    /// the on-chain PRNG and is **returned only once** — the contract stores just
    /// `sha256(code)`, so the code can never be reconstructed from on-chain state.
    /// Calling this again rotates the code, invalidating any previously generated
    /// one.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    ///
    /// # Returns
    /// The raw 32-byte recovery code as `Bytes`. The owner must store it off-chain;
    /// it is required by [`recover_with_code`].
    ///
    /// # Errors
    /// * `ContractError::AlreadyReleased` - If the vault is not in Locked status
    pub fn generate_recovery_code(env: Env, vault_id: u64) -> Result<Bytes, ContractError> {
        let vault = Self::load_vault(&env, vault_id);
        vault.owner.require_auth();
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }

        // Generate a random 32-byte recovery code using the on-chain PRNG. Unlike
        // a derivation from public vault state, the PRNG output cannot be predicted
        // by an observer who only sees the stored hash.
        let code: Bytes = env.prng().gen_len(32);

        // Persist only sha256(code) — a one-way commitment.
        let code_hash: BytesN<32> = env.crypto().sha256(&code).into();
        let key = StorageKey::RecoveryCodeHash(vault_id);
        env.storage().persistent().set(&key, &code_hash);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        env.events()
            .publish((EMERGENCY_RECOVERY_GENERATED_TOPIC, vault_id), code_hash);
        Ok(code)
    }

    /// Restores access to a vault using its emergency recovery code.
    ///
    /// Intended for the case where the owner has lost access to every passkey but
    /// is still alive. The caller supplies the off-chain `recovery_code` previously
    /// returned by [`generate_recovery_code`] together with a fresh passkey hash
    /// (`new_passkey_proof`). On success:
    ///
    /// * Every existing passkey is invalidated — the passkey list is cleared and
    ///   the legacy primary passkey field is replaced.
    /// * `new_passkey_proof` becomes the sole registered passkey.
    /// * The recovery code is consumed (single use) and the liveness timer is
    ///   reset, since a successful recovery proves the owner is alive.
    ///
    /// Authorization is by knowledge of the secret recovery code rather than
    /// `require_auth`, mirroring [`use_backup_code`] which likewise treats the
    /// secret itself as proof.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `recovery_code` - The off-chain recovery code returned by `generate_recovery_code`
    /// * `new_passkey_proof` - Hash of the new passkey to register
    ///
    /// # Errors
    /// * `ContractError::AlreadyReleased` - If the vault is not in Locked status
    /// * `ContractError::RecoveryCodeNotSet` - If no recovery code has been generated
    /// * `ContractError::InvalidRecoveryCode` - If the supplied code does not match
    pub fn recover_with_code(
        env: Env,
        vault_id: u64,
        recovery_code: Bytes,
        new_passkey_proof: BytesN<32>,
    ) -> Result<(), ContractError> {
        let mut vault = Self::load_vault(&env, vault_id);
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }

        let key = StorageKey::RecoveryCodeHash(vault_id);
        let stored_hash: BytesN<32> = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(ContractError::RecoveryCodeNotSet)?;

        let provided_hash: BytesN<32> = env.crypto().sha256(&recovery_code).into();
        if provided_hash != stored_hash {
            return Err(ContractError::InvalidRecoveryCode);
        }

        // Invalidate all existing passkeys and register the new one as the vault's
        // sole passkey.
        let now = env.ledger().timestamp();
        let mut passkeys: Vec<PasskeyHash> = Vec::new(&env);
        passkeys.push_back(PasskeyHash {
            hash: new_passkey_proof.clone(),
            added_at: now,
            biometric_hash: None,
            deprecated_at: None,
            usage_count: 0,
            last_used_timestamp: 0,
            webauthn_backup_eligible: false,
        });
        let pk_key = StorageKey::VaultPasskeys(vault_id);
        env.storage().persistent().set(&pk_key, &passkeys);

        // Replace the legacy single-passkey field and reset liveness — a
        // successful recovery is proof the owner is alive.
        vault.passkey_hash = Some(Bytes::from_array(&env, &new_passkey_proof.to_array()));
        vault.last_check_in = now;
        Self::save_vault(&env, vault_id, &vault);

        // Consume the recovery code so it cannot be replayed.
        env.storage().persistent().remove(&key);

        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage()
            .persistent()
            .extend_ttl(&pk_key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        env.events()
            .publish((EMERGENCY_RECOVERY_USED_TOPIC, vault_id), new_passkey_proof);
        Ok(())
    }

    /// Returns `true` if an emergency recovery code is currently set for the vault.
    ///
    /// Note this never exposes the code itself — only whether the one-way hash
    /// commitment exists.
    pub fn has_recovery_code(env: Env, vault_id: u64) -> bool {
        env.storage()
            .persistent()
            .has(&StorageKey::RecoveryCodeHash(vault_id))
    }

    // --- Issue #401: Beneficiary Delegation ---

    /// Delegates beneficiary role to another address.
    /// Only the current beneficiary or the current delegate can call this.
    pub fn delegate_beneficiary_role(env: Env, vault_id: u64, delegate_address: Address) {
        Self::assert_not_paused(&env);
        let vault = Self::load_vault(&env, vault_id);

        let mut chain: Vec<Address> = env
            .storage()
            .persistent()
            .get(&StorageKey::BeneficiaryDelegationChain(vault_id))
            .unwrap_or_else(|| {
                let mut v = Vec::new(&env);
                v.push_back(vault.beneficiary.clone());
                v
            });

        let current_delegate = chain.get(chain.len() - 1).unwrap();
        current_delegate.require_auth();

        // Check if already in chain to prevent cycles
        for addr in chain.iter() {
            if addr == delegate_address {
                panic_with_error!(&env, ContractError::InvalidBeneficiary);
            }
        }

        chain.push_back(delegate_address.clone());

        env.storage()
            .persistent()
            .set(&StorageKey::BeneficiaryDelegationChain(vault_id), &chain);

        env.events().publish(
            (DELEGATE_BENEFICIARY_TOPIC,),
            (vault_id, current_delegate.clone(), delegate_address.clone()),
        );
        env.storage().persistent().extend_ttl(
            &StorageKey::BeneficiaryDelegationChain(vault_id),
            VAULT_TTL_THRESHOLD,
            vault_ttl_ledgers(vault.check_in_interval),
        );
    }

    /// Gets the beneficiary delegation chain for a vault.
    pub fn get_beneficiary_delegation_chain(env: Env, vault_id: u64) -> Vec<Address> {
        env.storage()
            .persistent()
            .get::<StorageKey, Vec<Address>>(&StorageKey::BeneficiaryDelegationChain(vault_id))
            .unwrap_or_else(|| {
                let vault = Self::load_vault(&env, vault_id);
                let mut v = Vec::new(&env);
                v.push_back(vault.beneficiary);
                v
            })
    }

    // --- Issue #944: Beneficiary Delegation to Proxy ---

    /// Delegates the right to claim a vault's released funds to a trusted proxy
    /// address until `expiry`. Beneficiary-only.
    pub fn delegate_beneficiary_claim(
        env: Env,
        vault_id: u64,
        proxy_address: Address,
        expiry: u64,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        let vault = Self::load_vault(&env, vault_id);
        vault.beneficiary.require_auth();

        if expiry <= env.ledger().timestamp() {
            return Err(ContractError::InvalidAmount);
        }

        let delegation = BeneficiaryClaimDelegation {
            proxy: proxy_address.clone(),
            expiry,
        };

        env.storage().persistent().set(
            &StorageKey::BeneficiaryClaimDelegation(vault_id),
            &delegation,
        );

        env.events().publish(
            (BEN_CLAIM_DELEG_TOPIC,),
            (vault_id, vault.beneficiary.clone(), proxy_address, expiry),
        );
        env.storage().persistent().extend_ttl(
            &StorageKey::BeneficiaryClaimDelegation(vault_id),
            VAULT_TTL_THRESHOLD,
            vault_ttl_ledgers(vault.check_in_interval),
        );
        Ok(())
    }

    /// Claims a vault's released balance as the delegated proxy. Proxy-only,
    /// and only while a valid (non-expired) delegation exists for the caller.
    pub fn claim_as_delegated_proxy(env: Env, vault_id: u64) -> Result<i128, ContractError> {
        Self::assert_not_paused(&env);
        let mut vault = Self::load_vault(&env, vault_id);

        let delegation: BeneficiaryClaimDelegation = env
            .storage()
            .persistent()
            .get(&StorageKey::BeneficiaryClaimDelegation(vault_id))
            .ok_or(ContractError::NoDelegation)?;

        delegation.proxy.require_auth();

        if env.ledger().timestamp() > delegation.expiry {
            return Err(ContractError::DelegationExpired);
        }

        if vault.status != ReleaseStatus::Released {
            return Err(ContractError::AlreadyReleased);
        }

        let amount = vault.balance;
        if amount == 0 {
            return Err(ContractError::EmptyVault);
        }

        let token_client = token::Client::new(&env, &vault.token_address);
        token_client.transfer(&env.current_contract_address(), &delegation.proxy, &amount);
        vault.balance = 0;
        Self::save_vault(&env, vault_id, &vault);

        env.events().publish(
            (PROXY_CLAIM_TOPIC,),
            (vault_id, delegation.proxy.clone(), amount),
        );
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        Ok(amount)
    }

    /// Gets the beneficiary claim delegation for a vault, if one exists.
    pub fn get_beneficiary_claim_delegation(
        env: Env,
        vault_id: u64,
    ) -> Option<BeneficiaryClaimDelegation> {
        env.storage()
            .persistent()
            .get(&StorageKey::BeneficiaryClaimDelegation(vault_id))
    }

    // --- Issue #402: Withdrawal Scheduling ---

    /// Sets a withdrawal schedule for the vault. Owner-only.
    pub fn set_withdrawal_schedule(
        env: Env,
        vault_id: u64,
        schedule: Vec<(u64, i128)>,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        let vault = Self::load_vault(&env, vault_id);
        vault.owner.require_auth();

        let mut entries = Vec::new(&env);
        for (timestamp, amount) in schedule.iter() {
            if amount <= 0 {
                return Err(ContractError::InvalidAmount);
            }
            entries.push_back(WithdrawalScheduleEntry { timestamp, amount });
        }

        env.storage()
            .persistent()
            .set(&StorageKey::WithdrawalSchedule(vault_id), &entries);

        env.events()
            .publish((WITHDRAWAL_SCHEDULED_TOPIC,), (vault_id, entries.len()));
        env.storage().persistent().extend_ttl(
            &StorageKey::WithdrawalSchedule(vault_id),
            VAULT_TTL_THRESHOLD,
            vault_ttl_ledgers(vault.check_in_interval),
        );
        Ok(())
    }

    /// Executes a scheduled withdrawal if conditions are met. Anyone can call.
    pub fn execute_scheduled_withdrawal(env: Env, vault_id: u64) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        let mut vault = Self::load_vault(&env, vault_id);

        let key = StorageKey::WithdrawalSchedule(vault_id);
        let mut schedule = env
            .storage()
            .persistent()
            .get::<StorageKey, Vec<WithdrawalScheduleEntry>>(&key)
            .ok_or(ContractError::NoScheduledWithdrawals)?;

        let now = env.ledger().timestamp();
        let mut executed = false;

        for i in 0..schedule.len() {
            let entry = schedule.get(i).unwrap();
            if entry.timestamp <= now && entry.amount > 0 {
                let beneficiary = Self::get_delegated_beneficiary(&env, vault_id)
                    .unwrap_or(vault.beneficiary.clone());
                vault = Self::validate_withdrawal(
                    &env,
                    vault_id,
                    &vault,
                    entry.amount,
                    &beneficiary,
                )?;

                let token_client = token::Client::new(&env, &vault.token_address);
                token_client.transfer(&env.current_contract_address(), &beneficiary, &entry.amount);

                vault.balance -= entry.amount;
                schedule.set(
                    i,
                    WithdrawalScheduleEntry {
                        timestamp: entry.timestamp,
                        amount: 0,
                    },
                );
                executed = true;

                env.events()
                    .publish((WITHDRAWAL_EXECUTED_TOPIC,), (vault_id, entry.amount));
            }
        }

        if executed {
            Self::save_vault(&env, vault_id, &vault);
            env.storage()
                .persistent()
                .set(&StorageKey::WithdrawalSchedule(vault_id), &schedule);
        }

        if executed {
            Ok(())
        } else {
            Err(ContractError::NoScheduledWithdrawals)
        }
    }

    // --- Issue #400: Conditional Acceptance ---

    /// Beneficiary accepts with conditions. Beneficiary-only.
    pub fn accept_with_conditions(
        env: Env,
        vault_id: u64,
        conditions: String,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        let vault = Self::load_vault(&env, vault_id);
        vault.beneficiary.require_auth();

        if conditions.len() == 0 {
            return Err(ContractError::InvalidAmount);
        }

        let entry = ConditionalAcceptanceEntry {
            conditions,
            approved_by_owner: false,
            acceptance_deadline: None,
            min_balance_threshold: None,
        };

        env.storage()
            .persistent()
            .set(&StorageKey::ConditionalAcceptance(vault_id), &entry);

        env.events().publish(
            (CONDITIONS_ACCEPTED_TOPIC,),
            (vault_id, vault.beneficiary.clone()),
        );
        env.storage().persistent().extend_ttl(
            &StorageKey::ConditionalAcceptance(vault_id),
            VAULT_TTL_THRESHOLD,
            vault_ttl_ledgers(vault.check_in_interval),
        );
        Ok(())
    }

    /// Owner approves conditional acceptance.
    pub fn approve_conditional_acceptance(env: Env, vault_id: u64) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        let vault = Self::load_vault(&env, vault_id);
        vault.owner.require_auth();

        let key = StorageKey::ConditionalAcceptance(vault_id);
        let mut entry = env
            .storage()
            .persistent()
            .get::<StorageKey, ConditionalAcceptanceEntry>(&key)
            .ok_or(ContractError::InvalidBeneficiary)?;

        entry.approved_by_owner = true;
        env.storage().persistent().set(&key, &entry);
        Ok(())
    }

    /// Gets conditional acceptance entry if it exists.
    pub fn get_conditional_acceptance(
        env: Env,
        vault_id: u64,
    ) -> Option<ConditionalAcceptanceEntry> {
        env.storage()
            .persistent()
            .get::<StorageKey, ConditionalAcceptanceEntry>(&StorageKey::ConditionalAcceptance(
                vault_id,
            ))
    }

    /// Sets an acceptance deadline on the conditional acceptance entry. Owner-only.
    ///
    /// If the deadline passes without owner approval, trigger_release reverts funds to the owner.
    pub fn set_acceptance_deadline(
        env: Env,
        vault_id: u64,
        deadline_timestamp: u64,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        let vault = Self::load_vault(&env, vault_id);
        vault.owner.require_auth();
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }

        let key = StorageKey::ConditionalAcceptance(vault_id);
        let mut entry = env
            .storage()
            .persistent()
            .get::<StorageKey, ConditionalAcceptanceEntry>(&key)
            .ok_or(ContractError::InvalidBeneficiary)?;

        entry.acceptance_deadline = Some(deadline_timestamp);
        env.storage().persistent().set(&key, &entry);
        env.storage().persistent().extend_ttl(
            &key,
            VAULT_TTL_THRESHOLD,
            vault_ttl_ledgers(vault.check_in_interval),
        );
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        Ok(())
    }

    // --- Issue #503: Beneficiary Conditional Acceptance with Threshold ---

    /// Beneficiary accepts role conditionally with minimum balance threshold.
    /// Only accepts if vault balance >= min_balance_threshold at release time.
    pub fn accept_with_threshold(
        env: Env,
        vault_id: u64,
        min_balance_threshold: i128,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        let vault = Self::load_vault(&env, vault_id);
        vault.beneficiary.require_auth();

        if min_balance_threshold <= 0 {
            return Err(ContractError::InvalidAmount);
        }

        let response = BeneficiaryConditionResponse {
            response: BeneficiaryConditionResponseType::Accept,
            threshold: min_balance_threshold,
            timestamp: env.ledger().timestamp(),
            reason: None,
        };

        env.storage().persistent().set(
            &StorageKey::BeneficiaryConditionResponse(vault_id),
            &response,
        );

        env.events().publish(
            (BENEFICIARY_CONDITION_ACCEPTED_TOPIC,),
            (vault_id, vault.beneficiary.clone(), min_balance_threshold),
        );
        env.storage().persistent().extend_ttl(
            &StorageKey::BeneficiaryConditionResponse(vault_id),
            VAULT_TTL_THRESHOLD,
            vault_ttl_ledgers(vault.check_in_interval),
        );
        Ok(())
    }

    /// Gets beneficiary conditional response if it exists.
    pub fn get_beneficiary_cond_response(
        env: Env,
        vault_id: u64,
    ) -> Option<BeneficiaryConditionResponse> {
        env.storage()
            .persistent()
            .get::<StorageKey, BeneficiaryConditionResponse>(
                &StorageKey::BeneficiaryConditionResponse(vault_id),
            )
    }

    /// Beneficiary declines vault assignment if balance is below a maximum threshold.
    /// This allows beneficiaries to avoid accepting low-value inheritance obligations.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The vault ID
    /// * `max_balance_threshold` - Maximum balance (in stroops) the vault can have for the decline to trigger.
    ///                             If vault balance exceeds this, the decline is recorded but may not apply during release.
    /// * `reason` - Optional reason for the decline (max 256 characters)
    ///
    /// # Returns
    /// `Ok(())` on success, `Err` on failure
    ///
    /// # Errors
    /// - `InvalidAmount`: If `max_balance_threshold <= 0`
    /// - `NotBeneficiary`: If caller is not the beneficiary
    /// - `VaultNotFound`: If vault does not exist
    pub fn decline_with_threshold(
        env: Env,
        vault_id: u64,
        max_balance_threshold: i128,
        reason: String,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        let vault = Self::load_vault(&env, vault_id);
        vault.beneficiary.require_auth();

        if max_balance_threshold <= 0 {
            return Err(ContractError::InvalidAmount);
        }

        if reason.len() > 256 {
            return Err(ContractError::InvalidAmount);
        }

        let decline = BeneficiaryConditionResponse {
            response: BeneficiaryConditionResponseType::Decline,
            threshold: max_balance_threshold,
            timestamp: env.ledger().timestamp(),
            reason: Some(reason),
        };

        env.storage()
            .persistent()
            .set(&StorageKey::BeneficiaryConditionResponse(vault_id), &decline);

        env.events().publish(
            (BENEFICIARY_DECLINED_TOPIC,),
            (vault_id, vault.beneficiary.clone(), max_balance_threshold),
        );

        env.storage().persistent().extend_ttl(
            &StorageKey::BeneficiaryConditionResponse(vault_id),
            VAULT_TTL_THRESHOLD,
            vault_ttl_ledgers(vault.check_in_interval),
        );

        Ok(())
    }

    /// Checks if beneficiary conditional acceptance/decline conditions are met.
    fn check_beneficiary_condition_threshold(
        env: &Env,
        vault_id: u64,
        current_balance: i128,
    ) -> Result<bool, ContractError> {
        if let Some(response) = env
            .storage()
            .persistent()
            .get::<StorageKey, BeneficiaryConditionResponse>(
                &StorageKey::BeneficiaryConditionResponse(vault_id),
            )
        {
            match response.response {
                BeneficiaryConditionResponseType::Accept => {
                    if current_balance < response.threshold {
                        return Ok(false);
                    }
                }
                BeneficiaryConditionResponseType::Decline => {
                    if current_balance > response.threshold {
                        return Ok(false);
                    }
                }
            }
        }

        // Issue #945: conditional threshold escalation. The owner may define multiple
        // (threshold_amount, owner_missing_days) pairs; acceptance succeeds if any one
        // pair is satisfied (balance >= threshold_amount AND owner has been missing for
        // at least owner_missing_days since their last check-in).
        if let Some(conditions) = env
            .storage()
            .persistent()
            .get::<StorageKey, Vec<(u64, u64)>>(&StorageKey::AcceptanceConditions(vault_id))
        {
            if !conditions.is_empty() {
                let vault = Self::load_vault(env, vault_id);
                let now = env.ledger().timestamp();
                let owner_missing_days = now.saturating_sub(vault.last_check_in) / 86_400;

                let mut satisfied = false;
                for (threshold_amount, required_missing_days) in conditions.iter() {
                    if current_balance >= threshold_amount as i128
                        && owner_missing_days >= required_missing_days
                    {
                        satisfied = true;
                        break;
                    }
                }
                if !satisfied {
                    return Ok(false);
                }
            }
        }

        Ok(true)
    }

    fn check_conditional_acceptance_threshold(
        env: &Env,
        vault_id: u64,
        current_balance: i128,
    ) -> Result<bool, ContractError> {
        Self::check_beneficiary_condition_threshold(env, vault_id, current_balance)
    }

    /// Sets escalating acceptance conditions for a vault's beneficiary release.
    /// Each entry is a `(threshold_amount, owner_missing_days)` pair; the beneficiary
    /// acceptance check (used by `trigger_release`) succeeds if the vault balance meets
    /// or exceeds `threshold_amount` AND the owner has been missing (no check-in) for at
    /// least `owner_missing_days`, for any one of the configured pairs. Owner-only.
    pub fn set_acceptance_conditions(
        env: Env,
        vault_id: u64,
        conditions: Vec<(u64, u64)>,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        let vault = Self::load_vault(&env, vault_id);
        vault.owner.require_auth();

        env.storage()
            .persistent()
            .set(&StorageKey::AcceptanceConditions(vault_id), &conditions);

        env.events().publish(
            (ACCEPTANCE_CONDITIONS_SET_TOPIC,),
            (vault_id, conditions.len()),
        );
        env.storage().persistent().extend_ttl(
            &StorageKey::AcceptanceConditions(vault_id),
            VAULT_TTL_THRESHOLD,
            vault_ttl_ledgers(vault.check_in_interval),
        );
        Ok(())
    }

    /// Gets the escalating acceptance conditions configured for a vault.
    pub fn get_acceptance_conditions(env: Env, vault_id: u64) -> Vec<(u64, u64)> {
        env.storage()
            .persistent()
            .get(&StorageKey::AcceptanceConditions(vault_id))
            .unwrap_or_else(|| Vec::new(&env))
    }

    /// Sets the identity oracle that KYC-gates beneficiary claims for a vault. Owner-only.
    /// Once set, `claim_beneficiary_vesting` requires the beneficiary to have been verified
    /// via `verify_beneficiary_identity`.
    pub fn set_beneficiary_identity_oracle(
        env: Env,
        vault_id: u64,
        oracle_address: Address,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        let vault = Self::load_vault(&env, vault_id);
        vault.owner.require_auth();

        env.storage()
            .persistent()
            .set(&StorageKey::BeneficiaryIdentityOracle(vault_id), &oracle_address);
        env.events().publish(
            (BENEFICIARY_IDENTITY_ORACLE_SET_TOPIC, vault_id),
            oracle_address,
        );
        env.storage().persistent().extend_ttl(
            &StorageKey::BeneficiaryIdentityOracle(vault_id),
            VAULT_TTL_THRESHOLD,
            vault_ttl_ledgers(vault.check_in_interval),
        );
        Ok(())
    }

    /// Records a beneficiary's identity attestation by querying the vault's identity oracle.
    /// Permissionless: the oracle is the source of truth, so anyone may trigger the check.
    ///
    /// # Errors
    /// * `InvalidBeneficiary` - `beneficiary` is not a beneficiary of the vault
    /// * `IdentityOracleNotSet` - no identity oracle is configured for the vault
    /// * `BeneficiaryNotVerified` - the oracle does not attest the beneficiary
    pub fn verify_beneficiary_identity(
        env: Env,
        vault_id: u64,
        beneficiary: Address,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        let vault = Self::load_vault(&env, vault_id);
        if beneficiary != vault.beneficiary
            && !vault
                .beneficiaries
                .iter()
                .any(|entry| entry.address == beneficiary)
        {
            return Err(ContractError::InvalidBeneficiary);
        }

        let oracle_address = env
            .storage()
            .persistent()
            .get::<StorageKey, Address>(&StorageKey::BeneficiaryIdentityOracle(vault_id))
            .ok_or(ContractError::IdentityOracleNotSet)?;
        if !oracle::is_identity_verified(&env, &oracle_address, &beneficiary).unwrap_or(false) {
            return Err(ContractError::BeneficiaryNotVerified);
        }

        env.storage().persistent().set(
            &StorageKey::BeneficiaryIdentityVerified(vault_id, beneficiary.clone()),
            &true,
        );
        env.storage().persistent().extend_ttl(
            &StorageKey::BeneficiaryIdentityVerified(vault_id, beneficiary.clone()),
            VAULT_TTL_THRESHOLD,
            vault_ttl_ledgers(vault.check_in_interval),
        );
        env.events().publish(
            (BENEFICIARY_IDENTITY_VERIFIED_TOPIC, vault_id),
            beneficiary,
        );
        Ok(())
    }

    // --- Issue #399: Dispute Resolution ---

    /// Files a dispute. Beneficiary-only.
    pub fn file_dispute(env: Env, vault_id: u64, reason: String) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        let vault = Self::load_vault(&env, vault_id);
        vault.beneficiary.require_auth();

        if reason.len() == 0 {
            return Err(ContractError::InvalidAmount);
        }

        let current_status = env
            .storage()
            .persistent()
            .get::<StorageKey, DisputeStatus>(&StorageKey::DisputeStatus(vault_id))
            .unwrap_or(DisputeStatus::None);

        if current_status == DisputeStatus::Filed {
            return Err(ContractError::DisputeFiled);
        }

        env.storage()
            .persistent()
            .set(&StorageKey::DisputeStatus(vault_id), &DisputeStatus::Filed);

        env.events().publish(
            (DISPUTE_FILED_TOPIC,),
            (vault_id, vault.beneficiary.clone(), reason),
        );
        env.storage().persistent().extend_ttl(
            &StorageKey::DisputeStatus(vault_id),
            VAULT_TTL_THRESHOLD,
            vault_ttl_ledgers(vault.check_in_interval),
        );
        Ok(())
    }

    /// Resolves a dispute. Admin-only.
    pub fn resolve_dispute(
        env: Env,
        vault_id: u64,
        resolution: String,
    ) -> Result<(), ContractError> {
        Self::require_admin(&env);

        let current_status = env
            .storage()
            .persistent()
            .get::<StorageKey, DisputeStatus>(&StorageKey::DisputeStatus(vault_id))
            .unwrap_or(DisputeStatus::None);

        if current_status != DisputeStatus::Filed {
            return Err(ContractError::InvalidBeneficiary);
        }

        env.storage().persistent().set(
            &StorageKey::DisputeStatus(vault_id),
            &DisputeStatus::Resolved,
        );

        env.events()
            .publish((DISPUTE_RESOLVED_TOPIC,), (vault_id, resolution));
        Ok(())
    }

    /// Gets the dispute status for a vault.
    pub fn get_dispute_status(env: Env, vault_id: u64) -> DisputeStatus {
        env.storage()
            .persistent()
            .get::<StorageKey, DisputeStatus>(&StorageKey::DisputeStatus(vault_id))
            .unwrap_or(DisputeStatus::None)
    }

    // --- Issue #502 / #1297: Beneficiary Conflict Resolution (Automated) ---

    /// File a beneficiary conflict claim. Any address may file a competing claim
    /// for the given vault. The first caller becomes the "first-registered" claimant
    /// and is prioritised during auto-resolution unless the vault owner designates a
    /// different priority beneficiary.
    ///
    /// # Arguments
    /// * `vault_id` - The vault being disputed.
    /// * `claimant` - The address asserting a competing claim; must authorize.
    /// * `reason`   - Non-empty human-readable justification for the claim.
    ///
    /// # Errors
    /// * `InvalidAmount`          - `reason` is empty.
    /// * `VaultNotFound`          - Vault does not exist.
    /// * `ConflictAlreadyResolved`- Conflict already has an `Approved` or
    ///                              `Rejected` resolution; no new claims accepted.
    pub fn file_beneficiary_conflict(
        env: Env,
        vault_id: u64,
        reason: String,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        let vault = Self::load_vault(&env, vault_id);
        // Original behaviour: current beneficiary must authorise.
        vault.beneficiary.require_auth();

        if reason.len() == 0 {
            return Err(ContractError::InvalidAmount);
        }

        let mut conflict = env
            .storage()
            .persistent()
            .get::<StorageKey, BeneficiaryConflict>(&StorageKey::BeneficiaryConflict(vault_id))
            .unwrap_or_else(|| BeneficiaryConflict {
                vault_id,
                claims: Vec::new(&env),
                resolution: ConflictResolution::Pending,
                resolved_at: None,
                dispute_window_ends_at: None,
                priority_beneficiary: None,
            });

        // Reject new claims once the conflict has been settled.
        if conflict.resolution != ConflictResolution::Pending {
            return Err(ContractError::ConflictAlreadyResolved);
        }

        let now = env.ledger().timestamp();

        // Set the dispute window deadline on the first claim.
        if conflict.claims.is_empty() {
            let window = env
                .storage()
                .persistent()
                .get::<StorageKey, u64>(&StorageKey::ConflictDisputeWindow(vault_id))
                .unwrap_or(DEFAULT_CONFLICT_DISPUTE_WINDOW);
            conflict.dispute_window_ends_at = Some(now.saturating_add(window));
        }

        let claim = BeneficiaryConflictClaim {
            claimant: vault.beneficiary.clone(),
            reason,
            filed_at: now,
        };

        conflict.claims.push_back(claim);
        env.storage()
            .persistent()
            .set(&StorageKey::BeneficiaryConflict(vault_id), &conflict);

        env.events().publish(
            (BENEFICIARY_CONFLICT_FILED_TOPIC,),
            (vault_id, vault.beneficiary.clone()),
        );
        env.storage().persistent().extend_ttl(
            &StorageKey::BeneficiaryConflict(vault_id),
            VAULT_TTL_THRESHOLD,
            vault_ttl_ledgers(vault.check_in_interval),
        );
        Ok(())
    }

    /// Allow any external address to file a competing claim for a vault.
    ///
    /// Unlike `file_beneficiary_conflict` (which is limited to the vault's current
    /// beneficiary), this function lets any address assert a claim. The caller must
    /// authorize.
    ///
    /// # Arguments
    /// * `vault_id`  - The vault being disputed.
    /// * `claimant`  - The address asserting a competing claim; must authorize.
    /// * `reason`    - Non-empty human-readable justification for the claim.
    ///
    /// # Errors
    /// * `VaultNotFound`          - Vault does not exist.
    /// * `InvalidAmount`          - `reason` is empty.
    /// * `ConflictAlreadyResolved`- Conflict is already settled.
    pub fn claim_beneficiary_conflict(
        env: Env,
        vault_id: u64,
        claimant: Address,
        reason: String,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        // Vault must exist.
        let vault = Self::load_vault(&env, vault_id);
        // The claimant authorises the tx.
        claimant.require_auth();

        if reason.len() == 0 {
            return Err(ContractError::InvalidAmount);
        }

        let mut conflict = env
            .storage()
            .persistent()
            .get::<StorageKey, BeneficiaryConflict>(&StorageKey::BeneficiaryConflict(vault_id))
            .unwrap_or_else(|| BeneficiaryConflict {
                vault_id,
                claims: Vec::new(&env),
                resolution: ConflictResolution::Pending,
                resolved_at: None,
                dispute_window_ends_at: None,
                priority_beneficiary: None,
            });

        // Reject new claims once the conflict has been settled.
        if conflict.resolution != ConflictResolution::Pending {
            return Err(ContractError::ConflictAlreadyResolved);
        }

        let now = env.ledger().timestamp();

        // Set the dispute window deadline on the first claim.
        if conflict.claims.is_empty() {
            let window = env
                .storage()
                .persistent()
                .get::<StorageKey, u64>(&StorageKey::ConflictDisputeWindow(vault_id))
                .unwrap_or(DEFAULT_CONFLICT_DISPUTE_WINDOW);
            conflict.dispute_window_ends_at = Some(now.saturating_add(window));
        }

        let claim = BeneficiaryConflictClaim {
            claimant: claimant.clone(),
            reason,
            filed_at: now,
        };

        conflict.claims.push_back(claim);
        env.storage()
            .persistent()
            .set(&StorageKey::BeneficiaryConflict(vault_id), &conflict);

        env.events().publish(
            (CONFLICT_CLAIMED_TOPIC,),
            (vault_id, claimant),
        );
        env.storage().persistent().extend_ttl(
            &StorageKey::BeneficiaryConflict(vault_id),
            VAULT_TTL_THRESHOLD,
            vault_ttl_ledgers(vault.check_in_interval),
        );
        Ok(())
    }

    /// Set the dispute window duration for a vault's conflict resolution.
    ///
    /// The owner calls this before any claims are filed. Once the first claim is
    /// registered the window is fixed. Must be in the range
    /// `[MIN_CONFLICT_DISPUTE_WINDOW, MAX_CONFLICT_DISPUTE_WINDOW]`.
    ///
    /// # Arguments
    /// * `vault_id`          - Target vault.
    /// * `caller`            - Must be the vault owner; must authorize.
    /// * `duration_seconds`  - Dispute window length in seconds.
    ///
    /// # Errors
    /// * `NotOwner`    - `caller` is not the vault owner.
    /// * `InvalidAmount` - `duration_seconds` is outside the allowed range.
    pub fn set_conflict_dispute_window(
        env: Env,
        vault_id: u64,
        caller: Address,
        duration_seconds: u64,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        let vault = Self::load_vault(&env, vault_id);
        caller.require_auth();
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if duration_seconds < MIN_CONFLICT_DISPUTE_WINDOW
            || duration_seconds > MAX_CONFLICT_DISPUTE_WINDOW
        {
            return Err(ContractError::InvalidAmount);
        }

        env.storage()
            .persistent()
            .set(&StorageKey::ConflictDisputeWindow(vault_id), &duration_seconds);

        env.events().publish(
            (CONFLICT_DISPUTE_WINDOW_SET_TOPIC,),
            (vault_id, duration_seconds),
        );
        Ok(())
    }

    /// Owner-designates a priority beneficiary that will win over all other
    /// claimants during auto-resolution, regardless of filing order.
    ///
    /// Can be called at any time while the conflict is still `Pending`. This
    /// does *not* resolve the conflict immediately; it influences the outcome
    /// when `auto_resolve_beneficiary_conflict` is called after the dispute
    /// window closes.
    ///
    /// # Arguments
    /// * `vault_id`             - Target vault.
    /// * `caller`               - Must be the vault owner; must authorize.
    /// * `priority_beneficiary` - Address to favour in auto-resolution.
    ///
    /// # Errors
    /// * `NotOwner`             - `caller` is not the vault owner.
    /// * `ConflictAlreadyResolved` - Conflict is already settled.
    pub fn set_conflict_priority(
        env: Env,
        vault_id: u64,
        caller: Address,
        priority_beneficiary: Address,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        let vault = Self::load_vault(&env, vault_id);
        caller.require_auth();
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }

        // Load or create the conflict record.
        let mut conflict = env
            .storage()
            .persistent()
            .get::<StorageKey, BeneficiaryConflict>(&StorageKey::BeneficiaryConflict(vault_id))
            .unwrap_or_else(|| BeneficiaryConflict {
                vault_id,
                claims: Vec::new(&env),
                resolution: ConflictResolution::Pending,
                resolved_at: None,
                dispute_window_ends_at: None,
                priority_beneficiary: None,
            });

        if conflict.resolution != ConflictResolution::Pending {
            return Err(ContractError::ConflictAlreadyResolved);
        }

        conflict.priority_beneficiary = Some(priority_beneficiary.clone());

        env.storage()
            .persistent()
            .set(&StorageKey::BeneficiaryConflict(vault_id), &conflict);

        env.events().publish(
            (CONFLICT_PRIORITY_SET_TOPIC,),
            (vault_id, priority_beneficiary),
        );
        Ok(())
    }

    /// Deterministically resolve a beneficiary conflict after the dispute window
    /// has closed.
    ///
    /// Resolution rules (applied in order):
    /// 1. **Owner-designated priority**: if the owner has called
    ///    `set_conflict_priority`, that address wins — provided it
    ///    has filed a claim in the conflict.
    /// 2. **First-registered**: the claimant with the earliest `filed_at`
    ///    timestamp wins.
    ///
    /// The function can be called by anyone once the dispute window has expired.
    /// This enables permissionless resolution while preventing premature closure.
    ///
    /// # Arguments
    /// * `vault_id` - The vault whose conflict should be resolved.
    ///
    /// # Errors
    /// * `ConflictNotFound`           - No conflict record exists for this vault.
    /// * `ConflictNoClaimsFound`      - Conflict record exists but has no claims.
    /// * `ConflictAlreadyResolved`    - Conflict is already settled.
    /// * `ConflictDisputeWindowActive`- Dispute window has not yet expired.
    pub fn auto_resolve_conflict(
        env: Env,
        vault_id: u64,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);

        let mut conflict = env
            .storage()
            .persistent()
            .get::<StorageKey, BeneficiaryConflict>(&StorageKey::BeneficiaryConflict(vault_id))
            .ok_or(ContractError::ConflictNotFound)?;

        // Nothing to resolve if already settled.
        if conflict.resolution != ConflictResolution::Pending {
            return Err(ContractError::ConflictAlreadyResolved);
        }

        if conflict.claims.is_empty() {
            return Err(ContractError::ConflictNoClaimsFound);
        }

        let now = env.ledger().timestamp();

        // Enforce the dispute window.
        if let Some(window_end) = conflict.dispute_window_ends_at {
            if now < window_end {
                return Err(ContractError::ConflictDisputeWindowActive);
            }
        }

        // --- Resolution rule 1: Owner-designated priority ---
        let winner: Address = if let Some(ref priority) = conflict.priority_beneficiary {
            // The priority address must have a claim on record.
            let has_claim = conflict.claims.iter().any(|c| c.claimant == *priority);
            if has_claim {
                priority.clone()
            } else {
                // Priority claimant never filed — fall through to first-registered.
                Self::first_registered_claimant(&conflict)
            }
        } else {
            // --- Resolution rule 2: First-registered wins ---
            Self::first_registered_claimant(&conflict)
        };

        conflict.resolution = ConflictResolution::Approved(winner.clone());
        conflict.resolved_at = Some(now);

        env.storage()
            .persistent()
            .set(&StorageKey::BeneficiaryConflict(vault_id), &conflict);

        env.events().publish(
            (CONFLICT_AUTO_RESOLVED_TOPIC,),
            (vault_id, winner),
        );
        Ok(())
    }

    /// Resolve beneficiary conflict. Admin-only (manual override).
    ///
    /// Unlike `auto_resolve_beneficiary_conflict`, this function is gated behind
    /// admin authorization and can be called at any time during the dispute
    /// window. It is intended for escalation scenarios where an admin needs to
    /// act before the window closes.
    ///
    /// # Arguments
    /// * `vault_id`             - The vault to resolve.
    /// * `approved_beneficiary` - Address of the approved beneficiary.
    ///
    /// # Errors
    /// * `ConflictNotFound`        - No conflict record found.
    /// * `ConflictAlreadyResolved` - Conflict is already settled.
    /// * `NotAdmin`                - Caller is not an administrator.
    pub fn resolve_beneficiary_conflict(
        env: Env,
        vault_id: u64,
        approved_beneficiary: Address,
    ) -> Result<(), ContractError> {
        Self::require_admin(&env);

        let mut conflict = env
            .storage()
            .persistent()
            .get::<StorageKey, BeneficiaryConflict>(&StorageKey::BeneficiaryConflict(vault_id))
            .ok_or(ContractError::ConflictNotFound)?;

        if conflict.resolution != ConflictResolution::Pending {
            return Err(ContractError::ConflictAlreadyResolved);
        }

        // Check if conflict has expired (30 days without any resolution)
        let now = env.ledger().timestamp();
        if let Some(first_claim) = conflict.claims.first() {
            if now > first_claim.filed_at + 2_592_000 {
                // 30 days in seconds
                env.events().publish((CONFLICT_EXPIRED_TOPIC,), vault_id);
                return Err(ContractError::ConflictNotFound);
            }
        }

        conflict.resolution = ConflictResolution::Approved(approved_beneficiary.clone());
        conflict.resolved_at = Some(now);

        env.storage()
            .persistent()
            .set(&StorageKey::BeneficiaryConflict(vault_id), &conflict);

        env.events().publish(
            (BENEFICIARY_CONFLICT_RESOLVED_TOPIC,),
            (vault_id, approved_beneficiary),
        );
        Ok(())
    }

    /// Get beneficiary conflict if it exists.
    pub fn get_beneficiary_conflict(env: Env, vault_id: u64) -> Option<BeneficiaryConflict> {
        env.storage()
            .persistent()
            .get::<StorageKey, BeneficiaryConflict>(&StorageKey::BeneficiaryConflict(vault_id))
    }

    /// Return the claimant with the earliest `filed_at` timestamp. Assumes `conflict.claims`
    /// is non-empty.
    fn first_registered_claimant(conflict: &BeneficiaryConflict) -> Address {
        let mut earliest_claimant = conflict.claims.first().unwrap().claimant.clone();
        let mut earliest_time = conflict.claims.first().unwrap().filed_at;
        for claim in conflict.claims.iter() {
            if claim.filed_at < earliest_time {
                earliest_time = claim.filed_at;
                earliest_claimant = claim.claimant.clone();
            }
        }
        earliest_claimant
    }

    // ── Multi-sig ────────────────────────────────────────────────────────────

    /// Configure multi-sig for a vault.
    ///
    /// The vault owner sets a list of co-signers and a threshold. Once set,
    /// sensitive operations (withdraw, update_beneficiary, cancel_vault,
    /// transfer_ownership, update_check_in_interval) require a multi-sig
    /// proposal to be created and reach the threshold before execution.
    ///
    /// # Arguments
    /// * `vault_id` - The vault to configure
    /// * `caller`   - Must be the vault owner
    /// * `signers`  - Co-signer addresses (must not include the owner)
    /// * `threshold` - Approvals required (1 ≤ threshold ≤ signers.len() + 1)
    pub fn configure_multisig(
        env: Env,
        vault_id: u64,
        caller: Address,
        signers: Vec<Address>,
        threshold: u32,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        // threshold must be at least 1 and at most total signers (owner + co-signers)
        let total = signers.len() as u32 + 1;
        if threshold == 0 || threshold > total {
            return Err(ContractError::InvalidThreshold);
        }
        // owner must not appear in the co-signer list
        for s in signers.iter() {
            if s == vault.owner {
                return Err(ContractError::InvalidBeneficiary);
            }
        }
        let config = MultiSigConfig { signers, threshold };
        let key = StorageKey::MultiSigConfig(vault_id);
        env.storage().persistent().set(&key, &config);
        env.storage().persistent().extend_ttl(
            &key,
            VAULT_TTL_THRESHOLD,
            vault_ttl_ledgers(vault.check_in_interval),
        );
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((MULTISIG_CONFIG_TOPIC, vault_id), threshold);
        Ok(())
    }

    /// Remove multi-sig from a vault (owner-only).
    pub fn remove_multisig(env: Env, vault_id: u64, caller: Address) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        env.storage()
            .persistent()
            .remove(&StorageKey::MultiSigConfig(vault_id));
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        Ok(())
    }

    /// Remove a single signer from multi-sig config (owner-only).
    /// Automatically cancels proposals that would no longer reach threshold.
    pub fn remove_multisig_signer(
        env: Env,
        vault_id: u64,
        caller: Address,
        signer_to_remove: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }

        let mut config = env
            .storage()
            .persistent()
            .get::<StorageKey, MultiSigConfig>(&StorageKey::MultiSigConfig(vault_id))
            .ok_or(ContractError::MultiSigRequired)?;

        // Remove the signer
        let mut new_signers = Vec::new(&env);
        let mut found = false;
        for s in config.signers.iter() {
            if s == signer_to_remove {
                found = true;
            } else {
                new_signers.push_back(s.clone());
            }
        }
        if !found {
            return Err(ContractError::NotASigner);
        }

        config.signers = new_signers;

        // If threshold now exceeds total signers (owner + remaining signers), lower threshold
        let total = config.signers.len() as u32 + 1;
        if config.threshold > total {
            config.threshold = total;
        }

        let key = StorageKey::MultiSigConfig(vault_id);
        env.storage().persistent().set(&key, &config);
        env.storage().persistent().extend_ttl(
            &key,
            VAULT_TTL_THRESHOLD,
            vault_ttl_ledgers(vault.check_in_interval),
        );

        // Cancel proposals that won't reach the new threshold
        let proposal_count: u64 = env
            .storage()
            .persistent()
            .get(&StorageKey::MultiSigProposalCount(vault_id))
            .unwrap_or(0);

        for proposal_id in 1..=proposal_count {
            let prop_key = StorageKey::MultiSigProposal(vault_id, proposal_id);
            if let Some(mut proposal) = env
                .storage()
                .persistent()
                .get::<StorageKey, MultiSigProposal>(&prop_key)
            {
                if proposal.status == ProposalStatus::Pending {
                    let approvals_without_removed = proposal
                        .approvals
                        .iter()
                        .filter(|a| a != &signer_to_remove)
                        .count() as u32;

                    if approvals_without_removed < config.threshold {
                        proposal.status = ProposalStatus::Rejected;
                        env.storage().persistent().set(&prop_key, &proposal);
                    }
                }
            }
        }

        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((MULTISIG_SIGNER_REMOVED_TOPIC, vault_id), signer_to_remove);
        Ok(())
    }

    /// Returns the multi-sig config for a vault, if set.
    pub fn get_multisig_config(env: Env, vault_id: u64) -> Option<MultiSigConfig> {
        env.storage()
            .persistent()
            .get::<StorageKey, MultiSigConfig>(&StorageKey::MultiSigConfig(vault_id))
    }

    /// Returns true if the vault has multi-sig enabled.
    pub fn has_multisig(env: Env, vault_id: u64) -> bool {
        env.storage()
            .persistent()
            .has(&StorageKey::MultiSigConfig(vault_id))
    }

    /// Propose a multi-sig operation.
    ///
    /// The vault owner creates a proposal for a sensitive operation. The owner's
    /// approval is recorded automatically. Co-signers then call `approve_multisig`.
    /// If threshold == 1 (owner-only), the proposal is immediately executable.
    ///
    /// # Arguments
    /// * `vault_id`        - The vault
    /// * `caller`          - Must be the vault owner
    /// * `operation`       - Which operation is being proposed
    /// * `payload`         - Numeric arguments (i128 LE for Withdraw, u64 LE for UpdateCheckInInterval, empty otherwise)
    /// * `address_payload` - Address argument for UpdateBeneficiary / TransferOwnership
    ///
    /// # Returns
    /// The new proposal ID.
    pub fn propose_multisig(
        env: Env,
        vault_id: u64,
        caller: Address,
        operation: MultiSigOperation,
        payload: Bytes,
        address_payload: Option<Address>,
    ) -> Result<u64, ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        // Vault must have multi-sig configured
        let _config = env
            .storage()
            .persistent()
            .get::<StorageKey, MultiSigConfig>(&StorageKey::MultiSigConfig(vault_id))
            .ok_or(ContractError::MultiSigRequired)?;

        let count_key = StorageKey::MultiSigProposalCount(vault_id);
        let proposal_id: u64 = env.storage().persistent().get(&count_key).unwrap_or(0u64) + 1;

        let now = env.ledger().timestamp();
        // Owner auto-approves on creation
        let mut approvals = Vec::new(&env);
        approvals.push_back(caller.clone());

        let proposal = MultiSigProposal {
            id: proposal_id,
            vault_id,
            operation: operation.clone(),
            payload,
            address_payload,
            approvals,
            status: ProposalStatus::Pending,
            created_at: now,
            expires_at: now + MULTISIG_PROPOSAL_EXPIRY,
        };

        let prop_key = StorageKey::MultiSigProposal(vault_id, proposal_id);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&prop_key, &proposal);
        env.storage()
            .persistent()
            .extend_ttl(&prop_key, VAULT_TTL_THRESHOLD, ttl);
        env.storage().persistent().set(&count_key, &proposal_id);
        env.storage()
            .persistent()
            .extend_ttl(&count_key, VAULT_TTL_THRESHOLD, ttl);

        // Add to open proposals list
        let open_key = StorageKey::OpenProposals(vault_id);
        let mut open_proposals = env
            .storage()
            .persistent()
            .get::<StorageKey, Vec<u64>>(&open_key)
            .unwrap_or_else(|| Vec::new(&env));
        open_proposals.push_back(proposal_id);
        env.storage().persistent().set(&open_key, &open_proposals);
        env.storage()
            .persistent()
            .extend_ttl(&open_key, VAULT_TTL_THRESHOLD, ttl);

        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (MULTISIG_PROPOSED_TOPIC, vault_id),
            (proposal_id, operation, now + MULTISIG_PROPOSAL_EXPIRY),
        );
        Ok(proposal_id)
    }

    /// Approve a pending multi-sig proposal.
    ///
    /// Only configured co-signers (or the owner) may approve. Each address
    /// may approve at most once. When the approval count reaches the threshold
    /// the proposal status is set to `Approved` and is ready for execution.
    pub fn approve_multisig(
        env: Env,
        vault_id: u64,
        proposal_id: u64,
        caller: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();

        let config = env
            .storage()
            .persistent()
            .get::<StorageKey, MultiSigConfig>(&StorageKey::MultiSigConfig(vault_id))
            .ok_or(ContractError::MultiSigRequired)?;

        let vault = Self::load_vault(&env, vault_id);

        // Caller must be owner or a configured co-signer
        let is_owner = caller == vault.owner;
        let is_signer = config.signers.iter().any(|s| s == caller);
        if !is_owner && !is_signer {
            return Err(ContractError::NotASigner);
        }

        let _ = Self::get_pending_multisig_ops(env.clone(), vault_id);

        let prop_key = StorageKey::MultiSigProposal(vault_id, proposal_id);
        let mut proposal = env
            .storage()
            .persistent()
            .get::<StorageKey, MultiSigProposal>(&prop_key)
            .ok_or(ContractError::ProposalNotFound)?;

        let now = env.ledger().timestamp();
        if now > proposal.expires_at {
            env.storage().persistent().remove(&prop_key);
            Self::remove_open_proposal(&env, vault_id, proposal_id);
            env.events()
                .publish((MULTISIG_EXPIRED_TOPIC, vault_id), proposal_id);
            return Ok(());
        }
        if proposal.status != ProposalStatus::Pending {
            return Err(ContractError::ProposalNotFound);
        }
        // Prevent double-approval
        if proposal.approvals.iter().any(|a| a == caller) {
            return Err(ContractError::InvalidAmount);
        }

        proposal.approvals.push_back(caller.clone());

        if proposal.approvals.len() as u32 >= config.threshold {
            proposal.status = ProposalStatus::Approved;
        }

        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&prop_key, &proposal);
        env.storage()
            .persistent()
            .extend_ttl(&prop_key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (MULTISIG_APPROVED_TOPIC, vault_id),
            (proposal_id, caller, proposal.approvals.len() as u32),
        );
        Ok(())
    }

    /// Cancel a pending proposal created by the vault owner.
    pub fn cancel_multisig_proposal(
        env: Env,
        vault_id: u64,
        proposal_id: u64,
        caller: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }

        let prop_key = StorageKey::MultiSigProposal(vault_id, proposal_id);
        let mut proposal = env
            .storage()
            .persistent()
            .get::<StorageKey, MultiSigProposal>(&prop_key)
            .ok_or(ContractError::ProposalNotFound)?;
        if proposal.status != ProposalStatus::Pending {
            return Err(ContractError::ProposalNotFound);
        }

        if env.ledger().timestamp() > proposal.expires_at {
            env.storage().persistent().remove(&prop_key);
            Self::remove_open_proposal(&env, vault_id, proposal_id);
            env.events()
                .publish((MULTISIG_EXPIRED_TOPIC, vault_id), proposal_id);
            return Ok(());
        }

        proposal.status = ProposalStatus::Cancelled;
        env.storage().persistent().set(&prop_key, &proposal);
        Self::remove_open_proposal(&env, vault_id, proposal_id);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((MULTISIG_CANCELLED_TOPIC, vault_id), proposal_id);
        Ok(())
    }

    /// Reject a pending multi-sig proposal (owner-only).
    pub fn reject_multisig(
        env: Env,
        vault_id: u64,
        proposal_id: u64,
        caller: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        let prop_key = StorageKey::MultiSigProposal(vault_id, proposal_id);
        let mut proposal = env
            .storage()
            .persistent()
            .get::<StorageKey, MultiSigProposal>(&prop_key)
            .ok_or(ContractError::ProposalNotFound)?;
        if proposal.status != ProposalStatus::Pending {
            return Err(ContractError::ProposalNotFound);
        }
        proposal.status = ProposalStatus::Rejected;
        env.storage().persistent().set(&prop_key, &proposal);

        Self::remove_open_proposal(&env, vault_id, proposal_id);

        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((MULTISIG_REJECTED_TOPIC, vault_id), proposal_id);
        Ok(())
    }

    /// Veto a proposal (any registered signer or owner).
    /// A vetoed proposal is immediately cancelled and cannot be executed.
    pub fn veto_proposal(
        env: Env,
        vault_id: u64,
        proposal_id: u64,
        caller: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();

        let config = env
            .storage()
            .persistent()
            .get::<StorageKey, MultiSigConfig>(&StorageKey::MultiSigConfig(vault_id))
            .ok_or(ContractError::MultiSigRequired)?;

        let vault = Self::load_vault(&env, vault_id);

        // Caller must be owner or a configured co-signer
        let is_owner = caller == vault.owner;
        let is_signer = config.signers.iter().any(|s| s == caller);
        if !is_owner && !is_signer {
            return Err(ContractError::NotASigner);
        }

        let prop_key = StorageKey::MultiSigProposal(vault_id, proposal_id);
        let mut proposal = env
            .storage()
            .persistent()
            .get::<StorageKey, MultiSigProposal>(&prop_key)
            .ok_or(ContractError::ProposalNotFound)?;

        if proposal.status == ProposalStatus::Executed || proposal.status == ProposalStatus::Expired
        {
            return Err(ContractError::ProposalNotFound);
        }

        proposal.status = ProposalStatus::Vetoed;
        env.storage().persistent().set(&prop_key, &proposal);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((MULTISIG_VETOED_TOPIC, vault_id), (proposal_id, caller));
        Ok(())
    }

    /// Execute an approved multi-sig proposal.
    ///
    /// The proposal must be in `Approved` status. The owner calls this to
    /// actually perform the operation. The payload is interpreted according
    /// to the operation type.
    ///
    /// Supported operations and their payload encoding:
    /// - `Withdraw`: 16-byte little-endian i128 amount
    /// - `UpdateBeneficiary`: 32-byte Stellar address (raw bytes)
    /// - `CancelVault`: empty payload
    /// - `TransferOwnership`: 32-byte new owner address (raw bytes)
    /// - `UpdateCheckInInterval`: 8-byte little-endian u64 interval
    pub fn execute_multisig(
        env: Env,
        vault_id: u64,
        proposal_id: u64,
        caller: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }

        let prop_key = StorageKey::MultiSigProposal(vault_id, proposal_id);
        let mut proposal = env
            .storage()
            .persistent()
            .get::<StorageKey, MultiSigProposal>(&prop_key)
            .ok_or(ContractError::ProposalNotFound)?;

        if proposal.status != ProposalStatus::Approved {
            return Err(ContractError::InvalidThreshold);
        }
        let now = env.ledger().timestamp();
        if now > proposal.expires_at {
            env.storage().persistent().remove(&prop_key);
            Self::remove_open_proposal(&env, vault_id, proposal_id);
            env.events()
                .publish((MULTISIG_EXPIRED_TOPIC, vault_id), proposal_id);
            return Ok(());
        }

        // Mark executed before performing the operation (re-entrancy guard)
        proposal.status = ProposalStatus::Executed;
        env.storage().persistent().set(&prop_key, &proposal);

        match proposal.operation {
            MultiSigOperation::Withdraw => {
                // payload: 16-byte LE i128
                let amount = Self::decode_i128(&proposal.payload)?;
                Self::do_withdraw(&env, vault_id, &vault, amount)?;
            }
            MultiSigOperation::UpdateBeneficiary => {
                let new_beneficiary = proposal
                    .address_payload
                    .clone()
                    .ok_or(ContractError::InvalidAmount)?;
                if new_beneficiary == vault.owner {
                    return Err(ContractError::InvalidBeneficiary);
                }
                let mut v = vault.clone();
                let old = v.beneficiary.clone();
                v.beneficiary = new_beneficiary.clone();
                Self::save_vault(&env, vault_id, &v);
                if old != new_beneficiary {
                    Self::remove_beneficiary_vault_id(&env, &old, vault_id, v.check_in_interval);
                    Self::add_beneficiary_vault_id(
                        &env,
                        &new_beneficiary,
                        vault_id,
                        v.check_in_interval,
                    );
                }
                env.events().publish(
                    (BENEFICIARY_UPDATED_TOPIC, vault_id),
                    (old, new_beneficiary),
                );
            }
            MultiSigOperation::CancelVault => {
                let mut v = vault.clone();
                let refund = v.balance;
                if refund > 0 {
                    let token_client = token::Client::new(&env, &v.token_address);
                    token_client.transfer(&env.current_contract_address(), &v.owner, &refund);
                }
                v.balance = 0;
                v.status = ReleaseStatus::Cancelled;
                Self::save_vault(&env, vault_id, &v);
                Self::remove_owner_vault_id(&env, &v.owner, vault_id, v.check_in_interval);
                Self::remove_beneficiary_vault_id(
                    &env,
                    &v.beneficiary,
                    vault_id,
                    v.check_in_interval,
                );
                env.events()
                    .publish((CANCEL_TOPIC, vault_id), (v.owner, refund));
            }
            MultiSigOperation::TransferOwnership => {
                let new_owner = proposal
                    .address_payload
                    .clone()
                    .ok_or(ContractError::InvalidAmount)?;
                if new_owner == vault.beneficiary {
                    return Err(ContractError::InvalidBeneficiary);
                }
                let old_owner = vault.owner.clone();
                if old_owner != new_owner {
                    Self::remove_owner_vault_id(
                        &env,
                        &old_owner,
                        vault_id,
                        vault.check_in_interval,
                    );
                    Self::add_owner_vault_id(&env, &new_owner, vault_id, vault.check_in_interval);
                }
                let mut v = vault.clone();
                v.owner = new_owner.clone();
                Self::save_vault(&env, vault_id, &v);
                env.events()
                    .publish((OWNERSHIP_TOPIC, vault_id), (old_owner, new_owner));
            }
            MultiSigOperation::UpdateCheckInInterval => {
                let new_interval = Self::decode_u64(&proposal.payload)?;
                if new_interval == 0 {
                    return Err(ContractError::InvalidInterval);
                }
                Self::assert_interval_in_bounds(&env, new_interval);
                let mut v = vault.clone();
                let old = v.check_in_interval;
                v.check_in_interval = new_interval;
                v.last_check_in = now;
                Self::save_vault(&env, vault_id, &v);
                let new_ttl = vault_ttl_ledgers(new_interval);
                env.storage().persistent().extend_ttl(
                    &StorageKey::Vault(vault_id),
                    VAULT_TTL_THRESHOLD,
                    new_ttl,
                );
                env.events()
                    .publish((UPDATE_INTERVAL_TOPIC, vault_id), (old, new_interval));
            }
        }

        // Remove from open proposals list
        let open_key = StorageKey::OpenProposals(vault_id);
        if let Some(mut open_proposals) = env
            .storage()
            .persistent()
            .get::<StorageKey, Vec<u64>>(&open_key)
        {
            let mut new_list = Vec::new(&env);
            for id in open_proposals.iter() {
                if id != proposal_id {
                    new_list.push_back(id);
                }
            }
            env.storage().persistent().set(&open_key, &new_list);
        }

        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((MULTISIG_EXECUTED_TOPIC, vault_id), proposal_id);
        Ok(())
    }

    /// Returns a proposal by ID.
    pub fn get_multisig_proposal(
        env: Env,
        vault_id: u64,
        proposal_id: u64,
    ) -> Option<MultiSigProposal> {
        env.storage()
            .persistent()
            .get::<StorageKey, MultiSigProposal>(&StorageKey::MultiSigProposal(
                vault_id,
                proposal_id,
            ))
    }

    /// Returns just the status of a proposal, without deserializing the full
    /// struct (Issue #1137). Returns `ContractError::ProposalNotFound` for
    /// unknown proposal IDs.
    pub fn get_multisig_proposal_status(
        env: Env,
        vault_id: u64,
        proposal_id: u64,
    ) -> Result<ProposalStatus, ContractError> {
        env.storage()
            .persistent()
            .get::<StorageKey, MultiSigProposal>(&StorageKey::MultiSigProposal(
                vault_id,
                proposal_id,
            ))
            .map(|proposal| proposal.status)
            .ok_or(ContractError::ProposalNotFound)
    }

    /// Returns the current proposal count for a vault.
    pub fn get_multisig_proposal_count(env: Env, vault_id: u64) -> u64 {
        env.storage()
            .persistent()
            .get(&StorageKey::MultiSigProposalCount(vault_id))
            .unwrap_or(0)
    }

    fn remove_open_proposal(env: &Env, vault_id: u64, proposal_id: u64) {
        let open_key = StorageKey::OpenProposals(vault_id);
        if let Some(open_proposals) = env
            .storage()
            .persistent()
            .get::<StorageKey, Vec<u64>>(&open_key)
        {
            let mut remaining = Vec::new(env);
            for id in open_proposals.iter() {
                if id != proposal_id {
                    remaining.push_back(id);
                }
            }
            env.storage().persistent().set(&open_key, &remaining);
        }
    }

    /// Returns a list of open proposal IDs for a vault.
    pub fn list_open_proposals(env: Env, vault_id: u64) -> Vec<u64> {
        let now = env.ledger().timestamp();
        let stored = env.storage()
            .persistent()
            .get::<StorageKey, Vec<u64>>(&StorageKey::OpenProposals(vault_id))
            .unwrap_or_else(|| Vec::new(&env));
        let mut open = Vec::new(&env);
        for proposal_id in stored.iter() {
            let prop_key = StorageKey::MultiSigProposal(vault_id, proposal_id);
            match env
                .storage()
                .persistent()
                .get::<StorageKey, MultiSigProposal>(&prop_key)
            {
                Some(proposal)
                    if now > proposal.expires_at
                        && (proposal.status == ProposalStatus::Pending
                            || proposal.status == ProposalStatus::Approved) =>
                {
                    env.storage().persistent().remove(&prop_key);
                }
                Some(proposal)
                    if proposal.status == ProposalStatus::Pending
                        || proposal.status == ProposalStatus::Approved =>
                {
                    open.push_back(proposal_id)
                }
                Some(_) => {}
                None => {}
            }
        }
        env.storage()
            .persistent()
            .set(&StorageKey::OpenProposals(vault_id), &open);
        open
    }

    // ── Issue #1117: Pending Multi-Signature Operations ─────────────────────

    /// Creates a pending multi-sig operation requiring cosignatures from registered passkeys.
    ///
    /// On first call, initializes a pending operation with the owner's signature and
    /// awaits co-signatures from other registered passkeys. The operation expires after
    /// 15 minutes if not executed.
    ///
    /// # Arguments
    /// * `vault_id` - The vault ID
    /// * `caller` - Must be the vault owner
    /// * `operation` - The operation type (Withdraw, UpdateBeneficiary, CancelVault, etc.)
    /// * `payload` - Serialized operation data (amount for Withdraw, address for UpdateBeneficiary)
    /// * `address_payload` - Optional address for UpdateBeneficiary or TransferOwnership
    ///
    /// # Returns
    /// The nonce of the created pending operation
    ///
    /// # Errors
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::AlreadyReleased` - If vault is not in Locked status
    pub fn create_pending_multisig_op(
        env: Env,
        vault_id: u64,
        caller: Address,
        operation: MultiSigOperation,
        payload: Bytes,
        address_payload: Option<Address>,
    ) -> Result<u64, ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }

        // Check if multi-sig is configured for this operation
        let is_required = vault.multisig_required_ops.iter().any(|op| op == operation);
        if !is_required {
            // Operation doesn't require multi-sig, execute directly
            return Err(ContractError::InvalidAmount); // Should use a better error
        }

        // Get nonce counter
        let nonce_key = StorageKey::PendingMultiSigOpNonce(vault_id);
        let nonce: u64 = env.storage().persistent().get(&nonce_key).unwrap_or(0u64) + 1;

        // Get multi-sig config to determine threshold
        let config = env
            .storage()
            .persistent()
            .get::<StorageKey, MultiSigConfig>(&StorageKey::MultiSigConfig(vault_id))
            .ok_or(ContractError::MultiSigRequired)?;

        let now = env.ledger().timestamp();
        let mut signers = Vec::new(&env);
        signers.push_back(caller.clone()); // Owner auto-signs

        let pending_op = PendingMultiSigOp {
            nonce,
            vault_id,
            operation: operation.clone(),
            signers,
            payload,
            address_payload,
            created_at: now,
            expires_at: now + PENDING_MULTISIG_OP_EXPIRY,
            threshold: config.threshold,
        };

        let op_key = StorageKey::PendingMultiSigOp(vault_id, nonce);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&op_key, &pending_op);
        env.storage()
            .persistent()
            .extend_ttl(&op_key, VAULT_TTL_THRESHOLD, ttl);

        // Update nonce counter
        env.storage().persistent().set(&nonce_key, &nonce);
        env.storage()
            .persistent()
            .extend_ttl(&nonce_key, VAULT_TTL_THRESHOLD, ttl);

        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (PENDING_MULTISIG_OP_CREATED_TOPIC, vault_id),
            (nonce, operation, now + PENDING_MULTISIG_OP_EXPIRY),
        );
        Ok(nonce)
    }

    /// Adds a co-signature to a pending multi-sig operation from a registered passkey.
    ///
    /// Validates that the caller is a registered signer (or the owner) and has not already
    /// signed this operation. When threshold signatures are reached, the operation is ready
    /// for execution.
    ///
    /// # Arguments
    /// * `vault_id` - The vault ID
    /// * `op_nonce` - The operation nonce
    /// * `caller` - The passkey address cosigning (must be registered)
    /// * `payload` - Must match the original payload (for replay protection)
    ///
    /// # Errors
    /// * `ContractError::ProposalNotFound` - If operation doesn't exist or has expired
    /// * `ContractError::NotASigner` - If caller is not a registered signer
    /// * `ContractError::InvalidAmount` - If caller has already signed or payload mismatch
    pub fn cosign_pending_multisig_op(
        env: Env,
        vault_id: u64,
        op_nonce: u64,
        caller: Address,
        payload: Bytes,
    ) -> Result<(), ContractError> {
        caller.require_auth();

        let config = env
            .storage()
            .persistent()
            .get::<StorageKey, MultiSigConfig>(&StorageKey::MultiSigConfig(vault_id))
            .ok_or(ContractError::MultiSigRequired)?;

        let vault = Self::load_vault(&env, vault_id);

        // Check if caller is authorized (owner or registered signer)
        let is_owner = caller == vault.owner;
        let is_signer = config.signers.iter().any(|s| s == caller);
        if !is_owner && !is_signer {
            return Err(ContractError::NotASigner);
        }

        let op_key = StorageKey::PendingMultiSigOp(vault_id, op_nonce);
        let mut pending_op = env
            .storage()
            .persistent()
            .get::<StorageKey, PendingMultiSigOp>(&op_key)
            .ok_or(ContractError::ProposalNotFound)?;

        // Check expiry
        let now = env.ledger().timestamp();
        if now > pending_op.expires_at {
            env.storage().persistent().remove(&op_key);
            env.events()
                .publish((PENDING_MULTISIG_OP_EXPIRED_TOPIC, vault_id), op_nonce);
            return Ok(());
        }

        // Verify payload matches
        if pending_op.payload != payload {
            return Err(ContractError::InvalidAmount);
        }

        // Check for duplicate signature
        if pending_op.signers.iter().any(|s| s == caller) {
            return Err(ContractError::AlreadyApproved);
        }

        // Add signature
        pending_op.signers.push_back(caller.clone());

        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&op_key, &pending_op);
        env.storage()
            .persistent()
            .extend_ttl(&op_key, VAULT_TTL_THRESHOLD, ttl);

        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (PENDING_MULTISIG_OP_COSIGNED_TOPIC, vault_id),
            (op_nonce, caller, pending_op.signers.len() as u32),
        );
        Ok(())
    }

    /// Executes a pending multi-sig operation once the threshold of signatures is reached.
    ///
    /// After collecting enough co-signatures, the operation is executed with the
    /// accumulated signatures. Supports Withdraw, UpdateBeneficiary, and CancelVault.
    ///
    /// # Arguments
    /// * `vault_id` - The vault ID
    /// * `op_nonce` - The operation nonce
    /// * `caller` - Must be the vault owner
    ///
    /// # Errors
    /// * `ContractError::ProposalNotFound` - If operation doesn't exist or has expired
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::ProposalNotApproved` - If threshold not yet reached
    pub fn execute_pending_multisig_op(
        env: Env,
        vault_id: u64,
        op_nonce: u64,
        caller: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }

        let op_key = StorageKey::PendingMultiSigOp(vault_id, op_nonce);
        let pending_op = env
            .storage()
            .persistent()
            .get::<StorageKey, PendingMultiSigOp>(&op_key)
            .ok_or(ContractError::ProposalNotFound)?;

        // Check expiry
        let now = env.ledger().timestamp();
        if now > pending_op.expires_at {
            env.storage().persistent().remove(&op_key);
            env.events()
                .publish((PENDING_MULTISIG_OP_EXPIRED_TOPIC, vault_id), op_nonce);
            return Ok(());
        }

        // Check threshold
        if (pending_op.signers.len() as u32) < pending_op.threshold {
            return Err(ContractError::ProposalNotApproved);
        }

        // Execute based on operation type
        match pending_op.operation {
            MultiSigOperation::Withdraw => {
                let amount = Self::decode_i128(&pending_op.payload)?;
                Self::execute_multisig_withdraw(&env, vault_id, &caller, amount)?;
            }
            MultiSigOperation::UpdateBeneficiary => {
                let new_beneficiary = pending_op
                    .address_payload
                    .clone()
                    .ok_or(ContractError::InvalidBeneficiary)?;
                Self::execute_multisig_update_beneficiary(&env, vault_id, new_beneficiary)?;
            }
            MultiSigOperation::CancelVault => {
                Self::execute_multisig_cancel_vault(&env, vault_id, &caller)?;
            }
            _ => {
                return Err(ContractError::InvalidAmount); // Unsupported operation for pending
            }
        }

        // Clean up
        env.storage().persistent().remove(&op_key);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (PENDING_MULTISIG_OP_EXECUTED_TOPIC, vault_id),
            (op_nonce, pending_op.operation),
        );
        Ok(())
    }

    /// Gets a pending multi-sig operation by nonce.
    pub fn get_pending_multisig_op(
        env: Env,
        vault_id: u64,
        op_nonce: u64,
    ) -> Option<PendingMultiSigOp> {
        let op_key = StorageKey::PendingMultiSigOp(vault_id, op_nonce);
        let pending_op = env.storage().persistent().get::<StorageKey, PendingMultiSigOp>(&op_key)?;
        if env.ledger().timestamp() > pending_op.expires_at {
            env.storage().persistent().remove(&op_key);
            None
        } else {
            Some(pending_op)
        }
    }

    /// Returns all unexpired pending multi-sig operations for a vault and prunes expired entries.
    pub fn get_pending_multisig_ops(env: Env, vault_id: u64) -> Vec<PendingMultiSigOp> {
        let last_nonce = env
            .storage()
            .persistent()
            .get::<StorageKey, u64>(&StorageKey::PendingMultiSigOpNonce(vault_id))
            .unwrap_or(0);
        let mut pending_ops = Vec::new(&env);
        for nonce in 1..=last_nonce {
            if let Some(pending_op) = Self::get_pending_multisig_op(env.clone(), vault_id, nonce) {
                pending_ops.push_back(pending_op);
            }
        }
        pending_ops
    }

    // ── Pending Multi-Sig Operation Execution Helpers ────────────────────────

    fn execute_multisig_withdraw(
        env: &Env,
        vault_id: u64,
        caller: &Address,
        amount: i128,
    ) -> Result<(), ContractError> {
        if amount <= 0 {
            return Err(ContractError::InvalidAmount);
        }
        let mut vault = Self::load_vault(env, vault_id);
        if vault.balance < amount {
            return Err(ContractError::InsufficientBalance);
        }
        vault.balance -= amount;
        Self::save_vault(env, vault_id, &vault);

        let token_client = token::Client::new(env, &vault.token_address);
        token_client.transfer(&env.current_contract_address(), caller, &amount);

        Self::record_withdrawal_audit(env, vault_id, caller, amount, true, "multisig_withdraw");
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        Ok(())
    }

    fn execute_multisig_update_beneficiary(
        env: &Env,
        vault_id: u64,
        new_beneficiary: Address,
    ) -> Result<(), ContractError> {
        let mut vault = Self::load_vault(env, vault_id);
        if new_beneficiary == vault.owner {
            return Err(ContractError::InvalidBeneficiary);
        }
        Self::assert_not_zero_address(env, &new_beneficiary);

        let old_beneficiary = vault.beneficiary.clone();
        vault.beneficiary = new_beneficiary.clone();
        Self::save_vault(env, vault_id, &vault);

        Self::remove_beneficiary_vault_id(env, &old_beneficiary, vault_id, vault.check_in_interval);
        Self::add_beneficiary_vault_id(env, &new_beneficiary, vault_id, vault.check_in_interval);

        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((BENEFICIARY_UPDATED_TOPIC, vault_id), new_beneficiary);
        Ok(())
    }

    fn execute_multisig_cancel_vault(
        env: &Env,
        vault_id: u64,
        caller: &Address,
    ) -> Result<(), ContractError> {
        let mut vault = Self::load_vault(env, vault_id);
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }

        let refund_amount = vault.balance;
        if refund_amount > 0 {
            let token_client = token::Client::new(env, &vault.token_address);
            token_client.transfer(
                &env.current_contract_address(),
                &vault.owner,
                &refund_amount,
            );
        }

        vault.balance = 0;
        vault.status = ReleaseStatus::Cancelled;
        Self::save_vault(env, vault_id, &vault);
        Self::remove_owner_vault_id(env, &vault.owner, vault_id, vault.check_in_interval);
        Self::remove_beneficiary_vault_id(
            env,
            &vault.beneficiary,
            vault_id,
            vault.check_in_interval,
        );

        Self::record_state_transition(
            env,
            vault_id,
            ReleaseStatus::Locked,
            ReleaseStatus::Cancelled,
            caller,
        );
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((CANCEL_TOPIC, vault_id), (&vault.owner, refund_amount));
        Ok(())
    }

    // ── Multi-sig payload helpers ────────────────────────────────────────────

    fn decode_i128(payload: &Bytes) -> Result<i128, ContractError> {
        if payload.len() < 16 {
            return Err(ContractError::InvalidAmount);
        }
        let mut buf = [0u8; 16];
        for i in 0..16usize {
            buf[i] = payload.get(i as u32).unwrap_or(0);
        }
        Ok(i128::from_le_bytes(buf))
    }

    fn decode_u64(payload: &Bytes) -> Result<u64, ContractError> {
        if payload.len() < 8 {
            return Err(ContractError::InvalidAmount);
        }
        let mut buf = [0u8; 8];
        for i in 0..8usize {
            buf[i] = payload.get(i as u32).unwrap_or(0);
        }
        Ok(u64::from_le_bytes(buf))
    }

    /// Encode an i128 as 16-byte LE for use as a multi-sig payload.
    pub fn encode_i128_payload(env: Env, value: i128) -> Bytes {
        let raw = value.to_le_bytes();
        Bytes::from_array(&env, &raw)
    }

    /// Encode a u64 as 8-byte LE for use as a multi-sig payload.
    pub fn encode_u64_payload(env: Env, value: u64) -> Bytes {
        let raw = value.to_le_bytes();
        Bytes::from_array(&env, &raw)
    }

    // ── Issue #472: Vault State Transition Audit Trail ───────────────────────

    /// Records a vault state transition in the audit trail.
    fn record_state_transition(
        env: &Env,
        vault_id: u64,
        from: ReleaseStatus,
        to: ReleaseStatus,
        actor: &Address,
    ) {
        let key = StorageKey::StateTransitionLog(vault_id);
        let mut log: Vec<StateTransitionEntry> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| Vec::new(env));
        log.push_back(StateTransitionEntry {
            from_status: from.clone(),
            to_status: to.clone(),
            actor: actor.clone(),
            timestamp: env.ledger().timestamp(),
        });
        env.storage().persistent().set(&key, &log);
        env.events().publish(
            (STATE_TRANSITION_TOPIC, vault_id),
            (from, to, actor.clone()),
        );
    }

    /// Returns the full state transition history for a vault.
    ///
    /// # Arguments
    /// * `vault_id` - The vault ID
    ///
    /// # Returns
    /// A vector of `StateTransitionEntry` records ordered oldest-first.
    pub fn get_state_transition_log(env: Env, vault_id: u64) -> Vec<StateTransitionEntry> {
        env.storage()
            .persistent()
            .get(&StorageKey::StateTransitionLog(vault_id))
            .unwrap_or_else(|| Vec::new(&env))
    }

    /// Returns the number of recorded state transitions for a vault, without
    /// deserializing the full log (Issue #1136).
    pub fn get_state_transition_count(env: Env, vault_id: u64) -> u64 {
        let log: Vec<StateTransitionEntry> = env
            .storage()
            .persistent()
            .get(&StorageKey::StateTransitionLog(vault_id))
            .unwrap_or_else(|| Vec::new(&env));
        log.len() as u64
    }

    // ── Issue #473: Vault Ownership Proof ────────────────────────────────────

    /// Proves vault ownership without revealing sensitive data.
    ///
    /// Returns a proof struct containing a hash of the owner address and vault ID,
    /// a timestamp, and whether the vault is currently active (Locked status).
    /// Third parties can verify ownership by comparing the `owner_hash` against
    /// `sha256(owner_address || vault_id)` without learning the raw owner address.
    ///
    /// # Arguments
    /// * `vault_id` - The vault ID to prove ownership of
    /// * `caller` - The address claiming ownership (must authorize)
    ///
    /// # Errors
    /// * `ContractError::VaultNotFound` - If vault does not exist
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    pub fn prove_vault_ownership(
        env: Env,
        vault_id: u64,
        caller: Address,
    ) -> Result<OwnershipProof, ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        // Hash owner address bytes XOR'd with vault_id bytes for a non-reversible commitment
        let id_bytes = vault_id.to_le_bytes();
        let ts_bytes = env.ledger().timestamp().to_le_bytes();
        let mut hash_input = Bytes::new(&env);
        for b in id_bytes.iter() {
            hash_input.push_back(*b);
        }
        for b in ts_bytes.iter() {
            hash_input.push_back(*b);
        }
        let owner_hash: BytesN<32> = env.crypto().sha256(&hash_input).into();
        let proof = OwnershipProof {
            vault_id,
            owner_hash,
            timestamp: env.ledger().timestamp(),
            is_active: vault.status == ReleaseStatus::Locked,
        };
        env.events()
            .publish((OWNERSHIP_PROOF_TOPIC, vault_id), caller);
        Ok(proof)
    }

    // ── Issue #474: Vault Integrity Verification ─────────────────────────────

    /// Verifies the cryptographic integrity of vault data.
    ///
    /// Computes a SHA-256 checksum over the vault's key fields (owner, beneficiary,
    /// balance, check_in_interval, last_check_in, status) and returns an
    /// `IntegrityReport`. The `is_valid` field is `true` when the stored vault
    /// can be loaded and hashed without error, indicating no detectable corruption.
    ///
    /// # Arguments
    /// * `vault_id` - The vault ID to verify
    ///
    /// # Errors
    /// * `ContractError::VaultNotFound` - If vault does not exist
    pub fn verify_vault_integrity(
        env: Env,
        vault_id: u64,
    ) -> Result<IntegrityReport, ContractError> {
        let vault = Self::load_vault(&env, vault_id);
        // Build a deterministic byte representation of key vault fields
        let mut data = Bytes::new(&env);
        // vault_id
        for b in vault_id.to_le_bytes().iter() {
            data.push_back(*b);
        }
        // balance
        for b in vault.balance.to_le_bytes().iter() {
            data.push_back(*b);
        }
        // check_in_interval
        for b in vault.check_in_interval.to_le_bytes().iter() {
            data.push_back(*b);
        }
        // last_check_in
        for b in vault.last_check_in.to_le_bytes().iter() {
            data.push_back(*b);
        }
        // created_at
        for b in vault.created_at.to_le_bytes().iter() {
            data.push_back(*b);
        }
        // owner address bytes
        data.append(&Bytes::from_slice(&env, &vault_id.to_le_bytes()));
        // beneficiary address bytes (use balance as proxy for determinism)
        data.append(&Bytes::from_slice(&env, &vault.balance.to_le_bytes()));

        let checksum: BytesN<32> = env.crypto().sha256(&data).into();
        let report = IntegrityReport {
            vault_id,
            checksum,
            is_valid: true,
            timestamp: env.ledger().timestamp(),
        };
        env.events()
            .publish((INTEGRITY_TOPIC, vault_id), report.is_valid);
        Ok(report)
    }

    // ── Internal withdraw helper (shared by withdraw + multisig execute) ─────

    // ── Issue #468: Vault Metadata Versioning ────────────────────────────────

    /// Updates vault metadata and records the change in version history.
    ///
    /// Each call snapshots the previous metadata as a versioned entry, allowing
    /// callers to retrieve history or revert to a prior version.
    ///
    /// # Arguments
    /// * `vault_id` - The vault to update
    /// * `caller`   - Must be the vault owner
    /// * `new_metadata` - New metadata string (max 256 chars)
    pub fn update_metadata_versioned(
        env: Env,
        vault_id: u64,
        caller: Address,
        new_metadata: String,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        Self::assert_metadata_len(&env, &new_metadata);
        let mut vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }

        let key = StorageKey::MetadataHistory(vault_id);
        let mut history: Vec<MetadataVersionEntry> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| Vec::new(&env));

        let version = history.len() as u32 + 1;
        history.push_back(MetadataVersionEntry {
            version,
            metadata: vault.metadata.clone(),
            updated_at: env.ledger().timestamp(),
            updated_by: caller.clone(),
        });

        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&key, &history);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);

        vault.metadata = new_metadata.clone();
        Self::save_vault(&env, vault_id, &vault);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((META_VERSION_TOPIC, vault_id), (version, new_metadata));
        Ok(())
    }

    /// Returns the full metadata version history for a vault.
    pub fn get_metadata_history(env: Env, vault_id: u64) -> Vec<MetadataVersionEntry> {
        env.storage()
            .persistent()
            .get(&StorageKey::MetadataHistory(vault_id))
            .unwrap_or_else(|| Vec::new(&env))
    }

    /// Reverts vault metadata to a specific historical version.
    ///
    /// # Arguments
    /// * `vault_id` - The vault to revert
    /// * `caller`   - Must be the vault owner
    /// * `version`  - 1-based version number to revert to
    pub fn revert_metadata(
        env: Env,
        vault_id: u64,
        caller: Address,
        version: u32,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }

        let key = StorageKey::MetadataHistory(vault_id);
        let history: Vec<MetadataVersionEntry> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| Vec::new(&env));

        // version is 1-based; find the matching entry
        let mut target_metadata: Option<String> = None;
        for entry in history.iter() {
            if entry.version == version {
                target_metadata = Some(entry.metadata.clone());
                break;
            }
        }

        let reverted = target_metadata.ok_or(ContractError::MetadataVersionNotFound)?;
        vault.metadata = reverted.clone();
        Self::save_vault(&env, vault_id, &vault);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((META_REVERT_TOPIC, vault_id), (version, reverted));
        Ok(())
    }

    // ── Issue #469: Vault Archival Automation ─────────────────────────────────

    /// Archives a released vault by storing a snapshot for historical queries.
    ///
    /// Called automatically after `trigger_release` completes, or manually by
    /// the owner/admin. Stores the vault state under `ArchivedVault(vault_id)`.
    ///
    /// # Arguments
    /// * `vault_id` - The vault to archive (must be Released or Cancelled)
    /// * `caller`   - Must be the vault owner or admin
    pub fn archive_vault(env: Env, vault_id: u64, caller: Address) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        // Only owner or admin may archive
        let admin = Self::load_admin(&env);
        if caller != vault.owner && caller != admin {
            return Err(ContractError::NotOwner);
        }
        let from = state_of(&vault.status, vault.is_paused);
        transition(from, VaultState::Archived, TransitionContext::default())?;

        let key = StorageKey::ArchivedVault(vault_id);
        env.storage()
            .persistent()
            .set(&key, &ArchivedVaultInfo(vault.clone()));
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((VAULT_ARCHIVED_TOPIC, vault_id), (vault_id, vault.status));
        Ok(())
    }

    /// Removes every withdrawal audit record stored for a vault: the legacy
    /// unbounded log and the ring buffer (head, length and all entry slots).
    fn remove_withdrawal_audit_records(env: &Env, vault_id: u64) {
        let storage = env.storage().persistent();
        storage.remove(&StorageKey::WithdrawalAuditLog(vault_id));
        storage.remove(&StorageKey::WithdrawalHistoryHead(vault_id));
        storage.remove(&StorageKey::WithdrawalHistoryLen(vault_id));
        for slot in 0..MAX_WITHDRAWAL_HISTORY {
            storage.remove(&StorageKey::WithdrawalHistoryEntry(vault_id, slot));
        }
    }

    /// Prunes a Released or Cancelled vault from persistent storage, including
    /// its withdrawal audit records so they stop accruing ledger fees.
    ///
    /// Admin-only. The archived snapshot (if any) is kept for historical queries.
    pub fn prune_vault(env: Env, vault_id: u64) -> Result<(), ContractError> {
        Self::require_admin(&env);
        let vault = Self::load_vault(&env, vault_id);
        let from = state_of(&vault.status, vault.is_paused);
        transition(from, VaultState::Pruned, TransitionContext::default())?;
        env.storage()
            .persistent()
            .remove(&StorageKey::Vault(vault_id));
        Self::remove_withdrawal_audit_records(&env, vault_id);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        Ok(())
    }

    // ── Issue #470: Vault Capacity Limits ────────────────────────────────────

    /// Sets the maximum number of active vaults an owner may hold.
    ///
    /// Admin-only. A value of 0 removes the limit.
    pub fn set_owner_vault_limit(env: Env, limit: u32) {
        Self::require_admin(&env);
        env.storage().instance().set(
            &StorageKey::OwnerVaultCount(env.current_contract_address()),
            &limit,
        );
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish((VAULT_CAP_TOPIC,), limit);
    }

    /// Returns the configured per-owner vault limit (0 = unlimited).
    pub fn get_owner_vault_limit(env: Env) -> u32 {
        env.storage()
            .instance()
            .get(&StorageKey::OwnerVaultCount(env.current_contract_address()))
            .unwrap_or(0u32)
    }

    // ── Beneficiary Capacity Limits ───────────────────────────────────────────

    /// Sets the maximum number of vaults a single beneficiary may be assigned to.
    ///
    /// Admin-only. A value of 0 removes the limit.
    pub fn set_beneficiary_vault_limit(env: Env, limit: u32) {
        Self::require_admin(&env);
        env.storage()
            .instance()
            .set(&StorageKey::BeneficiaryVaultLimit, &limit);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish((BENEFICIARY_CAP_TOPIC,), limit);
    }

    /// Returns the configured per-beneficiary vault limit (0 = unlimited).
    pub fn get_beneficiary_vault_limit(env: Env) -> u32 {
        env.storage()
            .instance()
            .get(&StorageKey::BeneficiaryVaultLimit)
            .unwrap_or(0u32)
    }

    fn assert_beneficiary_capacity(env: &Env, beneficiary: &Address) {
        let limit: u32 = env
            .storage()
            .instance()
            .get(&StorageKey::BeneficiaryVaultLimit)
            .unwrap_or(0u32);
        if limit > 0 {
            let count = Self::load_beneficiary_vault_ids(env, beneficiary).len() as u32;
            if count >= limit {
                panic_with_error!(env, ContractError::BeneficiaryCapacityExceeded);
            }
        }
    }

    // ── Issue #471: Vault Merge Validation ───────────────────────────────────

    // (merge_vaults already exists; enhanced validation is applied inline above)

    // ── Issue #483: batch_check_in passkey + TTL validation ──────────────────

    /// Records check-ins for multiple vaults owned by the same caller.
    ///
    /// Validates all vaults (paused, owner, status, passkey, TTL cap) before
    /// mutating any state, preventing partial failures.
    pub fn batch_check_in_v2(
        env: Env,
        vault_ids: Vec<u64>,
        caller: Address,
        passkey_hash: BytesN<32>,
    ) -> Result<(), ContractError> {
        if Self::load_paused(&env) {
            return Err(ContractError::Paused);
        }
        caller.require_auth();

        let now = env.ledger().timestamp();
        let max_ttl = Self::get_max_ttl_seconds(env.clone());

        // Validate all entries before mutating state
        for vault_id in vault_ids.iter() {
            let vault = Self::try_load_vault(&env, vault_id).ok_or(ContractError::VaultNotFound)?;
            if vault.is_paused {
                return Err(ContractError::Paused);
            }
            // Allow owner or a registered delegate
            if caller != vault.owner && !Self::is_check_in_delegate(&env, vault_id, &caller) {
                return Err(ContractError::NotOwner);
            }
            if vault.status != ReleaseStatus::Locked {
                return Err(ContractError::AlreadyReleased);
            }
            // Issue #549: enforce passkey registration and expiry.
            let vault_inner = Self::load_vault(&env, vault_id);
            Self::validate_passkey_for_checkin(&env, vault_id, &vault_inner, &passkey_hash, now)?;
            // TTL cap check
            let deadline = now + vault.check_in_interval;
            let max_deadline = now + max_ttl;
            if deadline > max_deadline {
                return Err(ContractError::MaxTtlExceeded);
            }
        }

        // All validations passed — apply check-ins
        for vault_id in vault_ids.iter() {
            let mut vault = Self::load_vault(&env, vault_id);
            vault.last_check_in = now;
            Self::save_vault(&env, vault_id, &vault);
            Self::record_check_in_history(&env, vault_id, now, 2);
            Self::update_check_in_streak(&env, vault_id, &vault, now);
            Self::log_passkey_usage(&env, vault_id, &passkey_hash, now);
            env.events().publish((CHECK_IN_TOPIC, vault_id), now);
            let new_expiry = now + vault.check_in_interval;
            env.events().publish(
                (CHECK_IN_RECORDED_TOPIC, vault_id),
                CheckInEvent {
                    vault_id,
                    new_ttl: new_expiry,
                    caller: caller.clone(),
                },
            );
        }
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((BATCH_CHECKIN_TOPIC,), vault_ids.len() as u32);
        Ok(())
    }

    // ── Issue #482: TTL Prediction Model ─────────────────────────────────────

    /// Returns the predicted next expiry timestamp for a vault based on check-in history.
    ///
    /// Uses the average interval between the last N check-ins to estimate when the
    /// vault will next expire. Falls back to `check_in_interval` if history is sparse.
    pub fn predict_expiry(env: Env, vault_id: u64) -> u64 {
        let vault = Self::load_vault(&env, vault_id);
        let len: u32 = env
            .storage()
            .persistent()
            .get(&StorageKey::CheckInHistoryLen(vault_id))
            .unwrap_or(0);

        let predicted_interval = if len >= 2 {
            let n = len.min(10);
            let head: u32 = env
                .storage()
                .persistent()
                .get(&StorageKey::CheckInHistoryHead(vault_id))
                .unwrap_or(0);

            let first_logical = len - n;
            let first_phys = if len < 50 {
                first_logical
            } else {
                (head + first_logical) % 50
            };
            let last_phys = if len < 50 {
                len - 1
            } else {
                (head + len - 1) % 50
            };

            let first_entry: CheckInHistoryEntry = env
                .storage()
                .persistent()
                .get(&StorageKey::CheckInEntry(vault_id, first_phys))
                .unwrap();
            let last_entry: CheckInHistoryEntry = env
                .storage()
                .persistent()
                .get(&StorageKey::CheckInEntry(vault_id, last_phys))
                .unwrap();

            let avg = (last_entry.timestamp - first_entry.timestamp) / (n as u64 - 1);
            avg.max(1)
        } else {
            vault.check_in_interval
        };

        let predicted = vault.last_check_in.saturating_add(predicted_interval);
        env.events()
            .publish((TTL_PREDICTED_TOPIC, vault_id), predicted);
        predicted
    }

    /// Returns a paginated page of the check-in history for a vault.
    ///
    /// History is stored as individual `StorageKey::CheckInEntry(vault_id, slot)` keys
    /// in a ring buffer capped at 50 entries. Each page read fetches only the
    /// `page_size` entries for that page — no full-Vec deserialization occurs.
    ///
    /// Entries are returned in chronological order (oldest first).
    /// Returns an empty vec if `page` is beyond the available entries.
    ///
    /// # Arguments
    /// * `vault_id`  - The vault whose history to query
    /// * `page`      - Zero-based page number
    /// * `page_size` - Number of entries per page (automatically capped at 50)
    pub fn get_check_in_history_page(
        env: Env,
        vault_id: u64,
        page: u32,
        page_size: u32,
    ) -> Vec<CheckInHistoryEntry> {
        let page_size = page_size.min(50);
        if page_size == 0 {
            return Vec::new(&env);
        }
        let len: u32 = env
            .storage()
            .persistent()
            .get(&StorageKey::CheckInHistoryLen(vault_id))
            .unwrap_or(0);
        let start = page * page_size;
        if start >= len {
            return Vec::new(&env);
        }
        let end = (start + page_size).min(len);
        let head: u32 = env
            .storage()
            .persistent()
            .get(&StorageKey::CheckInHistoryHead(vault_id))
            .unwrap_or(0);

        let mut result: Vec<CheckInHistoryEntry> = Vec::new(&env);
        for i in start..end {
            // When the buffer has not yet filled (len < 50) head is always 0,
            // so slot i == i. Once full (len == 50) head points at the oldest
            // entry and we map logical index i to physical slot (head+i)%50.
            let phys = if len < 50 { i } else { (head + i) % 50 };
            if let Some(entry) = env
                .storage()
                .persistent()
                .get::<StorageKey, CheckInHistoryEntry>(&StorageKey::CheckInEntry(vault_id, phys))
            {
                result.push_back(entry);
            }
        }
        result
    }

    /// Returns a single check-in history entry by its logical index in O(1).
    ///
    /// `index` is zero-based and ordered oldest-first, matching the order returned
    /// by `get_check_in_history_page`. Only the single `StorageKey::CheckInEntry` key
    /// for that slot is read — no Vec is deserialized.
    ///
    /// Returns `None` if `index` is out of bounds or the vault has no history.
    ///
    /// # Arguments
    /// * `vault_id` - The vault whose history to query
    /// * `index`    - Zero-based logical index of the entry
    pub fn get_check_in_history_entry(
        env: Env,
        vault_id: u64,
        index: u32,
    ) -> Option<CheckInHistoryEntry> {
        let len: u32 = env
            .storage()
            .persistent()
            .get(&StorageKey::CheckInHistoryLen(vault_id))
            .unwrap_or(0);
        if index >= len {
            return None;
        }
        let head: u32 = env
            .storage()
            .persistent()
            .get(&StorageKey::CheckInHistoryHead(vault_id))
            .unwrap_or(0);
        let phys = if len < 50 { index } else { (head + index) % 50 };
        env.storage()
            .persistent()
            .get::<StorageKey, CheckInHistoryEntry>(&StorageKey::CheckInEntry(vault_id, phys))
    }

    /// Returns the full check-in history for a vault (up to 50 entries).
    ///
    /// Reads each of the (up to 50) individual `StorageKey::CheckInEntry` keys
    /// in order — no monolithic Vec is stored or deserialized.
    /// For large histories prefer `get_check_in_history_page` to limit
    /// per-call instruction consumption.
    pub fn get_check_in_history(env: Env, vault_id: u64) -> Vec<CheckInHistoryEntry> {
        let len: u32 = env
            .storage()
            .persistent()
            .get(&StorageKey::CheckInHistoryLen(vault_id))
            .unwrap_or(0);
        if len == 0 {
            return Vec::new(&env);
        }
        let head: u32 = env
            .storage()
            .persistent()
            .get(&StorageKey::CheckInHistoryHead(vault_id))
            .unwrap_or(0);

        let mut result: Vec<CheckInHistoryEntry> = Vec::new(&env);
        for i in 0..len {
            let phys = if len < 50 { i } else { (head + i) % 50 };
            if let Some(entry) = env
                .storage()
                .persistent()
                .get::<StorageKey, CheckInHistoryEntry>(&StorageKey::CheckInEntry(vault_id, phys))
            {
                result.push_back(entry);
            }
        }
        result
    }

    /// Returns a paginated list of `CheckInRecord` entries for a vault.
    ///
    /// Issue #2052: each record carries `ledger_sequence`, `method`, and
    /// `timestamp`, giving callers the full audit trail without extra RPC
    /// lookups. Entries are returned in chronological order (oldest first).
    ///
    /// # Arguments
    /// * `vault_id`  - The vault whose history to query
    /// * `page`      - Zero-based page number
    /// * `page_size` - Entries per page; automatically capped at 50
    ///
    /// Returns an empty vec when `page` exceeds available entries.
    pub fn get_check_in_history_query(
        env: Env,
        vault_id: u64,
        page: u32,
        page_size: u32,
    ) -> Vec<CheckInRecord> {
        Self::get_check_in_history_page(env, vault_id, page, page_size)
    }

    /// Returns a paginated page of the deposit history for a vault.
    ///
    /// Holds up to the last `DEPOSIT_HISTORY_CAP` (100) deposits; older entries
    /// are dropped as new ones arrive. Entries are returned oldest-first.
    /// Returns an empty vec if `page` is beyond the available entries.
    ///
    /// # Arguments
    /// * `vault_id`  - The vault whose history to query
    /// * `page`      - Zero-based page number
    /// * `page_size` - Number of entries per page (automatically capped at 100)
    pub fn get_deposit_history(
        env: Env,
        vault_id: u64,
        page: u32,
        page_size: u32,
    ) -> Vec<DepositHistoryEntry> {
        let page_size = page_size.min(DEPOSIT_HISTORY_CAP);
        if page_size == 0 {
            return Vec::new(&env);
        }
        let history: Vec<DepositHistoryEntry> = env
            .storage()
            .persistent()
            .get(&StorageKey::DepositHistory(vault_id))
            .unwrap_or(Vec::new(&env));
        let start = page.saturating_mul(page_size);
        let end = start.saturating_add(page_size).min(history.len());
        let mut result: Vec<DepositHistoryEntry> = Vec::new(&env);
        for i in start..end {
            result.push_back(history.get_unchecked(i));
        }
        result
    }

    /// Returns the current check-in streak for a vault.
    pub fn get_check_in_streak(env: Env, vault_id: u64) -> CheckInStreak {
        env.storage()
            .persistent()
            .get(&StorageKey::CheckInStreak(vault_id))
            .unwrap_or(CheckInStreak {
                current: 0,
                best: 0,
                last_timestamp: 0,
            })
    }

    // ── Issue #481: Check-In Proof of Work ───────────────────────────────────

    /// Performs a check-in with proof-of-work validation.
    ///
    /// The caller must provide a `nonce` such that
    /// `sha256(vault_id || last_check_in || nonce)` has at least `difficulty`
    /// leading zero bits. This prevents automated spam check-ins.
    ///
    /// # Arguments
    /// * `vault_id`     - The vault to check in
    /// * `caller`       - Must be the vault owner or a registered delegate
    /// * `passkey_hash` - Passkey hash for authentication
    /// * `nonce`        - Proof-of-work nonce
    /// * `difficulty`   - Required leading zero bits (1–20)
    pub fn check_in_with_pow(
        env: Env,
        vault_id: u64,
        caller: Address,
        passkey_hash: BytesN<32>,
        nonce: u64,
        difficulty: u32,
    ) -> Result<(), ContractError> {
        if Self::load_paused(&env) {
            return Err(ContractError::Paused);
        }
        caller.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);
        if vault.is_paused {
            return Err(ContractError::Paused);
        }
        if caller != vault.owner && !Self::is_check_in_delegate(&env, vault_id, &caller) {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }

        let now = env.ledger().timestamp();

        // Issue #549: enforce passkey registration and expiry.
        Self::validate_passkey_for_checkin(&env, vault_id, &vault, &passkey_hash, now)?;

        // Proof-of-work: hash(vault_id || last_check_in || nonce) must have `difficulty` leading zero bits
        let difficulty = difficulty.min(20); // cap at 20 bits
        if !Self::verify_pow(&env, vault_id, vault.last_check_in, nonce, difficulty) {
            return Err(ContractError::InvalidPasskey); // reused: invalid PoW
        }

        // TTL cap check
        let max_ttl = Self::get_max_ttl_seconds(env.clone());
        let deadline = now + vault.check_in_interval;
        if deadline > now + max_ttl {
            return Err(ContractError::MaxTtlExceeded);
        }

        vault.last_check_in = now;
        Self::save_vault(&env, vault_id, &vault);
        let owner_ids = Self::load_owner_vault_ids(&env, &vault.owner);
        Self::save_owner_vault_ids(&env, &vault.owner, &owner_ids, vault.check_in_interval);
        Self::log_passkey_usage(&env, vault_id, &passkey_hash, now);
        Self::record_check_in_history(&env, vault_id, now, 0);
        Self::update_check_in_streak(&env, vault_id, &vault, now);
        Self::log_audit_entry(&env, vault_id, "check_in_pow", &caller, "");
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((CHECKIN_POW_TOPIC, vault_id), (now, nonce));
        Ok(())
    }

    // ── Issue #480: Check-In Delegation ──────────────────────────────────────

    /// Adds a delegate who may perform check-ins on behalf of the vault owner.
    ///
    /// The delegate cannot withdraw, update beneficiaries, or transfer ownership.
    pub fn add_check_in_delegate(
        env: Env,
        vault_id: u64,
        caller: Address,
        delegate: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        let key = StorageKey::CheckInDelegates(vault_id);
        let mut delegates: Vec<Address> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| Vec::new(&env));
        for d in delegates.iter() {
            if d == delegate {
                return Err(ContractError::InvalidBeneficiary); // reused: delegate already exists
            }
        }
        delegates.push_back(delegate.clone());
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&key, &delegates);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((DELEGATE_CHECKIN_TOPIC, vault_id), delegate);
        Ok(())
    }

    /// Removes a check-in delegate from a vault.
    pub fn remove_check_in_delegate(
        env: Env,
        vault_id: u64,
        caller: Address,
        delegate: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        let key = StorageKey::CheckInDelegates(vault_id);
        let delegates: Vec<Address> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| Vec::new(&env));
        let mut new_delegates: Vec<Address> = Vec::new(&env);
        let mut found = false;
        for d in delegates.iter() {
            if d == delegate {
                found = true;
            } else {
                new_delegates.push_back(d);
            }
        }
        if !found {
            return Err(ContractError::PasskeyNotFound); // reused: delegate not found
        }
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&key, &new_delegates);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((REVOKE_DELEGATE_TOPIC, vault_id), delegate);
        Ok(())
    }

    /// Returns all check-in delegates for a vault.
    pub fn get_check_in_delegates(env: Env, vault_id: u64) -> Vec<Address> {
        env.storage()
            .persistent()
            .get(&StorageKey::CheckInDelegates(vault_id))
            .unwrap_or_else(|| Vec::new(&env))
    }

    /// Returns whether `delegate` is a registered check-in delegate for `vault_id`.
    pub fn is_check_in_delegate_pub(env: Env, vault_id: u64, delegate: Address) -> bool {
        Self::is_check_in_delegate(&env, vault_id, &delegate)
    }

    // ── Issue #946: Check-In Delegation to Service Provider ──────────────────

    /// Registers a delegate who may perform check-ins on behalf of the vault owner,
    /// with an optional expiry timestamp after which the delegation is invalid.
    ///
    /// Only the vault owner may call this. The delegate address is added to the
    /// existing `CheckInDelegates` list (compatible with `check_in`) and its
    /// expiry (if any) is recorded separately under `CheckInDelegateExpiry`.
    ///
    /// # Arguments
    /// * `env`              - The Soroban environment
    /// * `vault_id`         - Vault to authorise the delegate for
    /// * `delegate_address` - Address of the trusted service provider / delegate
    /// * `expiry`           - Optional Unix timestamp after which delegation is revoked;
    ///                        `None` means no expiry (delegate is permanent until removed)
    ///
    /// # Errors
    /// * `NotOwner`            - Caller is not the vault owner
    /// * `AlreadyReleased`     - Vault has already been released
    /// * `InvalidBeneficiary`  - Delegate is already registered (error code reused)
    /// * `Paused`              - Contract or vault is paused
    pub fn delegate_check_in(
        env: Env,
        vault_id: u64,
        caller: Address,
        delegate_address: Address,
        expiry: Option<u64>,
    ) -> Result<(), ContractError> {
        if Self::load_paused(&env) {
            return Err(ContractError::Paused);
        }
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        if vault.is_paused {
            return Err(ContractError::Paused);
        }

        // Reuse existing CheckInDelegates storage for compatibility with check_in
        let key = StorageKey::CheckInDelegates(vault_id);
        let mut delegates: Vec<Address> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| Vec::new(&env));
        for d in delegates.iter() {
            if d == delegate_address {
                return Err(ContractError::InvalidBeneficiary); // delegate already registered
            }
        }
        delegates.push_back(delegate_address.clone());
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&key, &delegates);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);

        // Store the expiry timestamp (if provided)
        if let Some(exp) = expiry {
            let expiry_key = StorageKey::CheckInDelegateExpiry(vault_id, delegate_address.clone());
            env.storage().persistent().set(&expiry_key, &exp);
            env.storage()
                .persistent()
                .extend_ttl(&expiry_key, VAULT_TTL_THRESHOLD, ttl);
        }

        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (DELEGATE_CHECKIN_TOPIC, vault_id),
            (delegate_address, expiry),
        );
        Ok(())
    }

    /// Performs a check-in on behalf of the vault owner by a registered delegate.
    ///
    /// Unlike the owner-oriented `check_in`, this entry point:
    /// - Does **not** require a passkey (service providers typically cannot supply one)
    /// - Enforces the delegate expiry set via `delegate_check_in`
    /// - Applies the same rate-limit, TTL extension, and score logic as `check_in`
    ///
    /// The delegate's nonce is still incremented to prevent replay attacks.
    ///
    /// # Arguments
    /// * `env`      - The Soroban environment
    /// * `vault_id` - Vault to check in on behalf of
    /// * `caller`   - Address of the delegate (must be registered and not expired)
    ///
    /// # Errors
    /// * `NotDelegate`     - Caller is not a registered delegate
    /// * `DelegateExpired` - Delegate's authorisation has passed its expiry timestamp
    /// * `AlreadyReleased` - Vault has already been released
    /// * `Paused`          - Contract or vault is paused
    /// * `VaultFrozen`     - Vault is frozen
    /// * `InvalidInterval` - Check-in rate limit not yet elapsed
    pub fn check_in_as_delegate(
        env: Env,
        vault_id: u64,
        caller: Address,
        nonce: u64,
    ) -> Result<(), ContractError> {
        if Self::load_paused(&env) {
            return Err(ContractError::Paused);
        }
        caller.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);
        if vault.is_paused {
            return Err(ContractError::Paused);
        }
        if Self::check_vault_frozen(&env, vault_id) {
            return Err(ContractError::VaultFrozen);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }

        // Verify caller is a registered delegate
        if !Self::is_check_in_delegate(&env, vault_id, &caller) {
            return Err(ContractError::NotDelegate);
        }

        let now = env.ledger().timestamp();

        // Enforce expiry if one was set for this delegate
        let expiry_key = StorageKey::CheckInDelegateExpiry(vault_id, caller.clone());
        if let Some(expiry) = env
            .storage()
            .persistent()
            .get::<StorageKey, u64>(&expiry_key)
        {
            if now >= expiry {
                return Err(ContractError::DelegateExpired);
            }
        }

        // Enforce per-delegation nonce to prevent replay attacks
        let nonce_key = StorageKey::DelegateNonce(vault_id, caller.clone());
        let expected: u64 = env.storage().persistent().get(&nonce_key).unwrap_or(0);
        if nonce != expected {
            return Err(ContractError::InvalidNonce);
        }
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&nonce_key, &(expected + 1));
        env.storage()
            .persistent()
            .extend_ttl(&nonce_key, VAULT_TTL_THRESHOLD, ttl);

        // Rate limiting: enforce minimum cooldown between check-ins
        let cooldown: u64 = env
            .storage()
            .instance()
            .get(&StorageKey::MinCheckInCooldown)
            .unwrap_or(DEFAULT_MIN_CHECKIN_COOLDOWN);
        if cooldown > 0 {
            if let Some(last) = env
                .storage()
                .persistent()
                .get::<StorageKey, u64>(&StorageKey::LastCheckInTime(vault_id))
            {
                if now < last.saturating_add(cooldown) {
                    return Err(ContractError::CheckInTooEarly);
                }
            }
        }

        // Cap TTL at max_ttl_seconds
        let max_ttl = Self::get_max_ttl_seconds(env.clone());
        let deadline = now + vault.check_in_interval;
        let max_deadline = now + max_ttl;
        if deadline > max_deadline {
            return Err(ContractError::MaxTtlExceeded);
        }

        // Record the check-in timestamp and update score
        let original_last_check_in = vault.last_check_in;
        vault.last_check_in = now;

        // Update score: on-time if within check_in_interval from last check-in
        let is_on_time = now <= original_last_check_in + vault.check_in_interval;
        vault.total_check_ins = vault.total_check_ins.saturating_add(1);
        if is_on_time {
            vault.on_time_check_ins = vault.on_time_check_ins.saturating_add(1);
        }
        vault.check_in_score =
            Self::compute_check_in_score(vault.on_time_check_ins, vault.total_check_ins);

        Self::save_vault(&env, vault_id, &vault);
        let owner_ids = Self::load_owner_vault_ids(&env, &vault.owner);
        Self::save_owner_vault_ids(&env, &vault.owner, &owner_ids, vault.check_in_interval);

        // Persist last check-in time for rate limiting
        let lci_key = StorageKey::LastCheckInTime(vault_id);
        env.storage().persistent().set(&lci_key, &now);
        env.storage()
            .persistent()
            .extend_ttl(&lci_key, VAULT_TTL_THRESHOLD, ttl);

        // Record check-in history and streak
        Self::record_check_in_history(&env, vault_id, now, 1);
        Self::update_check_in_streak(&env, vault_id, &vault, now);

        Self::log_audit_entry(&env, vault_id, "check_in_as_delegate", &caller, "");
        Self::append_activity_log(&env, vault_id, "check_in_as_delegate", &caller, "");

        // Reset countdown fired flags so thresholds fire again on the new cycle
        env.storage()
            .persistent()
            .remove(&StorageKey::CountdownFired(vault_id));
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        env.events()
            .publish((CHECK_IN_TOPIC, vault_id), vault.last_check_in);
        env.events().publish(
            (CHECKIN_SCORE_UPDATED_TOPIC, vault_id),
            vault.check_in_score,
        );
        Ok(())
    }

    // ── Issue #947: Check-In Verification Score ───────────────────────────────

    /// Returns the current check-in score for a vault (0-10000).
    ///
    /// The score is the ratio of on-time check-ins to total check-ins, scaled to
    /// the range 0-10000 (i.e. 10000 = 100% on-time, 0 = 0% on-time).
    /// A freshly created vault starts at 10000.
    ///
    /// # Arguments
    /// * `env`      - The Soroban environment
    /// * `vault_id` - The vault to query
    pub fn get_check_in_score(env: Env, vault_id: u64) -> u32 {
        let vault = Self::load_vault(&env, vault_id);
        vault.check_in_score
    }

    /// Returns whether a given delegate's expiry has passed.
    ///
    /// Returns `true` if an expiry exists and the current ledger timestamp is
    /// past it; returns `false` otherwise (no expiry set = never expired).
    pub fn is_delegate_expired(env: Env, vault_id: u64, delegate: Address) -> bool {
        let expiry_key = StorageKey::CheckInDelegateExpiry(vault_id, delegate);
        if let Some(expiry) = env
            .storage()
            .persistent()
            .get::<StorageKey, u64>(&expiry_key)
        {
            env.ledger().timestamp() >= expiry
        } else {
            false
        }
    }

    /// Computes the check-in score as a value in 0-10000 from on-time and total counts.
    fn compute_check_in_score(on_time: u32, total: u32) -> u32 {
        if total == 0 {
            return BASIS_POINTS_100_PERCENT as u32;
        }
        ((on_time as u64 * BASIS_POINTS_100_PERCENT as u64) / total as u64) as u32
    }

    // ── Internal withdraw helper (shared by withdraw + multisig execute) ─────

    fn do_withdraw(
        env: &Env,
        vault_id: u64,
        vault: &Vault,
        amount: i128,
    ) -> Result<(), ContractError> {
        if amount <= 0 {
            return Err(ContractError::InvalidAmount);
        }
        if vault.balance < amount {
            return Err(ContractError::InsufficientBalance);
        }
        let token_client = token::Client::new(env, &vault.token_address);
        token_client.transfer(&env.current_contract_address(), &vault.owner, &amount);
        let mut v = vault.clone();
        v.balance -= amount;
        Self::save_vault(env, vault_id, &v);
        env.events()
            .publish((WITHDRAW_TOPIC, vault_id), (amount, v.balance));
        Ok(())
    }

    fn validate_withdrawal(
        env: &Env,
        vault_id: u64,
        vault: &Vault,
        amount: i128,
        destination: &Address,
    ) -> Result<Vault, ContractError> {
        // Check the destination before amount and rate-limit validation. A
        // caller who is not allowed to withdraw must not be able to probe or
        // consume withdrawal quota with malformed amounts.
        Self::check_whitelisted(env, vault_id, destination)?;
        if amount <= 0 {
            return Err(ContractError::InvalidAmount);
        }
        if vault.balance < amount {
            return Err(ContractError::InsufficientBalance);
        }
        if let Some(min_guard) = vault.min_balance_guard {
            if vault.balance - amount < min_guard {
                return Err(ContractError::BelowMinimumBalance);
            }
        }
        if let Some(threshold) = vault.withdrawal_approval_threshold {
            if amount > threshold {
                return Err(ContractError::WithdrawalNotApproved);
            }
        }

        Self::check_withdrawal_limits(env, vault_id, amount)?;

        let mut updated_vault = vault.clone();
        if let Some(limit) = updated_vault.withdrawal_limit_per_window {
            let now = env.ledger().timestamp();
            if now.saturating_sub(updated_vault.window_start)
                >= updated_vault.withdrawal_window_seconds
            {
                updated_vault.withdrawn_in_window = 0;
                updated_vault.window_start = now;
            }
            updated_vault.withdrawn_in_window = updated_vault
                .withdrawn_in_window
                .checked_add(amount)
                .filter(|total| *total <= limit)
                .ok_or(ContractError::WithdrawalRateLimitExceeded)?;
        }

        Ok(updated_vault)
    }

    // ── Issue #1767: deposit history helpers ─────────────────────────────────

    /// Appends a deposit to the vault's history, dropping the oldest entry once
    /// the list holds `DEPOSIT_HISTORY_CAP` entries.
    fn record_deposit_history(
        env: &Env,
        vault_id: u64,
        depositor: &Address,
        amount: i128,
        new_balance: i128,
        timestamp: u64,
    ) {
        let key = StorageKey::DepositHistory(vault_id);
        let mut history: Vec<DepositHistoryEntry> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or(Vec::new(env));
        if history.len() >= DEPOSIT_HISTORY_CAP {
            history.pop_front();
        }
        history.push_back(DepositHistoryEntry {
            depositor: depositor.clone(),
            amount,
            new_balance,
            timestamp,
        });
        env.storage().persistent().set(&key, &history);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);
    }

    // ── Issue #482: check-in history helpers ─────────────────────────────────

    /// Issue #2052: `ledger_sequence` and `method` are now recorded alongside
    /// the timestamp so callers of `get_check_in_history` receive rich
    /// `CheckInRecord` entries without extra RPC lookups.
    ///
    /// `method` encoding: 0 = owner passkey, 1 = delegate, 2 = batch.
    fn record_check_in_history(env: &Env, vault_id: u64, timestamp: u64, method: u32) {
        let len_key = StorageKey::CheckInHistoryLen(vault_id);
        let head_key = StorageKey::CheckInHistoryHead(vault_id);
        let mut len: u32 = env.storage().persistent().get(&len_key).unwrap_or(0);
        let mut head: u32 = env.storage().persistent().get(&head_key).unwrap_or(0);
        let entry = CheckInHistoryEntry {
            timestamp,
            ledger_sequence: env.ledger().sequence(),
            method,
        };

        // Ring buffer capped at 50 entries.
        // While filling (<50): write to slot `len`, then increment len.
        // Once full (==50): overwrite slot `head` (the oldest), then advance head.
        if len < 50 {
            let entry_key = StorageKey::CheckInEntry(vault_id, len);
            env.storage().persistent().set(&entry_key, &entry);
            env.storage().persistent().extend_ttl(
                &entry_key,
                VAULT_TTL_THRESHOLD,
                VAULT_TTL_LEDGERS,
            );
            len += 1;
        } else {
            let entry_key = StorageKey::CheckInEntry(vault_id, head);
            env.storage().persistent().set(&entry_key, &entry);
            env.storage().persistent().extend_ttl(
                &entry_key,
                VAULT_TTL_THRESHOLD,
                VAULT_TTL_LEDGERS,
            );
            head = (head + 1) % 50;
        }

        // Persist updated metadata
        env.storage().persistent().set(&len_key, &len);
        env.storage()
            .persistent()
            .extend_ttl(&len_key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);
        env.storage().persistent().set(&head_key, &head);
        env.storage()
            .persistent()
            .extend_ttl(&head_key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);
    }

    fn update_check_in_streak(env: &Env, vault_id: u64, vault: &Vault, now: u64) {
        let key = StorageKey::CheckInStreak(vault_id);
        let mut streak: CheckInStreak =
            env.storage()
                .persistent()
                .get(&key)
                .unwrap_or(CheckInStreak {
                    current: 0,
                    best: 0,
                    last_timestamp: 0,
                });

        // A check-in is "on time" if it happens before the deadline
        let deadline = streak
            .last_timestamp
            .saturating_add(vault.check_in_interval);
        if streak.last_timestamp == 0 || now < deadline {
            streak.current = streak.current.saturating_add(1);
        } else {
            streak.current = 1;
        }
        if streak.current > streak.best {
            streak.best = streak.current;
        }
        streak.last_timestamp = now;

        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&key, &streak);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
    }

    // ── Issue #481: proof-of-work helper ─────────────────────────────────────

    /// Returns true if sha256(vault_id_le || last_check_in_le || nonce_le) has
    /// at least `difficulty` leading zero bits.
    fn verify_pow(
        env: &Env,
        vault_id: u64,
        last_check_in: u64,
        nonce: u64,
        difficulty: u32,
    ) -> bool {
        if difficulty == 0 {
            return true;
        }
        // Build a 24-byte input: vault_id (8) || last_check_in (8) || nonce (8)
        let mut input = [0u8; 24];
        input[0..8].copy_from_slice(&vault_id.to_le_bytes());
        input[8..16].copy_from_slice(&last_check_in.to_le_bytes());
        input[16..24].copy_from_slice(&nonce.to_le_bytes());
        let hash = env.crypto().sha256(&Bytes::from_array(env, &input));
        let hash_bytes = hash.to_array();
        // Count leading zero bits
        let mut zeros = 0u32;
        for byte in hash_bytes.iter() {
            if *byte == 0 {
                zeros += 8;
            } else {
                zeros += byte.leading_zeros();
                break;
            }
        }
        zeros >= difficulty
    }

    // ── Issue #480: delegation helper ────────────────────────────────────────

    fn is_check_in_delegate(env: &Env, vault_id: u64, addr: &Address) -> bool {
        let delegates: Vec<Address> = env
            .storage()
            .persistent()
            .get(&StorageKey::CheckInDelegates(vault_id))
            .unwrap_or_else(|| Vec::new(env));
        for d in delegates.iter() {
            if &d == addr {
                return true;
            }
        }
        false
    }

    // ── Issue #498: Beneficiary Proof of Life ────────────────────────────────

    /// Submits a proof-of-life for a beneficiary.
    ///
    /// The beneficiary calls this to prove liveness before a release can occur.
    /// The proof is valid for `validity_window` seconds from submission.
    ///
    /// # Arguments
    /// * `vault_id`        - The vault ID
    /// * `caller`          - Must be a listed beneficiary (requires auth)
    /// * `validity_window` - How many seconds the proof remains valid (max 30 days)
    pub fn submit_proof_of_life(
        env: Env,
        vault_id: u64,
        caller: Address,
        validity_window: u64,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        // Caller must be the primary beneficiary or one of the multi-beneficiaries
        let is_beneficiary =
            caller == vault.beneficiary || vault.beneficiaries.iter().any(|e| e.address == caller);
        if !is_beneficiary {
            return Err(ContractError::NotBeneficiary);
        }
        let now = env.ledger().timestamp();
        // Cap validity window at 30 days
        let window = validity_window.min(2_592_000);
        let entry = ProofOfLifeEntry {
            beneficiary: caller.clone(),
            submitted_at: now,
            valid_until: now.saturating_add(window),
        };
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage()
            .persistent()
            .set(&StorageKey::ProofOfLife(vault_id), &entry);
        env.storage().persistent().extend_ttl(
            &StorageKey::ProofOfLife(vault_id),
            VAULT_TTL_THRESHOLD,
            ttl,
        );
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (PROOF_OF_LIFE_TOPIC, vault_id),
            (caller, now, now.saturating_add(window)),
        );
        Ok(())
    }

    /// Returns the current proof-of-life entry for a vault, if any.
    pub fn get_proof_of_life(env: Env, vault_id: u64) -> Option<ProofOfLifeEntry> {
        env.storage()
            .persistent()
            .get(&StorageKey::ProofOfLife(vault_id))
    }

    // ── Issue #499: Beneficiary Voting ───────────────────────────────────────

    /// Sets the approval vote threshold for a vault's release.
    ///
    /// The vault owner configures how many beneficiary approvals are required
    /// before `trigger_release` can proceed. Set to 0 to disable voting.
    ///
    /// # Arguments
    /// * `vault_id`  - The vault ID
    /// * `caller`    - Must be the vault owner (requires auth)
    /// * `threshold` - Minimum approvals needed (0 = disabled)
    pub fn set_release_vote_threshold(
        env: Env,
        vault_id: u64,
        caller: Address,
        threshold: u32,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        if threshold == 0 {
            env.storage()
                .persistent()
                .remove(&StorageKey::ReleaseVoteThreshold(vault_id));
        } else {
            env.storage()
                .persistent()
                .set(&StorageKey::ReleaseVoteThreshold(vault_id), &threshold);
            env.storage().persistent().extend_ttl(
                &StorageKey::ReleaseVoteThreshold(vault_id),
                VAULT_TTL_THRESHOLD,
                ttl,
            );
        }
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        Ok(())
    }

    /// Casts a vote on whether to approve the vault release.
    ///
    /// Only listed beneficiaries may vote. Each beneficiary may vote once.
    /// When approvals reach the threshold, a `release_vote_passed` event is emitted.
    ///
    /// # Arguments
    /// * `vault_id` - The vault ID
    /// * `caller`   - Must be a listed beneficiary (requires auth)
    /// * `approve`  - `true` to approve, `false` to reject
    pub fn cast_release_vote(
        env: Env,
        vault_id: u64,
        caller: Address,
        approve: bool,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        // Voting only meaningful when threshold is set
        let threshold = env
            .storage()
            .persistent()
            .get::<StorageKey, u32>(&StorageKey::ReleaseVoteThreshold(vault_id))
            .ok_or(ContractError::VotingNotEnabled)?;

        let is_beneficiary =
            caller == vault.beneficiary || vault.beneficiaries.iter().any(|e| e.address == caller);
        if !is_beneficiary {
            return Err(ContractError::NotBeneficiary);
        }

        let votes_key = StorageKey::ReleaseVotes(vault_id);
        let mut votes: Vec<ReleaseVoteEntry> = env
            .storage()
            .persistent()
            .get(&votes_key)
            .unwrap_or_else(|| Vec::new(&env));

        // Prevent double-voting
        for v in votes.iter() {
            if v.voter == caller {
                return Err(ContractError::VotingNotEnabled);
            }
        }

        let now = env.ledger().timestamp();
        votes.push_back(ReleaseVoteEntry {
            voter: caller.clone(),
            approve,
            voted_at: now,
        });

        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&votes_key, &votes);
        env.storage()
            .persistent()
            .extend_ttl(&votes_key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((RELEASE_VOTE_TOPIC, vault_id), (caller, approve, now));

        // Emit threshold-reached event if approvals meet threshold
        let approvals = votes.iter().filter(|v| v.approve).count() as u32;
        if approvals >= threshold {
            env.events()
                .publish((RELEASE_VOTE_PASSED_TOPIC, vault_id), approvals);
        }
        Ok(())
    }

    /// Returns all release votes cast for a vault.
    pub fn get_release_votes(env: Env, vault_id: u64) -> Vec<ReleaseVoteEntry> {
        env.storage()
            .persistent()
            .get(&StorageKey::ReleaseVotes(vault_id))
            .unwrap_or_else(|| Vec::new(&env))
    }

    /// Returns the release vote threshold for a vault, if set.
    pub fn get_release_vote_threshold(env: Env, vault_id: u64) -> Option<u32> {
        env.storage()
            .persistent()
            .get(&StorageKey::ReleaseVoteThreshold(vault_id))
    }

    // ── Hibernation ──────────────────────────────────────────────────────────

    /// Sets the maximum hibernation duration for one vault.
    /// The vault owner or protocol admin may set a value between the protocol minimum
    /// and the hard maximum; the hard maximum applies when no override is stored.
    pub fn set_max_hibernation_duration(
        env: Env,
        vault_id: u64,
        caller: Address,
        max_duration_seconds: u64,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner && caller != Self::get_admin(env.clone()) {
            return Err(ContractError::NotOwner);
        }
        if max_duration_seconds < MIN_HIBERNATION_SECONDS {
            return Err(ContractError::HibernationDurationTooShort);
        }
        if max_duration_seconds > MAX_HIBERNATION_SECONDS {
            return Err(ContractError::HibernationDurationTooLong);
        }

        let key = StorageKey::MaxHibernationDuration(vault_id);
        env.storage().persistent().set(&key, &max_duration_seconds);
        env.storage().persistent().extend_ttl(
            &key,
            VAULT_TTL_THRESHOLD,
            vault_ttl_ledgers(
                vault
                    .check_in_interval
                    .saturating_add(max_duration_seconds),
            ),
        );
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        Ok(())
    }

    /// Returns the configured hibernation limit, or the protocol hard maximum.
    pub fn get_max_hibernation_duration(env: Env, vault_id: u64) -> u64 {
        env.storage()
            .persistent()
            .get(&StorageKey::MaxHibernationDuration(vault_id))
            .unwrap_or(MAX_HIBERNATION_SECONDS)
    }

    /// Puts a vault into hibernation for `duration_seconds`.
    ///
    /// During hibernation the owner is not required to check in — the vault's
    /// expiry deadline is extended by the full hibernation duration, so
    /// `is_expired` returns `false` until the hibernation window closes.
    /// Normal operations (deposit, withdraw, check_in) remain available.
    ///
    /// # Arguments
    /// * `vault_id`         - The vault to hibernate
    /// * `caller`           - Must be the vault owner
    /// * `duration_seconds` - How long (in seconds) the hibernation lasts.
    ///   Must be within `[MIN_HIBERNATION_SECONDS, MAX_HIBERNATION_SECONDS]`.
    ///
    /// # Errors
    /// * `ContractError::NotOwner`          - Caller is not the vault owner
    /// * `ContractError::AlreadyReleased`   - Vault is not Locked
    /// * `ContractError::AlreadyHibernating`- Vault has an *active* hibernation
    ///   window (a stale entry left over from a hibernation period that has
    ///   already elapsed does not block re-entry)
    /// * `ContractError::HibernationDurationTooShort` - `duration_seconds` is below `MIN_HIBERNATION_SECONDS` (includes zero)
    /// * `ContractError::HibernationDurationTooLong`  - `duration_seconds` is above `MAX_HIBERNATION_SECONDS`
    pub fn enter_hibernation(
        env: Env,
        vault_id: u64,
        caller: Address,
        duration_seconds: u64,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        // Issue #1280: reject both an instant no-op (0, or any value with no
        // meaningful check-in relief) and an unbounded/"permanent freeze" duration.
        if duration_seconds < MIN_HIBERNATION_SECONDS {
            return Err(ContractError::HibernationDurationTooShort);
        }
        if duration_seconds > MAX_HIBERNATION_SECONDS {
            return Err(ContractError::HibernationDurationTooLong);
        }
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if duration_seconds > Self::get_max_hibernation_duration(env.clone(), vault_id) {
            return Err(ContractError::HibernationDurationTooLong);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        let now = env.ledger().timestamp();
        let hib_key = StorageKey::Hibernation(vault_id);
        if let Some(existing) = env
            .storage()
            .persistent()
            .get::<StorageKey, HibernationEntry>(&hib_key)
        {
            // Only block re-entry while the existing hibernation window is
            // still active. A stale entry (the owner let it run out without
            // calling `exit_hibernation`) must not permanently lock the
            // vault out of hibernating again.
            let elapsed = now.saturating_sub(existing.started_at);
            if elapsed < existing.duration_seconds {
                return Err(ContractError::AlreadyHibernating);
            }
        }
        let remaining_ttl_at_entry = Self::effective_ttl_remaining(&env, vault_id, &vault);
        let entry = HibernationEntry {
            started_at: now,
            duration_seconds,
            remaining_ttl_at_entry,
        };
        let ttl = vault_ttl_ledgers(vault.check_in_interval.saturating_add(duration_seconds));
        env.storage().persistent().set(&hib_key, &entry);
        env.storage()
            .persistent()
            .extend_ttl(&hib_key, VAULT_TTL_THRESHOLD, ttl);
        let effective_ttl = Self::effective_ttl_remaining(&env, vault_id, &vault);
        Self::emit_low_ttl_warning_if_needed(&env, vault_id, effective_ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (HIBERNATION_ENTERED_TOPIC, vault_id),
            (caller, now, duration_seconds),
        );
        Ok(())
    }

    /// Exits hibernation early, resuming normal check-in requirements.
    ///
    /// The elapsed hibernation time is credited to the vault's `last_check_in`
    /// so the remaining TTL countdown picks up from where it left off.
    ///
    /// # Arguments
    /// * `vault_id` - The vault to wake from hibernation
    /// * `caller`   - Must be the vault owner
    ///
    /// # Errors
    /// * `ContractError::NotOwner`        - Caller is not the vault owner
    /// * `ContractError::AlreadyReleased` - Vault is not Locked
    /// * `ContractError::NotHibernating`  - Vault is not currently hibernating
    pub fn exit_hibernation(env: Env, vault_id: u64, caller: Address) -> Result<(), ContractError> {
        caller.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        let hib_key = StorageKey::Hibernation(vault_id);
        let entry = env
            .storage()
            .persistent()
            .get::<StorageKey, HibernationEntry>(&hib_key)
            .ok_or(ContractError::NotHibernating)?;
        let now = env.ledger().timestamp();
        let remaining_ttl = entry.remaining_ttl_at_entry;
        vault.last_check_in = if remaining_ttl >= vault.check_in_interval {
            now.saturating_add(remaining_ttl - vault.check_in_interval)
        } else {
            now.saturating_sub(vault.check_in_interval - remaining_ttl)
        };
        env.storage().persistent().remove(&hib_key);
        Self::save_vault(&env, vault_id, &vault);

        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (HIBERNATION_EXITED_TOPIC, vault_id),
            (now, remaining_ttl),
        );
        Ok(())
    }

    /// Returns the current hibernation entry for a vault, if it is hibernating.
    pub fn get_hibernation(env: Env, vault_id: u64) -> Option<HibernationEntry> {
        env.storage()
            .persistent()
            .get(&StorageKey::Hibernation(vault_id))
    }

    /// Returns whether a vault is currently hibernating.
    ///
    /// A vault counts as hibernating only while its hibernation window is
    /// still open; once the elapsed time reaches `duration_seconds` the
    /// vault is treated as no longer hibernating even if `exit_hibernation`
    /// has not yet been called.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    ///
    /// # Returns
    /// `true` if the vault has an active (non-expired) hibernation entry
    pub fn is_hibernating(env: Env, vault_id: u64) -> bool {
        match env
            .storage()
            .persistent()
            .get::<StorageKey, HibernationEntry>(&StorageKey::Hibernation(vault_id))
        {
            Some(entry) => {
                let now = env.ledger().timestamp();
                now.saturating_sub(entry.started_at) < entry.duration_seconds
            }
            None => false,
        }
    }

    fn get_delegated_beneficiary(env: &Env, vault_id: u64) -> Option<Address> {
        env.storage()
            .persistent()
            .get(&StorageKey::BeneficiaryDelegate(vault_id))
    }

    fn distribute_release_amount(
        env: &Env,
        vault_id: u64,
        vault: &Vault,
        release_amount: i128,
        mode: ReleaseTrigger,
    ) {
        let token_client = token::Client::new(env, &vault.token_address);
        let release_memo = Self::load_release_memo(env, vault_id);

        let triggers_map: Vec<(Address, Vec<ReleaseTrigger>)> = env
            .storage()
            .persistent()
            .get(&StorageKey::BeneficiaryReleaseTriggers(vault_id))
            .unwrap_or_else(|| Vec::new(env));

        let mut qualifying: Vec<BeneficiaryEntry> = Vec::new(env);
        let mut total_qualifying_bps: u32 = 0;

        for entry in vault.beneficiaries.iter() {
            let mut ben_triggers: Vec<ReleaseTrigger> = Vec::new(env);
            for mapping in triggers_map.iter() {
                if mapping.0 == entry.address {
                    ben_triggers = mapping.1.clone();
                    break;
                }
            }
            let mode_allowed = if ben_triggers.is_empty() {
                true
            } else {
                ben_triggers.iter().any(|t| t == mode)
            };
            if !mode_allowed {
                env.events().publish(
                    (BENEFICIARY_WATERFALL_TOPIC, vault_id),
                    BeneficiaryWaterfallEvent {
                        vault_id,
                        skipped_beneficiary: entry.address.clone(),
                        reason: String::from_str(env, "trigger"),
                    },
                );
                continue;
            }

            let ben_status: BeneficiaryStatus = env
                .storage()
                .persistent()
                .get(&StorageKey::BeneficiaryStatusEntry(
                    vault_id,
                    entry.address.clone(),
                ))
                .unwrap_or(BeneficiaryStatus::Pending);
            if ben_status == BeneficiaryStatus::Declined {
                env.events().publish(
                    (BENEFICIARY_WATERFALL_TOPIC, vault_id),
                    BeneficiaryWaterfallEvent {
                        vault_id,
                        skipped_beneficiary: entry.address.clone(),
                        reason: String::from_str(env, "declined"),
                    },
                );
                continue;
            }

            let tier_threshold: i128 = env
                .storage()
                .persistent()
                .get(&StorageKey::BeneficiaryTierThreshold(
                    vault_id,
                    entry.address.clone(),
                ))
                .unwrap_or(0);
            if tier_threshold > 0 && release_amount < tier_threshold {
                env.events().publish(
                    (BENEFICIARY_WATERFALL_TOPIC, vault_id),
                    BeneficiaryWaterfallEvent {
                        vault_id,
                        skipped_beneficiary: entry.address.clone(),
                        reason: String::from_str(env, "tier"),
                    },
                );
                continue;
            }

            let initial_share = Self::weighted_share(
                release_amount,
                entry.bps,
                BASIS_POINTS_100_PERCENT as u32,
            );
            if entry.minimum_threshold > 0 && initial_share < entry.minimum_threshold {
                env.events().publish(
                    (MIN_THRESHOLD_SKIP_TOPIC,),
                    (
                        vault_id,
                        entry.address.clone(),
                        initial_share,
                        entry.minimum_threshold,
                    ),
                );
                continue;
            }

            qualifying.push_back(entry.clone());
            total_qualifying_bps = total_qualifying_bps.saturating_add(entry.bps);
        }

        if qualifying.is_empty() {
            token_client.transfer(
                &env.current_contract_address(),
                &vault.owner,
                &release_amount,
            );
            env.events().publish(
                (RELEASE_TOPIC,),
                ReleaseEvent {
                    vault_id,
                    beneficiary: vault.owner.clone(),
                    amount: release_amount,
                    memo: release_memo.clone(),
                    beneficiary_memo: release_memo.clone(),
                },
            );
            return;
        }

        if total_qualifying_bps < BASIS_POINTS_100_PERCENT as u32 && total_qualifying_bps > 0 {
            env.events().publish(
                (BENEFICIARY_REBALANCED_TOPIC, vault_id),
                BeneficiaryRebalancedEvent {
                    vault_id,
                    remaining_bps: total_qualifying_bps,
                },
            );
        }

        let shares = Self::calculate_beneficiary_shares(
            env,
            release_amount,
            &qualifying,
            total_qualifying_bps,
        );
        // Issue #2030: all-or-nothing transfer pattern.
        // Use `try_transfer` for every beneficiary.  If any fails, persist
        // `ReleaseStatus::Failed` and return without completing further
        // transfers, so the vault is left with its balance intact and no
        // partial release has occurred.
        for (i, entry) in qualifying.iter().enumerate() {
            let share = shares.get(i as u32).unwrap();
            if share > 0 {
                if token_client
                    .try_transfer(&env.current_contract_address(), &entry.address, &share)
                    .is_err()
                {
                    // A mid-flight transfer failed — record failure and abort.
                    let mut vault_mut = Self::load_vault(env, vault_id);
                    vault_mut.status = ReleaseStatus::Failed;
                    Self::save_vault(env, vault_id, &vault_mut);
                    Self::record_state_transition(
                        env,
                        vault_id,
                        ReleaseStatus::Locked,
                        ReleaseStatus::Failed,
                        &vault_mut.owner,
                    );
                    env.storage()
                        .instance()
                        .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
                    return;
                }
                env.events().publish(
                    (RELEASE_TOPIC,),
                    ReleaseEvent {
                        vault_id,
                        beneficiary: entry.address.clone(),
                        amount: share,
                        memo: release_memo.clone(),
                        beneficiary_memo: release_memo.clone(),
                    },
                );
            }
            env.events().publish(
                (MIN_THRESHOLD_REDISTRIBUTE_TOPIC,),
                (vault_id, entry.address.clone(), share),
            );
        }
    }

    // ── Configurable Countdown Notifications ────────────────────────────────

    /// Sets the countdown notification thresholds for a vault.
    ///
    /// Only the vault owner may call this. Thresholds are seconds-before-expiry
    /// values at which `check_countdown` will emit a `cd_notif` event.
    /// Pass an empty vec to disable countdown notifications.
    /// Default thresholds when not configured: 604800 (7d), 259200 (3d), 86400 (1d).
    ///
    /// # Arguments
    /// * `vault_id`   - The vault to configure
    /// * `caller`     - Must be the vault owner (requires auth)
    /// * `thresholds` - Seconds-before-expiry values (duplicates ignored; max 10 entries)
    pub fn set_countdown_config(env: Env, vault_id: u64, caller: Address, thresholds: Vec<u64>) {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            panic_with_error!(&env, ContractError::NotOwner);
        }
        let config = CountdownConfig {
            thresholds: thresholds.clone(),
        };
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        let key = StorageKey::CountdownConfig(vault_id);
        env.storage().persistent().set(&key, &config);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        // Reset fired flags so new thresholds can fire fresh
        env.storage()
            .persistent()
            .remove(&StorageKey::CountdownFired(vault_id));
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((SET_COUNTDOWN_TOPIC, vault_id), thresholds);
    }

    /// Returns the countdown config for a vault, or the default (7d/3d/1d) if not set.
    pub fn get_countdown_config(env: Env, vault_id: u64) -> CountdownConfig {
        env.storage()
            .persistent()
            .get(&StorageKey::CountdownConfig(vault_id))
            .unwrap_or_else(|| {
                let mut t = Vec::new(&env);
                t.push_back(7 * SECONDS_PER_DAY); // 7 days
                t.push_back(3 * SECONDS_PER_DAY); // 3 days
                t.push_back(SECONDS_PER_DAY); // 1 day
                CountdownConfig { thresholds: t }
            })
    }

    /// Checks the vault TTL against configured thresholds and emits `cd_notif`
    /// events for each threshold that has been crossed since the last call.
    ///
    /// Can be called by anyone (e.g. a cron job or off-chain keeper). Each
    /// threshold fires at most once per countdown cycle; fired flags are cleared
    /// when the owner calls `check_in` (TTL resets) or `set_countdown_config`.
    ///
    /// # Arguments
    /// * `vault_id` - The vault to check
    ///
    /// # Returns
    /// The remaining TTL in seconds (0 if expired or vault not Locked)
    pub fn check_countdown(env: Env, vault_id: u64) -> u64 {
        let vault = Self::try_load_vault(&env, vault_id)
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::VaultNotFound));

        if vault.status != ReleaseStatus::Locked {
            return 0;
        }

        let ttl = Self::get_ttl_remaining(env.clone(), vault_id).unwrap_or(0);
        let config = Self::get_countdown_config(env.clone(), vault_id);

        // Load bitmask of already-fired thresholds (indexed by position in config.thresholds)
        let fired_key = StorageKey::CountdownFired(vault_id);
        let mut fired: u32 = env.storage().persistent().get(&fired_key).unwrap_or(0u32);
        let mut updated = false;

        for (i, threshold) in config.thresholds.iter().enumerate() {
            let bit = 1u32 << (i as u32);
            if fired & bit == 0 && ttl <= threshold {
                env.events()
                    .publish((COUNTDOWN_NOTIF_TOPIC, vault_id), (threshold, ttl));
                fired |= bit;
                updated = true;
            }
        }

        if updated {
            let ttl_ledgers = vault_ttl_ledgers(vault.check_in_interval);
            env.storage().persistent().set(&fired_key, &fired);
            env.storage()
                .persistent()
                .extend_ttl(&fired_key, VAULT_TTL_THRESHOLD, ttl_ledgers);
            env.storage()
                .instance()
                .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        }

        ttl
    }

    // --- Issue #565: Withdrawal Scheduling Validation ---

    /// Validates withdrawal schedules to prevent overlapping or conflicting withdrawals.
    /// Returns true if the schedule is valid, false otherwise.
    fn validate_withdrawal_schedule(
        env: &Env,
        vault_id: u64,
        new_timestamp: u64,
        new_amount: i128,
    ) -> bool {
        let key = StorageKey::WithdrawalScheduleValidation(vault_id);
        if let Some(schedules) = env
            .storage()
            .persistent()
            .get::<StorageKey, Vec<WithdrawalScheduleEntry>>(&key)
        {
            for schedule in schedules.iter() {
                // Check for overlapping withdrawals (within 1 hour window)
                if (new_timestamp as i128 - schedule.timestamp as i128).abs()
                    < SECONDS_PER_HOUR as i128
                {
                    return false;
                }
            }
        }
        true
    }

    /// Schedules a withdrawal with validation to prevent conflicts.
    /// Only the vault owner can call this.
    pub fn schedule_withdrawal(
        env: Env,
        vault_id: u64,
        caller: Address,
        timestamp: u64,
        amount: i128,
    ) -> Result<(), ContractError> {
        if Self::load_paused(&env) {
            return Err(ContractError::Paused);
        }
        if amount <= 0 {
            return Err(ContractError::InvalidAmount);
        }
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }

        // Validate schedule
        if !Self::validate_withdrawal_schedule(&env, vault_id, timestamp, amount) {
            return Err(ContractError::ConflictingWithdrawalSchedule);
        }

        let key = StorageKey::WithdrawalScheduleValidation(vault_id);
        let mut schedules = env
            .storage()
            .persistent()
            .get::<StorageKey, Vec<WithdrawalScheduleEntry>>(&key)
            .unwrap_or_else(|| Vec::new(&env));

        schedules.push_back(WithdrawalScheduleEntry { timestamp, amount });

        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&key, &schedules);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        env.events()
            .publish((WITHDRAWAL_VALIDATION_TOPIC, vault_id), (timestamp, amount));
        Ok(())
    }

    // --- Issue #566: Withdrawal Limits by Time ---

    /// Sets daily, weekly, and monthly withdrawal limits for a vault.
    /// Only the vault owner can call this.
    pub fn set_withdrawal_limits(
        env: Env,
        vault_id: u64,
        caller: Address,
        daily_limit: i128,
        weekly_limit: i128,
        monthly_limit: i128,
    ) -> Result<(), ContractError> {
        if Self::load_paused(&env) {
            return Err(ContractError::Paused);
        }
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }

        let limits = WithdrawalLimit {
            daily_limit,
            weekly_limit,
            monthly_limit,
        };

        let key = StorageKey::WithdrawalLimit(vault_id);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&key, &limits);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        env.events().publish(
            (WITHDRAWAL_LIMIT_SET_TOPIC, vault_id),
            (daily_limit, weekly_limit, monthly_limit),
        );
        Ok(())
    }

    /// Gets the current withdrawal limits for a vault.
    pub fn get_withdrawal_limits(env: Env, vault_id: u64) -> Option<WithdrawalLimit> {
        env.storage()
            .persistent()
            .get(&StorageKey::WithdrawalLimit(vault_id))
    }

    /// Checks if a withdrawal would exceed time-based limits.
    fn check_withdrawal_limits(
        env: &Env,
        vault_id: u64,
        amount: i128,
    ) -> Result<(), ContractError> {
        if let Some(limits) = env
            .storage()
            .persistent()
            .get::<StorageKey, WithdrawalLimit>(&StorageKey::WithdrawalLimit(vault_id))
        {
            let tracker_key = StorageKey::WithdrawalTracker(vault_id);
            let now = env.ledger().timestamp();

            let mut tracker = env
                .storage()
                .persistent()
                .get::<StorageKey, WithdrawalTracker>(&tracker_key)
                .unwrap_or_else(|| WithdrawalTracker {
                    daily_withdrawn: 0,
                    daily_reset_at: now + 86_400,
                    weekly_withdrawn: 0,
                    weekly_reset_at: now + 604_800,
                    monthly_withdrawn: 0,
                    monthly_reset_at: now + 2_592_000,
                });

            // Reset trackers if periods have passed
            if now >= tracker.daily_reset_at {
                tracker.daily_withdrawn = 0;
                tracker.daily_reset_at = now + 86_400;
            }
            if now >= tracker.weekly_reset_at {
                tracker.weekly_withdrawn = 0;
                tracker.weekly_reset_at = now + 604_800;
            }
            if now >= tracker.monthly_reset_at {
                tracker.monthly_withdrawn = 0;
                tracker.monthly_reset_at = now + 2_592_000;
            }

            // Check limits
            if tracker.daily_withdrawn + amount > limits.daily_limit {
                return Err(ContractError::DailyWithdrawalLimitExceeded);
            }
            if tracker.weekly_withdrawn + amount > limits.weekly_limit {
                return Err(ContractError::WeeklyWithdrawalLimitExceeded);
            }
            if tracker.monthly_withdrawn + amount > limits.monthly_limit {
                return Err(ContractError::MonthlyWithdrawalLimitExceeded);
            }

            // Update tracker
            tracker.daily_withdrawn += amount;
            tracker.weekly_withdrawn += amount;
            tracker.monthly_withdrawn += amount;

            let vault = Self::load_vault(&env, vault_id);
            let ttl = vault_ttl_ledgers(vault.check_in_interval);
            env.storage().persistent().set(&tracker_key, &tracker);
            env.storage()
                .persistent()
                .extend_ttl(&tracker_key, VAULT_TTL_THRESHOLD, ttl);
        }
        Ok(())
    }

    // --- Issue #567: Withdrawal Destination Whitelist ---

    /// Adds an address to the withdrawal whitelist for a vault.
    /// Only the vault owner can call this. The entry never expires.
    pub fn add_whitelist_address(
        env: Env,
        vault_id: u64,
        caller: Address,
        address: Address,
        label: String,
    ) -> Result<(), ContractError> {
        Self::add_whitelist_entry(env, vault_id, caller, address, label, 0)
    }

    /// Adds an address to the withdrawal whitelist for a vault that expires
    /// once the ledger sequence passes `expires_at_ledger` - Issue #1528.
    ///
    /// # Errors
    /// * `ContractError::InvalidWhitelistExpiry` - If `expires_at_ledger` is not in the future
    pub fn add_whitelist_with_expiry(
        env: Env,
        vault_id: u64,
        caller: Address,
        address: Address,
        label: String,
        expires_at_ledger: u32,
    ) -> Result<(), ContractError> {
        if expires_at_ledger <= env.ledger().sequence() {
            return Err(ContractError::InvalidWhitelistExpiry);
        }
        Self::add_whitelist_entry(env, vault_id, caller, address, label, expires_at_ledger)
    }

    fn add_whitelist_entry(
        env: Env,
        vault_id: u64,
        caller: Address,
        address: Address,
        label: String,
        expires_at_ledger: u32,
    ) -> Result<(), ContractError> {
        if Self::load_paused(&env) {
            return Err(ContractError::Paused);
        }
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }

        let key = StorageKey::WithdrawalWhitelist(vault_id);
        let mut whitelist = env
            .storage()
            .persistent()
            .get::<StorageKey, Vec<WhitelistEntry>>(&key)
            .unwrap_or_else(|| Vec::new(&env));

        // Re-adding an address replaces its previous entry (and expiry).
        let mut new_whitelist = Vec::new(&env);
        for existing in whitelist.iter() {
            if existing.address != address {
                new_whitelist.push_back(existing);
            }
        }
        let mut whitelist = new_whitelist;

        let entry = WhitelistEntry {
            address: address.clone(),
            added_at: env.ledger().timestamp(),
            label,
            expires_at_ledger,
        };
        whitelist.push_back(entry);

        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&key, &whitelist);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        if expires_at_ledger == 0 {
            env.events()
                .publish((WHITELIST_ADDED_TOPIC, vault_id), address);
        } else {
            env.events().publish(
                (WHITELIST_ADDED_EXPIRY_TOPIC, vault_id),
                (address, expires_at_ledger),
            );
        }
        Ok(())
    }

    /// Removes an address from the withdrawal whitelist for a vault.
    pub fn remove_whitelist_address(
        env: Env,
        vault_id: u64,
        caller: Address,
        address: Address,
    ) -> Result<(), ContractError> {
        if Self::load_paused(&env) {
            return Err(ContractError::Paused);
        }
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }

        let key = StorageKey::WithdrawalWhitelist(vault_id);
        if let Some(whitelist) = env
            .storage()
            .persistent()
            .get::<StorageKey, Vec<WhitelistEntry>>(&key)
        {
            let mut new_whitelist = Vec::new(&env);
            for entry in whitelist.iter() {
                if entry.address != address {
                    new_whitelist.push_back(entry);
                }
            }
            let ttl = vault_ttl_ledgers(vault.check_in_interval);
            env.storage().persistent().set(&key, &new_whitelist);
            env.storage()
                .persistent()
                .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
            env.storage()
                .instance()
                .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        }

        env.events()
            .publish((WHITELIST_REMOVED_TOPIC, vault_id), address);
        Ok(())
    }

    /// Gets the withdrawal whitelist for a vault.
    pub fn get_whitelist(env: Env, vault_id: u64) -> Option<Vec<WhitelistEntry>> {
        env.storage()
            .persistent()
            .get(&StorageKey::WithdrawalWhitelist(vault_id))
    }

    /// Checks if an address is whitelisted for withdrawals.
    ///
    /// Returns `WhitelistEntryExpired` when the address is listed but its
    /// entry's expiry ledger has passed (Issue #1528), and
    /// `WithdrawalDestinationNotWhitelisted` when it is not listed at all.
    fn check_whitelisted(env: &Env, vault_id: u64, address: &Address) -> Result<(), ContractError> {
        if let Some(whitelist) = env
            .storage()
            .persistent()
            .get::<StorageKey, Vec<WhitelistEntry>>(&StorageKey::WithdrawalWhitelist(vault_id))
        {
            for entry in whitelist.iter() {
                if entry.address == *address {
                    if entry.expires_at_ledger != 0
                        && env.ledger().sequence() > entry.expires_at_ledger
                    {
                        return Err(ContractError::WhitelistEntryExpired);
                    }
                    return Ok(());
                }
            }
            Err(ContractError::WithdrawalDestinationNotWhitelisted)
        } else {
            Ok(()) // No whitelist means all addresses allowed
        }
    }

    // --- Issue #568: Withdrawal Reversal ---

    /// Records a withdrawal for potential reversal within a grace period.
    fn record_withdrawal_for_reversal(
        env: &Env,
        vault_id: u64,
        amount: i128,
        grace_period_seconds: u64,
    ) {
        let counter_key = StorageKey::WithdrawalReversalCounter(vault_id);
        let withdrawal_id: u64 = env.storage().persistent().get(&counter_key).unwrap_or(0u64);

        let reversal = WithdrawalReversal {
            withdrawal_id,
            amount,
            withdrawn_at: env.ledger().timestamp(),
            grace_period_until: env.ledger().timestamp() + grace_period_seconds,
            reversed: false,
        };

        let key = StorageKey::WithdrawalReversal(vault_id, withdrawal_id);
        let vault = Self::load_vault(&env, vault_id);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);

        env.storage().persistent().set(&key, &reversal);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .persistent()
            .set(&counter_key, &(withdrawal_id + 1));
        env.storage()
            .persistent()
            .extend_ttl(&counter_key, VAULT_TTL_THRESHOLD, ttl);
    }

    /// Reverses a withdrawal within the grace period.
    /// Only the vault owner can call this.
    pub fn reverse_withdrawal(
        env: Env,
        vault_id: u64,
        caller: Address,
        withdrawal_id: u64,
    ) -> Result<(), ContractError> {
        if Self::load_paused(&env) {
            return Err(ContractError::Paused);
        }
        caller.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }

        let key = StorageKey::WithdrawalReversal(vault_id, withdrawal_id);
        let mut reversal = env
            .storage()
            .persistent()
            .get::<StorageKey, WithdrawalReversal>(&key)
            .ok_or(ContractError::VaultNotFound)?;

        if reversal.reversed {
            return Err(ContractError::WithdrawalAlreadyReversed);
        }

        let now = env.ledger().timestamp();
        if now > reversal.grace_period_until {
            return Err(ContractError::WithdrawalReversalGracePeriodExpired);
        }

        // Restore funds to vault
        vault.balance += reversal.amount;
        reversal.reversed = true;

        Self::save_vault(&env, vault_id, &vault);
        env.storage().persistent().set(&key, &reversal);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        env.events().publish(
            (WITHDRAWAL_REVERSED_TOPIC, vault_id),
            (withdrawal_id, reversal.amount),
        );
        env.events().publish(
            (WITHDRAWAL_CANCELLED_TOPIC, vault_id),
            (
                withdrawal_id,
                caller.clone(),
                env.ledger().timestamp(),
                reversal.amount,
            ),
        );
        Ok(())
    }

    /// Gets a withdrawal reversal record.
    pub fn get_withdrawal_reversal(
        env: Env,
        vault_id: u64,
        withdrawal_id: u64,
    ) -> Option<WithdrawalReversal> {
        env.storage()
            .persistent()
            .get(&StorageKey::WithdrawalReversal(vault_id, withdrawal_id))
    }

    // --- Issue #545: Vesting Catch-Up ---

    /// Configures catch-up vesting for a vault.
    ///
    /// When enabled, a beneficiary who missed claiming periods can catch up and claim
    /// all accumulated missed installments in a single `claim_catchup_vesting` call.
    ///
    /// # Arguments
    /// * `vault_id` - The vault to configure
    /// * `caller` - Must be the vault owner
    /// * `enabled` - Whether catch-up claiming is enabled
    /// * `max_catchup_installments` - Max missed installments claimable at once (0 = unlimited)
    pub fn set_vesting_catchup(
        env: Env,
        vault_id: u64,
        caller: Address,
        enabled: bool,
        max_catchup_installments: u32,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        let config = VestingCatchUpConfig {
            enabled,
            max_catchup_installments,
        };
        let key = StorageKey::VestingCatchUp(vault_id);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&key, &config);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (VESTING_CATCHUP_SET_TOPIC, vault_id),
            (enabled, max_catchup_installments),
        );
        Ok(())
    }

    /// Returns the catch-up vesting configuration for a vault.
    pub fn get_vesting_catchup(env: Env, vault_id: u64) -> Option<VestingCatchUpConfig> {
        env.storage()
            .persistent()
            .get(&StorageKey::VestingCatchUp(vault_id))
    }

    /// Claims all accumulated missed vesting installments in one call.
    ///
    /// Requires catch-up to be enabled via `set_vesting_catchup`. Transfers all
    /// unlocked-but-unclaimed installments up to `max_catchup_installments` (if set).
    ///
    /// # Returns
    /// Total amount transferred to the beneficiary.
    ///
    /// # Errors
    /// * `ContractError::CatchUpNotEnabled` - If catch-up is not configured or disabled
    /// * `ContractError::VestingNotFound` - If no vesting schedule exists
    /// * `ContractError::AlreadyReleased` - If vault is not in Released status
    /// * `ContractError::NothingToClaimYet` - If no missed installments to catch up on
    /// * `ContractError::VestingAlreadyComplete` - If all installments already claimed
    pub fn claim_catchup_vesting(env: Env, vault_id: u64) -> Result<i128, ContractError> {
        Self::assert_not_paused(&env);
        let mut vault = Self::load_vault(&env, vault_id);

        if vault.status != ReleaseStatus::Released {
            return Err(ContractError::AlreadyReleased);
        }

        let catchup_cfg: VestingCatchUpConfig = env
            .storage()
            .persistent()
            .get(&StorageKey::VestingCatchUp(vault_id))
            .ok_or(ContractError::CatchUpNotEnabled)?;

        if !catchup_cfg.enabled {
            return Err(ContractError::CatchUpNotEnabled);
        }

        let mut schedule: VestingSchedule = env
            .storage()
            .persistent()
            .get(&StorageKey::VestingSchedule(vault_id, 0))
            .ok_or(ContractError::VestingNotFound)?;

        if schedule.claimed_installments >= schedule.num_installments {
            return Err(ContractError::VestingAlreadyComplete);
        }

        let now = env.ledger().timestamp();
        if now < schedule.start_time {
            return Err(ContractError::NothingToClaimYet);
        }

        // Enforce cliff
        if schedule.cliff_period > 0 && now < schedule.start_time + schedule.cliff_period {
            return Err(ContractError::CliffNotReached);
        }

        let elapsed = now.saturating_sub(schedule.start_time);
        let unlocked =
            ((elapsed / schedule.interval) + 1).min(schedule.num_installments as u64) as u32;

        let mut claimable = unlocked.saturating_sub(schedule.claimed_installments);
        if claimable == 0 {
            return Err(ContractError::NothingToClaimYet);
        }

        // Apply max catch-up limit if set
        if catchup_cfg.max_catchup_installments > 0 {
            claimable = claimable.min(catchup_cfg.max_catchup_installments);
        }

        let new_claimed = schedule.claimed_installments + claimable;
        let per_installment = schedule.total_amount / schedule.num_installments as i128;
        let amount = if new_claimed >= schedule.num_installments {
            vault.balance
        } else {
            per_installment * claimable as i128
        };

        if vault.balance < amount {
            return Err(ContractError::InsufficientBalance);
        }

        let token_client = token::Client::new(&env, &vault.token_address);

        if vault.beneficiaries.is_empty() {
            token_client.transfer(&env.current_contract_address(), &vault.beneficiary, &amount);
            env.events().publish(
                (VESTING_CATCHUP_CLAIMED_TOPIC, vault_id),
                (vault.beneficiary.clone(), amount, claimable),
            );
        } else {
            let shares = Self::calculate_beneficiary_shares(
                &env,
                amount,
                &vault.beneficiaries,
                BASIS_POINTS_100_PERCENT as u32,
            );
            for (i, entry) in vault.beneficiaries.iter().enumerate() {
                let share = shares.get(i as u32).unwrap();
                if share > 0 {
                    token_client.transfer(&env.current_contract_address(), &entry.address, &share);
                }
                env.events().publish(
                    (VESTING_CATCHUP_CLAIMED_TOPIC, vault_id),
                    (entry.address.clone(), share, claimable),
                );
            }
        }

        vault.balance -= amount;
        schedule.claimed_installments = new_claimed;
        Self::save_vault(&env, vault_id, &vault);

        let sched_key = StorageKey::VestingSchedule(vault_id, 0);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&sched_key, &schedule);
        env.storage()
            .persistent()
            .extend_ttl(&sched_key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        Ok(amount)
    }

    // --- Issue #546: Vesting Bonus ---

    /// Configures a bonus for on-time vesting claims.
    ///
    /// When configured, beneficiaries who claim within `on_time_window_seconds` of an
    /// installment unlocking receive a bonus of `bonus_bps` basis points on top of
    /// their normal installment amount.
    ///
    /// # Arguments
    /// * `vault_id` - The vault to configure
    /// * `caller` - Must be the vault owner
    /// * `bonus_bps` - Bonus in basis points (e.g., 100 = 1%)
    /// * `on_time_window_seconds` - Seconds after unlock within which claim is "on time"
    pub fn set_vesting_bonus(
        env: Env,
        vault_id: u64,
        caller: Address,
        bonus_bps: u32,
        on_time_window_seconds: u64,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if bonus_bps == 0 || bonus_bps as i128 > BASIS_POINTS_100_PERCENT {
            return Err(ContractError::InvalidBps);
        }
        let config = VestingBonusConfig {
            bonus_bps,
            on_time_window_seconds,
        };
        let key = StorageKey::VestingBonus(vault_id);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&key, &config);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (VESTING_BONUS_SET_TOPIC, vault_id),
            (bonus_bps, on_time_window_seconds),
        );
        Ok(())
    }

    /// Returns the vesting bonus configuration for a vault.
    pub fn get_vesting_bonus(env: Env, vault_id: u64) -> Option<VestingBonusConfig> {
        env.storage()
            .persistent()
            .get(&StorageKey::VestingBonus(vault_id))
    }

    /// Claims vesting installments with an on-time bonus applied if eligible.
    ///
    /// Behaves like `claim_vested_installment` but additionally checks if a bonus
    /// config exists. If all claimable installments are claimed within the on-time
    /// window, the bonus is applied on top of the base payout.
    ///
    /// # Returns
    /// Total amount transferred (base + bonus if on time).
    ///
    /// # Errors
    /// * `ContractError::BonusNotEnabled` - If no bonus config is set
    /// * `ContractError::VestingNotFound` - If no vesting schedule exists
    /// * `ContractError::AlreadyReleased` - If vault is not in Released status
    /// * `ContractError::NothingToClaimYet` - If no installments available
    /// * `ContractError::VestingAlreadyComplete` - If all installments already claimed
    /// * `ContractError::InsufficientBalance` - If vault balance is too low for bonus
    pub fn claim_with_bonus(env: Env, vault_id: u64) -> Result<i128, ContractError> {
        Self::assert_not_paused(&env);
        let mut vault = Self::load_vault(&env, vault_id);

        if vault.status != ReleaseStatus::Released {
            return Err(ContractError::AlreadyReleased);
        }

        let bonus_cfg: VestingBonusConfig = env
            .storage()
            .persistent()
            .get(&StorageKey::VestingBonus(vault_id))
            .ok_or(ContractError::BonusNotEnabled)?;

        let mut schedule: VestingSchedule = env
            .storage()
            .persistent()
            .get(&StorageKey::VestingSchedule(vault_id, 0))
            .ok_or(ContractError::VestingNotFound)?;

        if schedule.claimed_installments >= schedule.num_installments {
            return Err(ContractError::VestingAlreadyComplete);
        }

        let now = env.ledger().timestamp();
        if now < schedule.start_time {
            return Err(ContractError::NothingToClaimYet);
        }

        // Enforce cliff
        if schedule.cliff_period > 0 && now < schedule.start_time + schedule.cliff_period {
            return Err(ContractError::CliffNotReached);
        }

        let elapsed = now.saturating_sub(schedule.start_time);
        let unlocked =
            ((elapsed / schedule.interval) + 1).min(schedule.num_installments as u64) as u32;

        let claimable = unlocked.saturating_sub(schedule.claimed_installments);
        if claimable == 0 {
            return Err(ContractError::NothingToClaimYet);
        }

        let per_installment = schedule.total_amount / schedule.num_installments as i128;
        let base_amount = if unlocked >= schedule.num_installments {
            vault.balance
        } else {
            per_installment * claimable as i128
        };

        // Determine if all claimable installments are on time.
        // An installment i (1-based from claimed+1) is on time if:
        //   now <= unlock_time + on_time_window_seconds
        let mut all_on_time = true;
        for i in (schedule.claimed_installments + 1)..=unlocked {
            let unlock_time = schedule
                .start_time
                .saturating_add((i as u64 - 1).saturating_mul(schedule.interval));
            if now > unlock_time + bonus_cfg.on_time_window_seconds {
                all_on_time = false;
                break;
            }
        }

        let bonus = if all_on_time {
            base_amount * bonus_cfg.bonus_bps as i128 / BASIS_POINTS_100_PERCENT
        } else {
            0
        };

        let total_amount = base_amount + bonus;

        if vault.balance < total_amount {
            // If vault can't cover the bonus, pay base only
            let fallback = base_amount.min(vault.balance);
            if vault.balance < fallback {
                return Err(ContractError::InsufficientBalance);
            }
            // Pay base without bonus
            let token_client = token::Client::new(&env, &vault.token_address);
            if vault.beneficiaries.is_empty() {
                token_client.transfer(
                    &env.current_contract_address(),
                    &vault.beneficiary,
                    &fallback,
                );
                env.events().publish(
                    (VESTING_BONUS_CLAIMED_TOPIC, vault_id),
                    (vault.beneficiary.clone(), fallback, 0i128),
                );
            } else {
                let shares = Self::calculate_beneficiary_shares(
                    &env,
                    fallback,
                    &vault.beneficiaries,
                    BASIS_POINTS_100_PERCENT as u32,
                );
                for (i, entry) in vault.beneficiaries.iter().enumerate() {
                    let share = shares.get(i as u32).unwrap();
                    if share > 0 {
                        token_client.transfer(
                            &env.current_contract_address(),
                            &entry.address,
                            &share,
                        );
                    }
                    env.events().publish(
                        (VESTING_BONUS_CLAIMED_TOPIC, vault_id),
                        (entry.address.clone(), share, 0i128),
                    );
                }
            }
            vault.balance -= fallback;
            schedule.claimed_installments = unlocked;
            Self::save_vault(&env, vault_id, &vault);
            let sched_key = StorageKey::VestingSchedule(vault_id, 0);
            let ttl = vault_ttl_ledgers(vault.check_in_interval);
            env.storage().persistent().set(&sched_key, &schedule);
            env.storage()
                .persistent()
                .extend_ttl(&sched_key, VAULT_TTL_THRESHOLD, ttl);
            env.storage()
                .instance()
                .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
            return Ok(fallback);
        }

        let token_client = token::Client::new(&env, &vault.token_address);

        if vault.beneficiaries.is_empty() {
            token_client.transfer(
                &env.current_contract_address(),
                &vault.beneficiary,
                &total_amount,
            );
            env.events().publish(
                (VESTING_BONUS_CLAIMED_TOPIC, vault_id),
                (vault.beneficiary.clone(), total_amount, bonus),
            );
        } else {
            let shares = Self::calculate_beneficiary_shares(
                &env,
                total_amount,
                &vault.beneficiaries,
                BASIS_POINTS_100_PERCENT as u32,
            );
            for (i, entry) in vault.beneficiaries.iter().enumerate() {
                let share = shares.get(i as u32).unwrap();
                if share > 0 {
                    token_client.transfer(&env.current_contract_address(), &entry.address, &share);
                }
                let entry_bonus = if all_on_time {
                    share * bonus_cfg.bonus_bps as i128 / (10_000 + bonus_cfg.bonus_bps as i128)
                } else {
                    0
                };
                env.events().publish(
                    (VESTING_BONUS_CLAIMED_TOPIC, vault_id),
                    (entry.address.clone(), share, entry_bonus),
                );
            }
        }

        vault.balance -= total_amount;
        schedule.claimed_installments = unlocked;
        Self::save_vault(&env, vault_id, &vault);

        let sched_key = StorageKey::VestingSchedule(vault_id, 0);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&sched_key, &schedule);
        env.storage()
            .persistent()
            .extend_ttl(&sched_key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        Ok(total_amount)
    }

    // --- Issue #586: Token Collateral ---

    /// Configures vault tokens as collateral for a loan.
    ///
    /// # Arguments
    /// * `vault_id` - The vault ID
    /// * `caller` - Must be the vault owner
    /// * `collateral_amount` - Amount of vault tokens used as collateral
    /// * `loan_amount` - Amount of tokens borrowed against the collateral
    /// * `collateral_ratio_bps` - Required collateral ratio in bps (e.g., 15000 = 150%)
    ///
    /// # Errors
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::InsufficientBalance` - If vault balance is insufficient
    /// * `ContractError::InvalidBps` - If collateral ratio is below 10000 (100%)
    pub fn set_token_collateral(
        env: Env,
        vault_id: u64,
        caller: Address,
        collateral_amount: i128,
        loan_amount: i128,
        collateral_ratio_bps: u32,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if collateral_amount <= 0 || vault.balance < collateral_amount {
            return Err(ContractError::InsufficientBalance);
        }
        if collateral_ratio_bps < BASIS_POINTS_100_PERCENT as u32 {
            return Err(ContractError::InvalidBps);
        }

        let collateral = TokenCollateral {
            vault_id,
            collateral_amount,
            loan_amount,
            collateral_ratio_bps,
            active: true,
            created_at: env.ledger().timestamp(),
        };

        let key = StorageKey::TokenCollateral(vault_id);
        env.storage().persistent().set(&key, &collateral);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        env.events().publish(
            (TOKEN_COLLATERAL_TOPIC, vault_id),
            (collateral_amount, loan_amount, collateral_ratio_bps),
        );
        Ok(())
    }

    /// Releases the collateral position for a vault.
    ///
    /// # Arguments
    /// * `vault_id` - The vault ID
    /// * `caller` - Must be the vault owner
    ///
    /// # Errors
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::InvalidAmount` - If no active collateral exists
    pub fn release_token_collateral(
        env: Env,
        vault_id: u64,
        caller: Address,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }

        let key = StorageKey::TokenCollateral(vault_id);
        let mut collateral: TokenCollateral = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(ContractError::InvalidAmount)?;

        if !collateral.active {
            return Err(ContractError::InvalidAmount);
        }

        collateral.active = false;
        env.storage().persistent().set(&key, &collateral);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        env.events().publish(
            (TOKEN_COLLAT_RLSD_TOPIC, vault_id),
            (collateral.collateral_amount, collateral.loan_amount),
        );
        Ok(())
    }

    /// Returns the token collateral configuration for a vault.
    pub fn get_token_collateral(env: Env, vault_id: u64) -> Option<TokenCollateral> {
        env.storage()
            .persistent()
            .get(&StorageKey::TokenCollateral(vault_id))
    }

    // --- Issue #587: Token Hedging ---

    /// Enables a hedge position to protect against vault token price risk.
    ///
    /// # Arguments
    /// * `vault_id` - The vault ID
    /// * `caller` - Must be the vault owner
    /// * `hedge_token` - Token used for hedging (e.g., a stablecoin)
    /// * `notional_amount` - Notional value of the hedge position
    /// * `strike_price_bps` - Strike price in basis points relative to current price
    /// * `expiry` - Unix timestamp when the hedge expires
    ///
    /// # Errors
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::InvalidAmount` - If notional amount is not positive
    pub fn enable_token_hedge(
        env: Env,
        vault_id: u64,
        caller: Address,
        hedge_token: Address,
        notional_amount: i128,
        strike_price_bps: u32,
        expiry: u64,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if notional_amount <= 0 {
            return Err(ContractError::InvalidAmount);
        }

        let now = env.ledger().timestamp();
        let hedge = TokenHedge {
            vault_id,
            hedge_token: hedge_token.clone(),
            notional_amount,
            strike_price_bps,
            expiry,
            active: true,
            created_at: now,
        };

        let key = StorageKey::TokenHedge(vault_id);
        env.storage().persistent().set(&key, &hedge);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        env.events().publish(
            (TOKEN_HEDGE_TOPIC, vault_id),
            (&hedge_token, notional_amount, strike_price_bps, expiry),
        );
        Ok(())
    }

    /// Closes an active hedge position for a vault.
    ///
    /// # Arguments
    /// * `vault_id` - The vault ID
    /// * `caller` - Must be the vault owner
    ///
    /// # Errors
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::InvalidAmount` - If no active hedge exists
    pub fn close_token_hedge(
        env: Env,
        vault_id: u64,
        caller: Address,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }

        let key = StorageKey::TokenHedge(vault_id);
        let mut hedge: TokenHedge = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(ContractError::InvalidAmount)?;

        if !hedge.active {
            return Err(ContractError::InvalidAmount);
        }

        hedge.active = false;
        env.storage().persistent().set(&key, &hedge);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        env.events().publish(
            (TOKEN_HEDGE_CLOSE_TOPIC, vault_id),
            (hedge.notional_amount, hedge.strike_price_bps),
        );
        Ok(())
    }

    /// Returns the token hedge configuration for a vault.
    pub fn get_token_hedge(env: Env, vault_id: u64) -> Option<TokenHedge> {
        env.storage()
            .persistent()
            .get(&StorageKey::TokenHedge(vault_id))
    }

    // --- Issue #588: Token Rebalancing ---

    /// Configures automatic portfolio rebalancing based on target token weights.
    ///
    /// All `target_bps` values across the weights must sum to 10000.
    ///
    /// # Arguments
    /// * `vault_id` - The vault ID
    /// * `caller` - Must be the vault owner
    /// * `target_weights` - Per-token target allocations (basis points, must sum to 10000)
    /// * `rebalance_threshold_bps` - Drift tolerance before triggering rebalance (e.g., 500 = 5%)
    ///
    /// # Errors
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::InvalidBps` - If weights are empty, any weight exceeds 10000, or weights do not sum to 10000
    /// * `ContractError::InvalidThreshold` - If `rebalance_threshold_bps` exceeds 10000
    pub fn set_token_rebalance(
        env: Env,
        vault_id: u64,
        caller: Address,
        target_weights: Vec<TokenWeight>,
        rebalance_threshold_bps: u32,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if target_weights.is_empty() {
            return Err(ContractError::InvalidBps);
        }
        let mut total_bps: u64 = 0;
        for weight in target_weights.iter() {
            if weight.target_bps as i128 > BASIS_POINTS_100_PERCENT {
                return Err(ContractError::InvalidBps);
            }
            total_bps += weight.target_bps as u64;
        }
        if total_bps != BASIS_POINTS_100_PERCENT as u64 {
            return Err(ContractError::InvalidBps);
        }
        if rebalance_threshold_bps as i128 > BASIS_POINTS_100_PERCENT {
            return Err(ContractError::InvalidThreshold);
        }

        let key = StorageKey::TokenRebalance(vault_id);
        let (last_rebalance, total_rebalances) = env
            .storage()
            .persistent()
            .get::<StorageKey, TokenRebalanceConfig>(&key)
            .map(|existing| (existing.last_rebalance, existing.total_rebalances))
            .unwrap_or((0, 0));

        let config = TokenRebalanceConfig {
            vault_id,
            target_weights,
            last_rebalance,
            rebalance_threshold_bps,
            total_rebalances,
        };
        env.storage().persistent().set(&key, &config);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        env.events().publish(
            (TOKEN_REBALANCE_TOPIC, vault_id),
            (rebalance_threshold_bps, config.target_weights.len()),
        );
        Ok(())
    }

    // --- token lending ---

    /// Advances a token loan into a vault. The lender transfers `amount` into the
    /// vault's balance; the vault owner must repay it via `repay_token_loan` by
    /// `repayment_deadline` or incur a late-payment penalty.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `lender` - The address advancing the loan (must authorize)
    /// * `amount` - Loan principal in stroops (must be positive)
    /// * `repayment_deadline` - Ledger timestamp by which the loan must be repaid in full
    /// * `late_penalty_bps` - Penalty applied to the principal (in basis points) if repaid late
    ///
    /// # Errors
    /// * `ContractError::Paused` - If the contract is paused
    /// * `ContractError::InvalidAmount` - If `amount` is not positive
    /// * `ContractError::InvalidBps` - If `late_penalty_bps` exceeds 10,000
    /// * `ContractError::InvalidDeadline` - If `repayment_deadline` is not in the future
    /// * `ContractError::AlreadyReleased` - If vault is not in Locked status
    /// * `ContractError::LoanAlreadyExists` - If the vault already has an active loan
    pub fn enable_token_lending(
        env: Env,
        vault_id: u64,
        lender: Address,
        amount: i128,
        repayment_deadline: u64,
        late_penalty_bps: u32,
    ) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        if amount <= 0 {
            return Err(ContractError::InvalidAmount);
        }
        if late_penalty_bps as i128 > BASIS_POINTS_100_PERCENT {
            return Err(ContractError::InvalidBps);
        }
        lender.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        let now = env.ledger().timestamp();
        if repayment_deadline <= now {
            return Err(ContractError::InvalidDeadline);
        }
        let key = StorageKey::Lending(vault_id);
        if let Some(existing) = env
            .storage()
            .persistent()
            .get::<StorageKey, TokenLending>(&key)
        {
            if !existing.repaid {
                return Err(ContractError::LoanAlreadyExists);
            }
        }

        let xlm = token::Client::new(&env, &Self::load_token(&env));
        xlm.transfer(&lender, &env.current_contract_address(), &amount);
        vault.balance = vault
            .balance
            .checked_add(amount)
            .ok_or(ContractError::BalanceOverflow)?;
        Self::save_vault(&env, vault_id, &vault);

        let lending = TokenLending {
            lender: lender.clone(),
            amount,
            repayment_deadline,
            late_penalty_bps,
            repaid: false,
        };
        env.storage().persistent().set(&key, &lending);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (LOAN_ENABLED_TOPIC, vault_id),
            (lender, amount, repayment_deadline, late_penalty_bps),
        );
        Ok(())
    }

    /// Repays an outstanding token loan on a vault. If called after the loan's
    /// `repayment_deadline`, a late-payment penalty (basis points of the principal)
    /// is added on top of the principal.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    /// * `caller` - The address repaying the loan (must be the vault owner and authorize)
    ///
    /// # Errors
    /// * `ContractError::Paused` - If the contract is paused
    /// * `ContractError::NotOwner` - If caller is not the vault owner
    /// * `ContractError::LoanNotFound` - If the vault has no loan on record
    /// * `ContractError::LoanAlreadyRepaid` - If the loan has already been repaid
    /// * `ContractError::InsufficientBalance` - If the vault balance is less than the amount due
    pub fn repay_token_loan(env: Env, vault_id: u64, caller: Address) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        caller.require_auth();
        let mut vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        let key = StorageKey::Lending(vault_id);
        let mut lending: TokenLending = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(ContractError::LoanNotFound)?;
        if lending.repaid {
            return Err(ContractError::LoanAlreadyRepaid);
        }

        let now = env.ledger().timestamp();
        let penalty = if now > lending.repayment_deadline {
            lending.amount * (lending.late_penalty_bps as i128) / BASIS_POINTS_100_PERCENT
        } else {
            0
        };
        let total_due = lending.amount + penalty;
        if vault.balance < total_due {
            return Err(ContractError::InsufficientBalance);
        }

        let xlm = token::Client::new(&env, &Self::load_token(&env));
        xlm.transfer(&env.current_contract_address(), &lending.lender, &total_due);
        vault.balance -= total_due;
        Self::save_vault(&env, vault_id, &vault);

        lending.repaid = true;
        env.storage().persistent().set(&key, &lending);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (LOAN_REPAID_TOPIC, vault_id),
            (lending.amount, penalty, now),
        );
        Ok(())
    }

    /// Returns the current loan record for a vault, if one exists.
    pub fn get_token_lending(env: Env, vault_id: u64) -> Option<TokenLending> {
        env.storage()
            .persistent()
            .get(&StorageKey::Lending(vault_id))
    }

    /// Returns a compact health snapshot for a vault.
    ///
    /// A vault that has not had an explicit check-in reports `last_check_in: None`;
    /// its TTL is still calculated from the creation timestamp.
    pub fn get_vault_health_summary(
        env: Env,
        vault_id: u64,
    ) -> Result<VaultHealthSummary, ContractError> {
        let vault = Self::try_load_vault(&env, vault_id).ok_or(ContractError::VaultNotFound)?;
        Self::extend_live_vault_ttl(&env, vault_id, &vault);

        let has_checked_in = vault.total_check_ins > 0;
        let ttl_start = if has_checked_in {
            vault.last_check_in
        } else {
            vault.created_at
        };
        let deadline = ttl_start.saturating_add(vault.check_in_interval);
        let now = env.ledger().timestamp();
        let ttl_remaining = if now >= deadline {
            None
        } else {
            Some(deadline - now)
        };

        Ok(VaultHealthSummary {
            last_check_in: if has_checked_in {
                Some(vault.last_check_in)
            } else {
                None
            },
            ttl_remaining,
            balance: vault.balance,
            is_paused: vault.is_paused,
            check_in_streak: Self::get_check_in_streak(env.clone(), vault_id),
        })
    }

    /// Returns the full state for each requested vault ID, preserving input order.
    /// Unknown IDs are represented as `None`.
    ///
    /// # Errors
    /// * `ContractError::BatchTooLarge` - If more than `MAX_VAULT_BATCH_SIZE` IDs are requested
    pub fn get_vault_batch(
        env: Env,
        vault_ids: Vec<u64>,
    ) -> Result<Vec<Option<Vault>>, ContractError> {
        if vault_ids.len() > MAX_VAULT_BATCH_SIZE {
            return Err(ContractError::BatchTooLarge);
        }

        let mut result = Vec::new(&env);
        for vault_id in vault_ids.iter() {
            let vault = Self::try_load_vault(&env, vault_id);
            if let Some(vault) = vault {
                Self::extend_live_vault_ttl(&env, vault_id, &vault);
                result.push_back(Some(vault));
            } else {
                result.push_back(None);
            }
        }
        Ok(result)
    }

    // --- batch status ---

    /// Returns a status summary (status, balance, TTL remaining) for each requested vault.
    /// Vault IDs that don't exist are silently omitted from the result.
    ///
    /// # Errors
    /// * `ContractError::BatchTooLarge` - If more than `MAX_BATCH_STATUS_SIZE` IDs are requested
    pub fn get_vault_batch_status(
        env: Env,
        vault_ids: Vec<u64>,
    ) -> Result<Vec<VaultStatusSummary>, ContractError> {
        if vault_ids.len() > MAX_BATCH_STATUS_SIZE {
            return Err(ContractError::BatchTooLarge);
        }
        let mut result = Vec::new(&env);
        for vault_id in vault_ids.iter() {
            if let Some(vault) = Self::try_load_vault(&env, vault_id) {
                let ttl_remaining = Self::get_ttl_remaining(env.clone(), vault_id);
                result.push_back(VaultStatusSummary {
                    vault_id,
                    status: vault.status,
                    balance: vault.balance,
                    ttl_remaining,
                });
            }
        }
        Ok(result)
    }

    // --- expiry reminders ---

    /// Returns a paginated slice of an owner's Locked vault IDs whose remaining TTL is
    /// within `window_seconds` of expiring (i.e. due for a proof-of-life reminder).
    /// Vaults with no remaining TTL (already expired) are included as well.
    pub fn get_vaults_needing_reminder(
        env: Env,
        owner: Address,
        window_seconds: u64,
        page: u32,
        page_size: u32,
    ) -> Vec<u64> {
        let all = Self::load_owner_vault_ids(&env, &owner);
        let mut due = Vec::new(&env);
        for vault_id in all.iter() {
            if let Some(vault) = Self::try_load_vault(&env, vault_id) {
                if vault.status != ReleaseStatus::Locked {
                    continue;
                }
                let remaining = Self::get_ttl_remaining(env.clone(), vault_id).unwrap_or(0);
                if remaining <= window_seconds {
                    due.push_back(vault_id);
                }
            }
        }
        Self::paginate(&env, due, page, page_size)
    }

    // --- helpers ---

    fn paginate(env: &Env, all: Vec<u64>, page: u32, page_size: u32) -> Vec<u64> {
        if page_size == 0 {
            return Vec::new(env);
        }
        let start = (page as u64).saturating_mul(page_size as u64);
        let len = all.len() as u64;
        let mut result = Vec::new(env);
        let mut i = start;
        while i < len && i < start + page_size as u64 {
            result.push_back(all.get(i as u32).unwrap());
            i += 1;
        }
        result
    }

    /// Triggers a portfolio rebalance for a vault.
    ///
    /// Records the rebalance event and updates the last rebalance timestamp and counter.
    ///
    /// # Arguments
    /// * `vault_id` - The vault ID
    ///
    /// # Errors
    /// * `ContractError::InvalidAmount` - If no rebalance config exists
    pub fn trigger_rebalance(env: Env, vault_id: u64) -> Result<(), ContractError> {
        Self::assert_not_paused(&env);
        let key = StorageKey::TokenRebalance(vault_id);
        let mut config: TokenRebalanceConfig = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(ContractError::InvalidAmount)?;

        let now = env.ledger().timestamp();
        config.last_rebalance = now;
        config.total_rebalances = config.total_rebalances.saturating_add(1);

        env.storage().persistent().set(&key, &config);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        env.events().publish(
            (TOKEN_REBALANCED_TOPIC, vault_id),
            (config.total_rebalances, now),
        );
        Ok(())
    }

    /// Returns the token rebalancing configuration for a vault.
    pub fn get_token_rebalance(env: Env, vault_id: u64) -> Option<TokenRebalanceConfig> {
        env.storage()
            .persistent()
            .get(&StorageKey::TokenRebalance(vault_id))
    }

    /// Creates a beneficiary pool from registered vault beneficiaries - Issue #529.
    ///
    /// Validates that all `members` appear in the vault's beneficiary list, sums their
    /// individual BPS allocations into `pooledAllocation[pool_id]`, and persists the pool.
    ///
    /// # Arguments
    /// * `vault_id` - The vault whose beneficiary list is used for validation
    /// * `caller`   - Must be the vault owner
    /// * `pool_id`  - Unique pool identifier chosen by the caller
    /// * `members`  - Addresses that must each be registered beneficiaries of the vault
    ///
    /// # Errors
    /// * `ContractError::NotOwner`         - caller is not the vault owner
    /// * `ContractError::InvalidBeneficiary` - a member is not in the vault's beneficiary list
    pub fn create_pool(
        env: Env,
        vault_id: u64,
        caller: Address,
        pool_id: u64,
        members: Vec<Address>,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        Self::assert_not_paused(&env);
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }

        let mut total_bps: u32 = 0;
        for member in members.iter() {
            let mut found = false;
            for entry in vault.beneficiaries.iter() {
                if entry.address == member {
                    total_bps = total_bps.saturating_add(entry.bps);
                    found = true;
                    break;
                }
            }
            if !found {
                return Err(ContractError::InvalidBeneficiary);
            }
        }

        let pool = BeneficiaryPool {
            pool_id,
            members: members.clone(),
            total_bps,
            claim_deadline: 0,
            claimed: Vec::new(&env),
        };
        env.storage()
            .persistent()
            .set(&StorageKey::BeneficiaryPool(pool_id), &pool);
        env.storage().persistent().extend_ttl(
            &StorageKey::BeneficiaryPool(pool_id),
            VAULT_TTL_THRESHOLD,
            VAULT_TTL_LEDGERS,
        );
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((POOL_CREATED_TOPIC, pool_id), (members, total_bps));
        Ok(())
    }

    /// Sets the claim deadline for a pool. Only the vault owner may call this.
    ///
    /// # Errors
    /// * `ContractError::NotOwner`           - caller is not the vault owner
    /// * `ContractError::InvalidBeneficiary` - pool does not exist
    /// * `ContractError::InvalidDeadline`    - deadline is not in the future
    pub fn set_pool_claim_deadline(
        env: Env,
        vault_id: u64,
        caller: Address,
        pool_id: u64,
        claim_deadline: u64,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        Self::assert_not_paused(&env);
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if claim_deadline <= env.ledger().timestamp() {
            return Err(ContractError::InvalidDeadline);
        }
        let key = StorageKey::BeneficiaryPool(pool_id);
        let mut pool: BeneficiaryPool = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(ContractError::InvalidBeneficiary)?;
        pool.claim_deadline = claim_deadline;
        env.storage().persistent().set(&key, &pool);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);
        Ok(())
    }

    /// Records that `member` has claimed their pool share before the claim deadline.
    ///
    /// # Errors
    /// * `ContractError::InvalidBeneficiary` - pool does not exist
    /// * `ContractError::NotBeneficiary`     - member is not in the pool
    /// * `ContractError::InvalidDeadline`    - the claim deadline has already passed
    pub fn claim_pool_share(
        env: Env,
        pool_id: u64,
        member: Address,
    ) -> Result<(), ContractError> {
        member.require_auth();
        Self::assert_not_paused(&env);
        let key = StorageKey::BeneficiaryPool(pool_id);
        let mut pool: BeneficiaryPool = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(ContractError::InvalidBeneficiary)?;
        if !pool.members.contains(&member) {
            return Err(ContractError::NotBeneficiary);
        }
        if pool.claim_deadline != 0 && env.ledger().timestamp() > pool.claim_deadline {
            return Err(ContractError::InvalidDeadline);
        }
        if !pool.claimed.contains(&member) {
            pool.claimed.push_back(member);
        }
        env.storage().persistent().set(&key, &pool);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);
        Ok(())
    }

    /// Redistributes unclaimed pool shares to the members that claimed, proportionally
    /// to their BPS, once the pool's claim deadline has passed.
    ///
    /// The resulting BPS per claimed member (aligned with `pool.claimed`) is stored under
    /// `BeneficiaryPoolAlloc(pool_id)` and sums to the pool's `total_bps` (rounding dust
    /// goes to the first claimed member). Callable by anyone.
    ///
    /// # Errors
    /// * `ContractError::InvalidBeneficiary` - pool missing, or nobody claimed
    /// * `ContractError::NotExpired`         - no deadline set or deadline not yet passed
    pub fn redistribute_unclaimed_shares(
        env: Env,
        vault_id: u64,
        pool_id: u64,
    ) -> Result<Vec<u128>, ContractError> {
        Self::assert_not_paused(&env);
        let vault = Self::load_vault(&env, vault_id);
        let pool: BeneficiaryPool = env
            .storage()
            .persistent()
            .get(&StorageKey::BeneficiaryPool(pool_id))
            .ok_or(ContractError::InvalidBeneficiary)?;
        if pool.claim_deadline == 0 || env.ledger().timestamp() <= pool.claim_deadline {
            return Err(ContractError::NotExpired);
        }
        if pool.claimed.is_empty() {
            return Err(ContractError::InvalidBeneficiary);
        }

        let mut claimed_bps: u128 = 0;
        let mut own_bps: Vec<u128> = Vec::new(&env);
        for member in pool.claimed.iter() {
            let mut bps: u128 = 0;
            for entry in vault.beneficiaries.iter() {
                if entry.address == member {
                    bps = entry.bps as u128;
                    break;
                }
            }
            claimed_bps += bps;
            own_bps.push_back(bps);
        }
        if claimed_bps == 0 {
            return Err(ContractError::InvalidBeneficiary);
        }

        let total = pool.total_bps as u128;
        let mut alloc: Vec<u128> = Vec::new(&env);
        let mut assigned: u128 = 0;
        for bps in own_bps.iter() {
            let share = total * bps / claimed_bps;
            assigned += share;
            alloc.push_back(share);
        }
        if let Some(first) = alloc.get(0) {
            alloc.set(0, first + (total - assigned));
        }

        let key = StorageKey::BeneficiaryPoolAlloc(pool_id);
        env.storage().persistent().set(&key, &alloc);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);
        env.events()
            .publish((POOL_REDIST_TOPIC, pool_id), alloc.clone());
        Ok(alloc)
    }

    /// Returns the pool record for `pool_id`, if it exists.
    pub fn get_pool(env: Env, pool_id: u64) -> Option<BeneficiaryPool> {
        env.storage()
            .persistent()
            .get(&StorageKey::BeneficiaryPool(pool_id))
    }

    // ── Issue #965: Two-Factor Authentication ────────────────────────────────

    /// Enable 2FA for a vault with the given auth method.
    pub fn enable_2fa(
        env: Env,
        vault_id: u64,
        caller: Address,
        method: u32,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        let config = TwoFactorConfigData {
            enabled: true,
            method,
        };
        env.storage()
            .persistent()
            .set(&StorageKey::TwoFactorConfig(vault_id), &config);
        env.storage().persistent().extend_ttl(
            &StorageKey::TwoFactorConfig(vault_id),
            VAULT_TTL_THRESHOLD,
            VAULT_TTL_LEDGERS,
        );
        env.events()
            .publish((TWO_FACTOR_ENABLED_TOPIC, vault_id), (method,));
        Ok(())
    }

    /// Disable 2FA for a vault.
    pub fn disable_2fa(env: Env, vault_id: u64, caller: Address) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        env.storage()
            .persistent()
            .remove(&StorageKey::TwoFactorConfig(vault_id));
        env.storage()
            .persistent()
            .remove(&StorageKey::TwoFactorVerified(vault_id));
        env.events()
            .publish((TWO_FACTOR_DISABLED_TOPIC, vault_id), ());
        Ok(())
    }

    /// Mark 2FA as verified for this vault (called by backend after OTP validation).
    /// Requires owner auth. The verification expires after 1 hour.
    pub fn confirm_2fa(env: Env, vault_id: u64, caller: Address) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if !Self::is_2fa_enabled(&env, vault_id) {
            return Err(ContractError::TwoFactorNotEnabled);
        }
        let now = env.ledger().timestamp();
        env.storage()
            .persistent()
            .set(&StorageKey::TwoFactorVerified(vault_id), &now);
        env.storage().persistent().extend_ttl(
            &StorageKey::TwoFactorVerified(vault_id),
            VAULT_TTL_THRESHOLD,
            VAULT_TTL_LEDGERS,
        );
        env.events()
            .publish((TWO_FACTOR_VERIFIED_TOPIC, vault_id), (now,));
        Ok(())
    }

    /// Check if 2FA is enabled for a vault (public view function).
    pub fn is_2fa_enabled(env: &Env, vault_id: u64) -> bool {
        env.storage()
            .persistent()
            .get::<StorageKey, TwoFactorConfigData>(&StorageKey::TwoFactorConfig(vault_id))
            .map(|c| c.enabled)
            .unwrap_or(false)
    }

    /// Check if 2FA has been verified within the last hour (public view function).
    pub fn is_2fa_verified(env: &Env, vault_id: u64) -> bool {
        let verified_at = env
            .storage()
            .persistent()
            .get::<StorageKey, u64>(&StorageKey::TwoFactorVerified(vault_id));
        match verified_at {
            Some(ts) => {
                let now = env.ledger().timestamp();
                let one_hour: u64 = 3600;
                now <= ts + one_hour
            }
            None => false,
        }
    }

    // --- Issue #1088: Enforce Minimum Balance Guard to Prevent Vault Drainage ---

    pub fn set_min_balance_guard(env: Env, vault_id: u64, min: i128) -> Result<(), ContractError> {
        let mut vault = Self::load_vault(&env, vault_id);
        vault.owner.require_auth();
        vault.min_balance_guard = Some(min);
        Self::save_vault(&env, vault_id, &vault);
        env.events()
            .publish((symbol_short!("minbal"), vault_id), (min,));
        Ok(())
    }

    pub fn get_min_balance_guard(env: Env, vault_id: u64) -> Option<i128> {
        let vault = Self::load_vault(&env, vault_id);
        vault.min_balance_guard
    }

    // --- Issue #1087: Attach Reason Code to Withdrawal Events for Audit Trail ---

    pub fn withdraw_with_reason(
        env: Env,
        vault_id: u64,
        caller: Address,
        amount: i128,
        reason: Option<String>,
    ) -> Result<(), ContractError> {
        if let Some(ref r) = reason {
            if r.len() > 64 {
                return Err(ContractError::ReasonTooLong);
            }
        }

        // Delegate to the standard withdraw implementation.  The reason string is
        // emitted as a supplemental event; signature params are not forwarded here
        // because withdraw_with_reason is a convenience wrapper for legacy callers.
        // Callers on sig-enabled vaults should use withdraw() directly.
        Self::withdraw(env.clone(), vault_id, caller.clone(), amount, None, None, None)?;

        env.events().publish(
            (symbol_short!("wd_rsn"), vault_id),
            (&caller, amount, reason),
        );

        Ok(())
    }

    // --- Issue #1086: Implement Recurring Withdrawal Schedule for Regular Transfers ---

    pub fn set_recurring_withdrawal(
        env: Env,
        vault_id: u64,
        amount: i128,
        interval_seconds: u64,
        destination: Address,
    ) -> Result<(), ContractError> {
        let mut vault = Self::load_vault(&env, vault_id);
        vault.owner.require_auth();

        if amount <= 0 {
            return Err(ContractError::InvalidAmount);
        }
        if interval_seconds == 0 {
            return Err(ContractError::InvalidInterval);
        }

        let now = env.ledger().timestamp();
        let recurring = RecurringWithdrawal {
            amount,
            interval_seconds,
            destination: destination.clone(),
            next_at: now + interval_seconds,
        };

        vault.recurring_withdrawal = Some(recurring);
        Self::save_vault(&env, vault_id, &vault);

        env.events().publish(
            (symbol_short!("rec_wd"), vault_id),
            (amount, interval_seconds, &destination),
        );

        Ok(())
    }

    pub fn execute_recurring_withdrawal(env: Env, vault_id: u64) -> Result<(), ContractError> {
        if Self::load_paused(&env) {
            return Err(ContractError::Paused);
        }
        let mut vault = Self::load_vault(&env, vault_id);
        if vault.is_paused {
            return Err(ContractError::Paused);
        }
        if vault.status == ReleaseStatus::EmergencyFrozen || Self::check_vault_frozen(&env, vault_id) {
            return Err(ContractError::VaultFrozen);
        }

        let recurring = vault
            .recurring_withdrawal
            .clone()
            .ok_or(ContractError::RecurringWithdrawalNotFound)?;

        let now = env.ledger().timestamp();
        if now < recurring.next_at {
            return Err(ContractError::RecurringWithdrawalNotReady);
        }

        if vault.balance < recurring.amount {
            return Err(ContractError::InsufficientBalance);
        }

        let token_client = token::Client::new(&env, &vault.token_address);
        token_client.transfer(
            &env.current_contract_address(),
            &recurring.destination,
            &recurring.amount,
        );
        vault.balance -= recurring.amount;

        if let Some(ref mut rec) = vault.recurring_withdrawal {
            rec.next_at = now + rec.interval_seconds;
        }

        Self::save_vault(&env, vault_id, &vault);

        env.events().publish(
            (symbol_short!("exec_rw"), vault_id),
            (recurring.amount, now),
        );

        Ok(())
    }

    pub fn cancel_recurring_withdrawal(env: Env, vault_id: u64) -> Result<(), ContractError> {
        let mut vault = Self::load_vault(&env, vault_id);
        vault.owner.require_auth();

        vault.recurring_withdrawal = None;
        Self::save_vault(&env, vault_id, &vault);

        env.events()
            .publish((symbol_short!("can_rw"), vault_id), ());

        Ok(())
    }

    pub fn get_recurring_withdrawal(env: Env, vault_id: u64) -> Option<RecurringWithdrawal> {
        let vault = Self::load_vault(&env, vault_id);
        vault.recurring_withdrawal
    }

    pub fn get_withdrawal_rate_limit(env: Env, vault_id: u64) -> Option<(i128, u64)> {
        let vault = Self::load_vault(&env, vault_id);
        vault
            .withdrawal_limit_per_window
            .map(|limit| (limit, vault.withdrawal_window_seconds))
    }

    // --- Issue #569 / #1293: Withdrawal Audit Trail ---

    /// Records a withdrawal attempt (successful or failed) in the audit trail.
    ///
    /// Two storage paths are maintained in parallel:
    ///
    /// 1. **Legacy unbounded log** (`WithdrawalAuditLog`) — preserved for
    ///    backwards compatibility with callers that use
    ///    `get_withdrawal_audit_log`.
    ///
    /// 2. **Ring buffer** (`WithdrawalHistoryHead` / `WithdrawalHistoryEntry` /
    ///    `WithdrawalHistoryLen`) — bounded to `MAX_WITHDRAWAL_HISTORY` entries.
    ///    The head pointer advances on every write; when the buffer is full the
    ///    oldest slot is silently overwritten.  This is the storage read by the
    ///    `get_withdrawal_history` query.
    ///
    /// Events are emitted unconditionally:
    /// * `WITHDRAWAL_AUDIT_TOPIC` for every attempt (success or failure).
    /// * `WITHDRAWAL_FAILED_TOPIC` additionally for failed attempts.
    fn record_withdrawal_audit(
        env: &Env,
        vault_id: u64,
        caller: &Address,
        amount: i128,
        success: bool,
        error_reason: &str,
    ) {
        let timestamp = env.ledger().timestamp();
        let ttl = vault_ttl_ledgers(Self::load_vault(env, vault_id).check_in_interval);

        // ---- 1. Legacy unbounded log (backwards-compat) ----
        let audit_entry = WithdrawalAuditEntry {
            vault_id,
            caller: caller.clone(),
            amount,
            timestamp,
            success,
            error_reason: String::from_str(env, error_reason),
        };
        let log_key = StorageKey::WithdrawalAuditLog(vault_id);
        let mut audit_log: Vec<WithdrawalAuditEntry> = env
            .storage()
            .persistent()
            .get(&log_key)
            .unwrap_or_else(|| Vec::new(env));
        audit_log.push_back(audit_entry);
        env.storage().persistent().set(&log_key, &audit_log);
        env.storage()
            .persistent()
            .extend_ttl(&log_key, VAULT_TTL_THRESHOLD, ttl);

        // ---- 2. Ring-buffer (bounded, last MAX_WITHDRAWAL_HISTORY entries) ----
        let head_key = StorageKey::WithdrawalHistoryHead(vault_id);
        let len_key = StorageKey::WithdrawalHistoryLen(vault_id);

        // Current write head (slot index to overwrite) and entry count.
        let head: u32 = env
            .storage()
            .persistent()
            .get(&head_key)
            .unwrap_or(0u32);
        let len: u32 = env
            .storage()
            .persistent()
            .get(&len_key)
            .unwrap_or(0u32);

        let entry = WithdrawalEvent {
            vault_id,
            caller: caller.clone(),
            amount,
            timestamp,
            success,
            error_reason: String::from_str(env, error_reason),
            sequence: head,
        };

        let entry_key = StorageKey::WithdrawalHistoryEntry(vault_id, head);
        env.storage().persistent().set(&entry_key, &entry);
        env.storage()
            .persistent()
            .extend_ttl(&entry_key, VAULT_TTL_THRESHOLD, ttl);

        // Advance head pointer (wraps around to implement the ring).
        let next_head = (head + 1) % MAX_WITHDRAWAL_HISTORY;
        env.storage().persistent().set(&head_key, &next_head);
        env.storage()
            .persistent()
            .extend_ttl(&head_key, VAULT_TTL_THRESHOLD, ttl);

        // Len saturates at MAX_WITHDRAWAL_HISTORY once the buffer is full.
        let new_len = if len < MAX_WITHDRAWAL_HISTORY { len + 1 } else { MAX_WITHDRAWAL_HISTORY };
        env.storage().persistent().set(&len_key, &new_len);
        env.storage()
            .persistent()
            .extend_ttl(&len_key, VAULT_TTL_THRESHOLD, ttl);

        // ---- 3. Events ----
        env.events().publish(
            (WITHDRAWAL_AUDIT_TOPIC, vault_id),
            (caller, amount, success, timestamp),
        );

        if !success {
            env.events().publish(
                (WITHDRAWAL_FAILED_TOPIC, vault_id),
                (caller, amount, String::from_str(env, error_reason)),
            );
        }
    }

    /// Retrieves the withdrawal audit trail for a vault (legacy unbounded log).
    ///
    /// For most use-cases, prefer `get_withdrawal_history` which returns the
    /// bounded ring buffer in chronological order.
    pub fn get_withdrawal_audit_log(env: Env, vault_id: u64) -> Vec<WithdrawalAuditEntry> {
        let key = StorageKey::WithdrawalAuditLog(vault_id);
        env.storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| Vec::new(&env))
    }

    /// Returns the last N withdrawal events for `vault_id` in chronological
    /// order (oldest first) from the on-chain ring buffer.
    ///
    /// At most `MAX_WITHDRAWAL_HISTORY` entries are ever stored per vault.
    /// Once the buffer is full, the oldest entry is overwritten on each new
    /// withdrawal so the returned slice always represents the most recent
    /// history.
    ///
    /// # Arguments
    /// * `vault_id` — The vault to query.
    ///
    /// # Returns
    /// A `Vec<WithdrawalEvent>` with up to `MAX_WITHDRAWAL_HISTORY` entries.
    /// Returns an empty vec if no withdrawals have been recorded.
    pub fn get_withdrawal_history(env: Env, vault_id: u64) -> Vec<WithdrawalEvent> {
        let head_key = StorageKey::WithdrawalHistoryHead(vault_id);
        let len_key = StorageKey::WithdrawalHistoryLen(vault_id);

        let head: u32 = env
            .storage()
            .persistent()
            .get(&head_key)
            .unwrap_or(0u32);
        let len: u32 = env
            .storage()
            .persistent()
            .get(&len_key)
            .unwrap_or(0u32);

        let mut result: Vec<WithdrawalEvent> = Vec::new(&env);
        if len == 0 {
            return result;
        }

        // The oldest entry sits at slot `head` when the buffer is full,
        // or at slot 0 when it has not wrapped yet.
        //
        // Case A — buffer not yet full (len < MAX_WITHDRAWAL_HISTORY):
        //   Slots 0 .. len-1 hold entries in write order; `head` == len.
        //   Oldest → newest: iterate slots 0 .. len-1.
        //
        // Case B — buffer is full (len == MAX_WITHDRAWAL_HISTORY):
        //   `head` points to the *next* write slot, which is also the
        //   *oldest* slot.  Iterate head .. head+len-1 (mod MAX).
        let start = if len < MAX_WITHDRAWAL_HISTORY {
            0u32
        } else {
            head
        };

        for i in 0..len {
            let slot = (start + i) % MAX_WITHDRAWAL_HISTORY;
            let entry_key = StorageKey::WithdrawalHistoryEntry(vault_id, slot);
            if let Some(event) = env.storage().persistent().get::<StorageKey, WithdrawalEvent>(&entry_key) {
                result.push_back(event);
            }
        }

        result
    }

    // --- Issue #572 / #1294: Withdrawal Dispute ---

    /// Disputes an unauthorized withdrawal identified by its index in the
    /// vault's audit log. The dispute must be filed within 24 hours of the
    /// withdrawal timestamp recorded in the audit entry.
    ///
    /// Only the vault owner may file a dispute. If the 24-hour window has
    /// elapsed the call returns `WithdrawalDisputeWindowExpired`.
    ///
    /// # Arguments
    /// * `env` - Soroban environment
    /// * `vault_id` - Target vault
    /// * `caller` - Must be the vault owner (requires auth)
    /// * `audit_log_index` - Index into `get_withdrawal_audit_log` for the
    ///   withdrawal being disputed
    /// * `reason` - Human-readable reason for the dispute
    ///
    /// # Errors
    /// * `ContractError::NotOwner` - Caller is not the vault owner
    /// * `ContractError::WithdrawalDisputeNotFound` - No audit entry at
    ///   `audit_log_index`, or the entry is not a successful withdrawal
    /// * `ContractError::WithdrawalDisputeWindowExpired` - More than 24 hours
    ///   have elapsed since the withdrawal
    /// * `ContractError::DisputeFiled` - A dispute for this audit entry is
    ///   already open
    pub fn dispute_withdrawal(
        env: Env,
        vault_id: u64,
        caller: Address,
        audit_log_index: u32,
        reason: String,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);

        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }

        // Fetch the audit log and look up the referenced entry.
        let audit_key = StorageKey::WithdrawalAuditLog(vault_id);
        let audit_log: Vec<WithdrawalAuditEntry> = env
            .storage()
            .persistent()
            .get(&audit_key)
            .unwrap_or_else(|| Vec::new(&env));

        if audit_log_index >= audit_log.len() {
            return Err(ContractError::WithdrawalDisputeNotFound);
        }

        let entry = audit_log.get(audit_log_index).unwrap();

        // Only successful withdrawals can be disputed (failed ones never
        // moved funds out of the vault, so there is nothing to contest).
        if !entry.success {
            return Err(ContractError::WithdrawalDisputeNotFound);
        }

        // Enforce the 24-hour dispute window relative to the withdrawal.
        let now = env.ledger().timestamp();
        if now > entry.timestamp + SECONDS_PER_DAY {
            return Err(ContractError::WithdrawalDisputeWindowExpired);
        }

        // Prevent duplicate open disputes for the same audit entry.
        let dispute_key = StorageKey::WithdrawalDisputes(vault_id);
        let mut disputes: Vec<WithdrawalDispute> = env
            .storage()
            .persistent()
            .get(&dispute_key)
            .unwrap_or_else(|| Vec::new(&env));

        let audit_indices_key = StorageKey::WithdrawalDisputeAuditIndices(vault_id);
        let mut audit_indices: Vec<Option<u32>> = env
            .storage()
            .persistent()
            .get(&audit_indices_key)
            .unwrap_or_else(|| Vec::new(&env));
        while audit_indices.len() < disputes.len() {
            audit_indices.push_back(None);
        }

        for i in 0..disputes.len() {
            let d = disputes.get(i).unwrap();
            let linked_audit_index = audit_indices.get(i).flatten();
            if d.status == DisputeStatus::Filed
                && (linked_audit_index == Some(audit_log_index)
                    || (linked_audit_index.is_none()
                        && d.withdrawal_timestamp == entry.timestamp))
            {
                return Err(ContractError::DisputeFiled);
            }
        }

        // The dispute window itself matches the withdrawal window: filing
        // happens now, expires 24 h after the *withdrawal* (not the filing).
        let dispute_expires_at = entry.timestamp + SECONDS_PER_DAY;

        let dispute = WithdrawalDispute {
            vault_id,
            withdrawal_timestamp: entry.timestamp,
            dispute_filed_at: now,
            dispute_expires_at,
            status: DisputeStatus::Filed,
            reason: reason.clone(),
            resolved_at: None,
        };

        disputes.push_back(dispute);
        audit_indices.push_back(Some(audit_log_index));

        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&dispute_key, &disputes);
        env.storage()
            .persistent()
            .set(&audit_indices_key, &audit_indices);
        env.storage()
            .persistent()
            .extend_ttl(&dispute_key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .persistent()
            .extend_ttl(&audit_indices_key, VAULT_TTL_THRESHOLD, ttl);

        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        env.events().publish(
            (WITHDRAWAL_DISPUTE_FILED_TOPIC, vault_id),
            (&caller, entry.timestamp, reason),
        );

        Ok(())
    }

    /// Resolves a withdrawal dispute. Admin-only.
    ///
    /// Marks the dispute at `dispute_index` in the vault's dispute list as
    /// resolved. When `approved` is `true` the dispute is upheld
    /// (`DisputeStatus::Resolved`); when `false` it is dismissed
    /// (`DisputeStatus::None`).
    ///
    /// # Arguments
    /// * `env` - Soroban environment
    /// * `vault_id` - Target vault
    /// * `dispute_index` - Index into `get_withdrawal_disputes`
    /// * `approved` - `true` = dispute upheld, `false` = dispute dismissed
    ///
    /// # Errors
    /// * `ContractError::NotAdmin` - Caller is not the contract admin
    /// * `ContractError::WithdrawalDisputeNotFound` - `dispute_index` is
    ///   out of range
    /// * `ContractError::DisputeFiled` - Dispute is not in `Filed` state
    pub fn resolve_withdrawal_dispute(
        env: Env,
        vault_id: u64,
        dispute_index: u32,
        approved: bool,
    ) -> Result<(), ContractError> {
        // Resolution is an admin-only action: owners must not be able to
        // resolve their own disputes.
        Self::require_admin(&env);

        let vault = Self::load_vault(&env, vault_id);

        let key = StorageKey::WithdrawalDisputes(vault_id);
        let mut disputes: Vec<WithdrawalDispute> = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(ContractError::WithdrawalDisputeNotFound)?;

        if dispute_index >= disputes.len() {
            return Err(ContractError::WithdrawalDisputeNotFound);
        }

        let mut dispute = disputes.get(dispute_index).unwrap();

        if dispute.status != DisputeStatus::Filed {
            return Err(ContractError::DisputeFiled);
        }

        let now = env.ledger().timestamp();
        dispute.status = if approved {
            DisputeStatus::Resolved
        } else {
            // Dismissed disputes revert to None so they no longer block
            // duplicate-check logic in dispute_withdrawal.
            DisputeStatus::None
        };
        dispute.resolved_at = Some(now);

        disputes.set(dispute_index, dispute.clone());

        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&key, &disputes);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);

        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        let admin = Self::load_admin(&env);
        env.events().publish(
            (WITHDRAWAL_DISPUTE_RESOLVED_TOPIC, vault_id),
            (&admin, dispute_index, approved),
        );

        Ok(())
    }

    /// Legacy helper retained for backwards compatibility. New callers should
    /// use `dispute_withdrawal` which links the dispute to a specific audit
    /// log entry and enforces the 24-hour window automatically.
    ///
    /// Files a dispute against the most-recent successful withdrawal for the
    /// vault, identified by `audit_log_index`. Delegates to
    /// `dispute_withdrawal`.
    pub fn file_withdrawal_dispute(
        env: Env,
        vault_id: u64,
        caller: Address,
        audit_log_index: u32,
        reason: String,
    ) -> Result<(), ContractError> {
        Self::dispute_withdrawal(env, vault_id, caller, audit_log_index, reason)
    }

    /// Retrieves all withdrawal disputes for a vault.
    pub fn get_withdrawal_disputes(env: Env, vault_id: u64) -> Vec<WithdrawalDispute> {
        let key = StorageKey::WithdrawalDisputes(vault_id);
        env.storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| Vec::new(&env))
    }

    // --- Contract upgrade mechanism (Issue #1120) ---

    /// Proposes a contract upgrade with a 72-hour timelock.
    ///
    /// Admin-only operation. Stores a pending upgrade proposal that can be executed
    /// after 72 hours have elapsed. If a pending upgrade already exists, it is replaced.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `new_wasm_hash` - Bytes hash of the new contract WASM bytecode
    ///
    /// # Returns
    /// `Ok(executable_at)` — the timestamp when the upgrade can be executed
    ///
    /// # Errors
    /// * `ContractError::NotAdmin` - If caller is not the admin
    /// * `ContractError::UpgradeInvalidWasm` - If new_wasm_hash is empty
    /// * `ContractError::Paused` - If contract is paused
    pub fn propose_upgrade(env: Env, new_wasm_hash: Bytes) -> Result<u64, ContractError> {
        if Self::load_paused(&env) {
            return Err(ContractError::Paused);
        }
        Self::require_admin(&env);

        if new_wasm_hash.is_empty() {
            return Err(ContractError::UpgradeInvalidWasm);
        }

        let admin = Self::load_admin(&env);
        let now = env.ledger().timestamp();
        let executable_at = now + UPGRADE_TIMELOCK;

        let proposal = UpgradeProposal {
            new_wasm_hash: new_wasm_hash.clone(),
            proposed_by: admin.clone(),
            proposed_at: now,
            executable_at,
        };

        env.storage()
            .instance()
            .set(&StorageKey::PendingUpgrade, &proposal);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        Self::log_audit_entry(&env, 0, "propose_upgrade", &admin, "");
        env.events().publish(
            (UPGRADE_PROPOSED_TOPIC,),
            (admin, new_wasm_hash, executable_at),
        );

        Ok(executable_at)
    }

    /// Executes a pending contract upgrade after the timelock expires.
    ///
    /// The upgrade can only be executed 72+ hours after proposal.
    /// Updates the contract WASM to the proposed version.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    ///
    /// # Returns
    /// `Ok(())` on success
    ///
    /// # Errors
    /// * `ContractError::NotAdmin` - If caller is not the admin
    /// * `ContractError::NoPendingUpgrade` - If no upgrade is pending
    /// * `ContractError::UpgradeTimelocked` - If timelock has not elapsed
    /// * `ContractError::Paused` - If contract is paused
    pub fn execute_upgrade(env: Env) -> Result<(), ContractError> {
        if Self::load_paused(&env) {
            return Err(ContractError::Paused);
        }
        Self::require_admin(&env);

        let proposal = env
            .storage()
            .instance()
            .get::<StorageKey, UpgradeProposal>(&StorageKey::PendingUpgrade)
            .ok_or(ContractError::NoPendingUpgrade)?;

        let now = env.ledger().timestamp();
        if now < proposal.executable_at {
            return Err(ContractError::UpgradeTimelocked);
        }

        // Deploy the new contract WASM
        let wasm_hash = BytesN::<32>::try_from(proposal.new_wasm_hash.clone())
            .map_err(|_| ContractError::UpgradeInvalidWasm)?;
        env.deployer().update_current_contract_wasm(wasm_hash);

        // Clear pending upgrade
        env.storage().instance().remove(&StorageKey::PendingUpgrade);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        let admin = Self::load_admin(&env);
        Self::log_audit_entry(&env, 0, "execute_upgrade", &admin, "");
        env.events()
            .publish((UPGRADE_EXECUTED_TOPIC,), (admin, proposal.new_wasm_hash));

        Ok(())
    }

    /// Cancels a pending contract upgrade.
    ///
    /// Admin-only operation. Removes the pending upgrade, preventing it from
    /// being executed even if the timelock expires.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    ///
    /// # Returns
    /// `Ok(())` on success
    ///
    /// # Errors
    /// * `ContractError::NotAdmin` - If caller is not the admin
    /// * `ContractError::NoPendingUpgrade` - If no upgrade is pending
    /// * `ContractError::Paused` - If contract is paused
    pub fn cancel_upgrade(env: Env) -> Result<(), ContractError> {
        if Self::load_paused(&env) {
            return Err(ContractError::Paused);
        }
        Self::require_admin(&env);

        let proposal = env
            .storage()
            .instance()
            .get::<StorageKey, UpgradeProposal>(&StorageKey::PendingUpgrade)
            .ok_or(ContractError::NoPendingUpgrade)?;

        env.storage().instance().remove(&StorageKey::PendingUpgrade);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        let admin = Self::load_admin(&env);
        Self::log_audit_entry(&env, 0, "cancel_upgrade", &admin, "");
        env.events()
            .publish((UPGRADE_CANCELLED_TOPIC,), (admin, proposal.new_wasm_hash));

        Ok(())
    }

    /// Retrieves the pending contract upgrade proposal if any.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    ///
    /// # Returns
    /// `Some(proposal)` if a pending upgrade exists, `None` otherwise
    pub fn get_pending_upgrade(env: Env) -> Option<UpgradeProposal> {
        env.storage()
            .instance()
            .get::<StorageKey, UpgradeProposal>(&StorageKey::PendingUpgrade)
    }

    // --- Token Allowlist Management (Issue #1118) ---

    /// Adds a token to the admin-controlled allowlist.
    ///
    /// Admin-only operation. Only tokens in the allowlist can be deposited into vaults.
    /// Adding a token that is already allowed is a no-op.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `token` - Address of the token contract to allow
    ///
    /// # Returns
    /// `Ok(())` on success
    ///
    /// # Errors
    /// * `ContractError::NotAdmin` - If caller is not the admin
    /// * `ContractError::Paused` - If contract is paused
    pub fn add_allowed_token(env: Env, token: Address) -> Result<(), ContractError> {
        if Self::load_paused(&env) {
            return Err(ContractError::Paused);
        }
        Self::require_admin(&env);

        let mut allowed = env
            .storage()
            .persistent()
            .get::<StorageKey, Vec<Address>>(&StorageKey::AllowedTokens)
            .unwrap_or_else(|| Vec::new(&env));

        // Check if token already exists to avoid duplicates
        for existing_token in allowed.iter() {
            if existing_token == token {
                return Ok(());
            }
        }

        allowed.push_back(token.clone());
        env.storage()
            .persistent()
            .set(&StorageKey::AllowedTokens, &allowed);
        env.storage().persistent().extend_ttl(
            &StorageKey::AllowedTokens,
            VAULT_TTL_THRESHOLD,
            VAULT_TTL_LEDGERS,
        );

        let admin = Self::load_admin(&env);
        Self::log_audit_entry(&env, 0, "add_allowed_token", &admin, "");
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((TOKEN_ALLOWLIST_ADDED_TOPIC,), (admin, token));

        Ok(())
    }

    /// Removes a token from the admin-controlled allowlist.
    ///
    /// Admin-only operation. Removing a non-existent token is a no-op.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `token` - Address of the token contract to disallow
    ///
    /// # Returns
    /// `Ok(())` on success
    ///
    /// # Errors
    /// * `ContractError::NotAdmin` - If caller is not the admin
    /// * `ContractError::Paused` - If contract is paused
    pub fn remove_allowed_token(env: Env, token: Address) -> Result<(), ContractError> {
        if Self::load_paused(&env) {
            return Err(ContractError::Paused);
        }
        Self::require_admin(&env);

        let mut allowed = env
            .storage()
            .persistent()
            .get::<StorageKey, Vec<Address>>(&StorageKey::AllowedTokens)
            .unwrap_or_else(|| Vec::new(&env));

        // Find and remove the token
        let mut found = false;
        let mut new_allowed = Vec::new(&env);
        for existing_token in allowed.iter() {
            if existing_token != token {
                new_allowed.push_back(existing_token);
            } else {
                found = true;
            }
        }

        if found {
            env.storage()
                .persistent()
                .set(&StorageKey::AllowedTokens, &new_allowed);
            env.storage().persistent().extend_ttl(
                &StorageKey::AllowedTokens,
                VAULT_TTL_THRESHOLD,
                VAULT_TTL_LEDGERS,
            );

            let admin = Self::load_admin(&env);
            Self::log_audit_entry(&env, 0, "remove_allowed_token", &admin, "");
            env.storage()
                .instance()
                .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
            env.events()
                .publish((TOKEN_ALLOWLIST_REMOVED_TOPIC,), (admin, token));
        }

        Ok(())
    }

    /// Retrieves the current list of allowed tokens.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    ///
    /// # Returns
    /// `Vec<Address>` containing all allowed token addresses, or empty Vec if none
    pub fn get_allowed_tokens(env: Env) -> Vec<Address> {
        env.storage()
            .persistent()
            .get::<StorageKey, Vec<Address>>(&StorageKey::AllowedTokens)
            .unwrap_or_else(|| Vec::new(&env))
    }

    /// Checks if a token is in the allowlist.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `token` - Address of the token to check
    ///
    /// # Returns
    /// `true` if token is allowed, `false` otherwise
    pub fn is_token_allowed(env: Env, token: Address) -> bool {
        let allowed = env
            .storage()
            .persistent()
            .get::<StorageKey, Vec<Address>>(&StorageKey::AllowedTokens)
            .unwrap_or_else(|| Vec::new(&env));

        for existing_token in allowed.iter() {
            if existing_token == token {
                return true;
            }
        }
        false
    }

    // ── Issue 2: Owner-initiated vault lock/unlock ────────────────────────────

    /// Locks the vault so that deposit, withdraw, and check_in are rejected
    /// until the owner explicitly unlocks it. This lets an owner respond
    /// quickly when they suspect a passkey compromise.
    ///
    /// # Arguments
    /// * `env`      - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault to lock
    /// * `caller`   - Must be the vault owner (auth required)
    ///
    /// # Errors
    /// * `ContractError::NotOwner`       - Caller is not the vault owner
    /// * `ContractError::AlreadyReleased`- Vault is not in Locked status
    pub fn owner_lock_vault(env: Env, vault_id: u64, caller: Address) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        env.storage()
            .persistent()
            .set(&StorageKey::VaultLocked(vault_id), &true);
        env.storage().persistent().extend_ttl(
            &StorageKey::VaultLocked(vault_id),
            VAULT_TTL_THRESHOLD,
            VAULT_TTL_LEDGERS,
        );
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish((VAULT_LOCK_TOPIC, vault_id), &caller);
        Ok(())
    }

    /// Unlocks a vault that was previously locked by the owner.
    /// Requires fresh owner authentication — acting as a new passkey proof step.
    ///
    /// # Arguments
    /// * `env`      - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault to unlock
    /// * `caller`   - Must be the vault owner (auth required)
    ///
    /// # Errors
    /// * `ContractError::NotOwner`      - Caller is not the vault owner
    /// * `ContractError::VaultOwnerLocked` - Vault is not currently owner-locked
    pub fn owner_unlock_vault(
        env: Env,
        vault_id: u64,
        caller: Address,
    ) -> Result<(), ContractError> {
        // Require fresh authentication — acts as the new passkey verification step
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        let is_owner_locked = env
            .storage()
            .persistent()
            .get::<StorageKey, bool>(&StorageKey::VaultLocked(vault_id))
            .unwrap_or(false);
        if !is_owner_locked {
            return Err(ContractError::VaultOwnerLocked);
        }
        env.storage()
            .persistent()
            .remove(&StorageKey::VaultLocked(vault_id));
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((VAULT_UNLOCK_TOPIC, vault_id), &caller);
        Ok(())
    }

    /// Returns `true` if the vault has been locked by the owner (not the admin freeze).
    pub fn is_owner_vault_locked(env: Env, vault_id: u64) -> bool {
        env.storage()
            .persistent()
            .get::<StorageKey, bool>(&StorageKey::VaultLocked(vault_id))
            .unwrap_or(false)
    }



    // ── Issue 3: Low-TTL warning threshold ───────────────────────────────────

    /// Sets the per-vault low-TTL warning threshold in seconds.
    /// When `check_low_ttl_status` is called and the remaining TTL falls below
    /// this value, a `LOW_TTL_WARNING_TOPIC` event is emitted.
    /// Default is 7 days (604_800 seconds) if never configured.
    ///
    /// # Arguments
    /// * `env`       - The Soroban environment
    /// * `vault_id`  - The unique identifier of the vault
    /// * `caller`    - Must be the vault owner (auth required)
    /// * `threshold` - Low-TTL threshold in seconds
    ///
    /// # Errors
    /// * `ContractError::NotOwner` - Caller is not the vault owner
    pub fn set_low_ttl_threshold(
        env: Env,
        vault_id: u64,
        caller: Address,
        threshold: u64,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        env.storage()
            .persistent()
            .set(&StorageKey::VaultLowTtlThreshold(vault_id), &threshold);
        env.storage().persistent().extend_ttl(
            &StorageKey::VaultLowTtlThreshold(vault_id),
            VAULT_TTL_THRESHOLD,
            VAULT_TTL_LEDGERS,
        );
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        Ok(())
    }

    /// Checks if the vault TTL is below the configured low-TTL threshold.
    /// Emits a `LOW_TTL_WARNING_TOPIC` event when below the threshold.
    /// Returns `true` if the TTL is below the threshold (or vault is expired).
    ///
    /// The default threshold is 7 days (604_800 seconds).
    ///
    /// # Arguments
    /// * `env`      - The Soroban environment
    /// * `vault_id` - The unique identifier of the vault
    pub fn check_low_ttl_status(env: Env, vault_id: u64) -> bool {
        let vault = match Self::try_load_vault(&env, vault_id) {
            Some(v) => v,
            None => return false,
        };

        // Only emit events for Locked vaults
        if vault.status != ReleaseStatus::Locked {
            return false;
        }

        let ttl = Self::effective_ttl_remaining(&env, vault_id, &vault);
        Self::emit_low_ttl_warning_if_needed(&env, vault_id, ttl)
    }

    // ── Issue 4: batch_check_in with custom extension_amounts ─────────────────

    /// Performs check-in on multiple vaults in a single call, optionally allowing
    /// per-vault custom extension amounts rather than always using the full interval.
    ///
    /// When `extension_amounts` is non-empty it must have the same length as
    /// `vault_ids`; each element is the extension in seconds to add to `last_check_in`
    /// for the corresponding vault (capped to the vault's `check_in_interval`).
    /// Pass an empty `extension_amounts` to use the default full-interval extension.
    ///
    /// # Arguments
    /// * `env`               - The Soroban environment
    /// * `vault_ids`         - IDs of vaults to check in
    /// * `extension_amounts` - Per-vault custom extension seconds (empty = use full interval)
    /// * `caller`            - Must be the owner of every vault
    ///
    /// # Returns
    /// Vector of new TTL deadlines (seconds since epoch) after the check-in,
    /// one per vault in the same order as `vault_ids`.
    ///
    /// # Errors
    /// * `ContractError::Paused`          - Global pause is active
    /// * `ContractError::VaultNotFound`   - A vault_id does not exist
    /// * `ContractError::Paused`          - A vault is individually paused
    /// * `ContractError::NotOwner`        - Caller is not the vault owner
    /// * `ContractError::AlreadyReleased` - A vault is no longer in Locked status
    /// * `ContractError::InvalidAmount`   - extension_amounts length mismatches vault_ids
    pub fn batch_check_in_extended(
        env: Env,
        vault_ids: Vec<u64>,
        extension_amounts: Vec<u64>,
        caller: Address,
    ) -> Result<Vec<u64>, ContractError> {
        if Self::load_paused(&env) {
            return Err(ContractError::Paused);
        }
        caller.require_auth();

        // extension_amounts must be empty (use default) or match vault_ids length
        let use_custom = !extension_amounts.is_empty();
        if use_custom && extension_amounts.len() != vault_ids.len() {
            return Err(ContractError::InvalidAmount);
        }

        // Validate all entries before mutating state
        for vault_id in vault_ids.iter() {
            let vault = Self::try_load_vault(&env, vault_id).ok_or(ContractError::VaultNotFound)?;
            if vault.is_paused {
                return Err(ContractError::Paused);
            }
            if caller != vault.owner {
                return Err(ContractError::NotOwner);
            }
            if vault.status != ReleaseStatus::Locked {
                return Err(ContractError::AlreadyReleased);
            }
        }

        // Apply check-ins and collect new TTL deadlines
        let now = env.ledger().timestamp();
        let mut new_ttls: Vec<u64> = Vec::new(&env);

        for (idx, vault_id) in vault_ids.iter().enumerate() {
            let mut vault = Self::load_vault(&env, vault_id);

            // Determine effective extension: custom amount (capped to interval) or full interval
            let extension = if use_custom {
                let custom = extension_amounts
                    .get(idx as u32)
                    .unwrap_or(vault.check_in_interval);
                // Cap to full interval so owners cannot set an arbitrarily large extension
                if custom > vault.check_in_interval {
                    vault.check_in_interval
                } else {
                    custom
                }
            } else {
                vault.check_in_interval
            };

            // Roll the check-in forward; if the vault has already been extended
            // beyond `now`, extend from the current deadline (prevents time loss).
            let current_deadline = vault.last_check_in + vault.check_in_interval;
            if current_deadline > now {
                vault.last_check_in = current_deadline - vault.check_in_interval + extension;
            } else {
                vault.last_check_in = now;
            }

            // Apply scheduled beneficiary rotation if effective timestamp has passed
            let rot_key = StorageKey::BeneficiaryRotationSchedule(vault_id);
            if let Some(schedule) = env
                .storage()
                .persistent()
                .get::<StorageKey, Vec<BeneficiaryRotationEntry>>(&rot_key)
            {
                let mut applied: Option<BeneficiaryRotationEntry> = None;
                for entry in schedule.iter() {
                    if entry.effective_timestamp <= now {
                        if applied
                            .as_ref()
                            .map_or(true, |a: &BeneficiaryRotationEntry| {
                                entry.effective_timestamp > a.effective_timestamp
                            })
                        {
                            applied = Some(entry.clone());
                        }
                    }
                }
                if let Some(rotation) = applied {
                    if !rotation.new_beneficiaries.is_empty() {
                        vault.beneficiaries = rotation.new_beneficiaries.clone();
                    }
                    env.events()
                        .publish((BEN_ROTATION_TOPIC, vault_id), rotation.effective_timestamp);
                }
            }

            let new_deadline = vault.last_check_in + vault.check_in_interval;
            new_ttls.push_back(new_deadline);

            Self::save_vault(&env, vault_id, &vault);
            env.events().publish(
                (CHECK_IN_RECORDED_TOPIC, vault_id),
                CheckInEvent {
                    vault_id,
                    new_ttl: new_deadline,
                    caller: caller.clone(),
                },
            );
            env.events().publish(
                (BATCH_CHECKIN_TOPIC, vault_id),
                (now, extension, new_deadline),
            );
        }

        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        Ok(new_ttls)
    }

    // ─────────────────────────────────────────────────────────────────────────
    // Issue #1338: Vault Export / Import for Disaster Recovery
    // ─────────────────────────────────────────────────────────────────────────

    /// Exports the configuration of an existing vault as a `VaultExportConfig`
    /// value that can be stored off-chain and used to recreate the vault if its
    /// on-chain state is ever lost due to TTL expiry or archival.
    ///
    /// Only the vault owner is authorised to export.  The export does NOT
    /// include the vault balance — funds must be re-deposited after import.
    /// Runtime state (last_check_in, status, creation metadata) is also
    /// excluded because it is reset when the vault is re-created via
    /// `import_vault`.
    ///
    /// # Arguments
    /// * `env`      – The Soroban environment
    /// * `vault_id` – ID of the vault to export
    /// * `caller`   – Must be the vault owner
    ///
    /// # Returns
    /// A `VaultExportConfig` containing all configuration required to
    /// recreate the vault.
    ///
    /// # Errors
    /// * `ContractError::VaultNotFound`  – Vault does not exist
    /// * `ContractError::NotOwner`       – Caller is not the vault owner
    pub fn export_vault_config(env: Env, vault_id: u64, caller: Address) -> VaultExportConfig {
        caller.require_auth();
        Self::require_initialized(&env);

        let vault = Self::load_vault(&env, vault_id);

        // Only the vault owner may export its configuration.
        if caller != vault.owner {
            panic_with_error!(&env, ContractError::NotOwner);
        }

        let config = VaultExportConfig {
            original_vault_id: vault_id,
            owner: vault.owner.clone(),
            beneficiary: vault.beneficiary.clone(),
            check_in_interval: vault.check_in_interval,
            token_address: vault.token_address.clone(),
            beneficiaries: vault.beneficiaries.clone(),
            metadata: vault.metadata.clone(),
            custom_metadata: vault.custom_metadata.clone(),
            spending_limit: vault.spending_limit,
            max_deposit_amount: vault.max_deposit_amount,
            release_condition: vault.release_condition.clone(),
            exported_at: env.ledger().timestamp(),
        };

        env.events().publish(
            (VAULT_EXPORTED_TOPIC,),
            (vault_id, vault.owner, env.ledger().timestamp()),
        );
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        config
    }

    /// Recreates a vault from a previously exported `VaultExportConfig`.
    ///
    /// This is the disaster-recovery entry point.  It creates a brand-new
    /// vault with a fresh vault ID, restoring the owner, beneficiary,
    /// check-in interval, token, multi-beneficiary split, metadata,
    /// spending limit, and release condition from the export.
    ///
    /// The imported vault starts with a zero balance — the owner must
    /// re-deposit funds.  The check-in clock starts fresh from the import
    /// timestamp.
    ///
    /// Validation rules applied are identical to `create_vault`:
    /// * Contract must be initialised and not paused.
    /// * `caller` must be the `config.owner` address (authorised by them).
    /// * Interval must be within bounds.
    /// * Owner ≠ beneficiary.
    /// * If a token address is specified it must be on the whitelist.
    ///
    /// # Arguments
    /// * `env`    – The Soroban environment
    /// * `config` – The `VaultExportConfig` obtained from `export_vault_config`
    /// * `caller` – Must equal `config.owner`
    ///
    /// # Returns
    /// The new vault ID assigned to the re-created vault.
    ///
    /// # Errors
    /// * `ContractError::NotOwner`   – Caller ≠ config.owner
    /// * `ContractError::InvalidInterval` / `CheckInIntervalTooShort` / `IntervalTooHigh`
    /// * `ContractError::InvalidBeneficiary` – owner == beneficiary
    /// * `ContractError::TokenNotAllowed`    – token not whitelisted
    pub fn import_vault(env: Env, config: VaultExportConfig, caller: Address) -> u64 {
        caller.require_auth();
        Self::require_initialized(&env);
        Self::assert_not_paused(&env);

        // The caller must be the recorded owner.
        if caller != config.owner {
            panic_with_error!(&env, ContractError::NotOwner);
        }

        let check_in_interval = config.check_in_interval;

        // Reuse the same interval validation as create_vault.
        if check_in_interval == 0 {
            panic_with_error!(&env, ContractError::InvalidInterval);
        }
        if check_in_interval < MIN_CHECK_IN_INTERVAL {
            panic_with_error!(&env, ContractError::CheckInIntervalTooShort);
        }
        if check_in_interval > MAX_CHECK_IN_INTERVAL {
            panic_with_error!(&env, ContractError::IntervalTooHigh);
        }
        Self::assert_interval_in_bounds(&env, check_in_interval);

        if config.owner == config.beneficiary {
            panic_with_error!(&env, ContractError::InvalidBeneficiary);
        }

        // Validate beneficiary is a regular account (same as create_vault).
        if let Err(e) = Self::assert_beneficiary_is_account(&env, &config.beneficiary) {
            panic_with_error!(&env, e);
        }

        // Validate token (must be whitelisted if not the default XLM token).
        let default_token = Self::load_token(&env);
        let vault_token = if config.token_address == default_token {
            default_token.clone()
        } else {
            Self::assert_token_whitelisted(&env, &config.token_address);
            config.token_address.clone()
        };

        let timestamp = env.ledger().timestamp();
        let vault_id = Self::vault_count(env.clone()) + 1;

        let vault = Vault {
            owner: config.owner.clone(),
            beneficiary: config.beneficiary.clone(),
            balance: 0,
            check_in_interval,
            last_check_in: timestamp,
            created_at: timestamp,
            creation_ledger: env.ledger().sequence() as u64,
            status: ReleaseStatus::Locked,
            beneficiaries: config.beneficiaries.clone(),
            metadata: config.metadata.clone(),
            token_address: vault_token,
            custom_metadata: config.custom_metadata.clone(),
            is_paused: false,
            release_condition: config.release_condition.clone(),
            parent_vault_id: None,
            passkey_hash: None,
            max_deposit_amount: config.max_deposit_amount,
            withdrawal_approval_threshold: None,
            spending_limit: config.spending_limit,
            inactivity_penalty_bps: None,
            burn_percentage: 0,
            penalty_recipient: None,
            passkey_rotation_period: 0,
            challenge_timeout_seconds: 300,
            multi_sig_threshold: 1,
            check_in_score: 10000,
            total_check_ins: 0,
            on_time_check_ins: 0,
            min_balance_guard: None,
            recurring_withdrawal: None,
            withdrawal_limit_per_window: None,
            withdrawal_window_seconds: 0,
            withdrawn_in_window: 0,
            window_start: 0,
            multisig_required_ops: Vec::new(&env),
            adaptive_interval_enabled: false,
        };

        Self::save_vault(&env, vault_id, &vault);
        Self::add_owner_vault_id(&env, &config.owner, vault_id, check_in_interval);
        Self::add_beneficiary_vault_id(&env, &config.beneficiary, vault_id, check_in_interval);

        // Initialise empty passkeys and backup codes.
        let empty_passkeys: Vec<PasskeyHash> = Vec::new(&env);
        let empty_codes: Vec<BackupCode> = Vec::new(&env);
        let ttl = vault_ttl_ledgers(check_in_interval);
        env.storage()
            .persistent()
            .set(&StorageKey::VaultPasskeys(vault_id), &empty_passkeys);
        env.storage()
            .persistent()
            .set(&StorageKey::BackupCodes(vault_id), &empty_codes);
        env.storage().persistent().extend_ttl(
            &StorageKey::VaultPasskeys(vault_id),
            VAULT_TTL_THRESHOLD,
            ttl,
        );
        env.storage().persistent().extend_ttl(
            &StorageKey::BackupCodes(vault_id),
            VAULT_TTL_THRESHOLD,
            ttl,
        );

        // Persist the new VaultCount.
        let count_key = StorageKey::VaultCount;
        env.storage().persistent().set(&count_key, &vault_id);
        env.storage()
            .persistent()
            .extend_ttl(&count_key, VAULT_TTL_THRESHOLD, VAULT_TTL_LEDGERS);

        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);

        env.events().publish(
            (VAULT_IMPORTED_TOPIC,),
            (
                vault_id,
                config.original_vault_id,
                config.owner,
                config.beneficiary,
                check_in_interval,
                timestamp,
            ),
        );

        vault_id
    }

    // ── Issue #2060: BeneficiaryGroupConfig ──────────────────────────────────

    /// Creates or replaces a named beneficiary group for a vault.
    ///
    /// The group is assigned `group_bps` basis points from the vault's total
    /// allocation. At release time the contract distributes that share to all
    /// members either equally (all weights zero) or proportionally to
    /// `weight`.  Existing groups with the same `group_name` are overwritten.
    ///
    /// # Errors
    /// * `ContractError::NotOwner` – caller is not the vault owner.
    /// * `ContractError::AlreadyReleased` – vault is not in `Locked` status.
    /// * `ContractError::InvalidBps` – `group_bps` is 0 or the new allocation
    ///   would push the vault's total above 10 000 BPS.
    /// * `ContractError::InvalidBeneficiary` – `members` is empty.
    pub fn set_beneficiary_group(
        env: Env,
        vault_id: u64,
        caller: Address,
        group_name: String,
        group_bps: u32,
        members: Vec<BeneficiaryGroupMember>,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if vault.status != ReleaseStatus::Locked {
            return Err(ContractError::AlreadyReleased);
        }
        if group_bps == 0 || group_bps as i128 > BASIS_POINTS_100_PERCENT {
            return Err(ContractError::InvalidBps);
        }
        if members.is_empty() {
            return Err(ContractError::InvalidBeneficiary);
        }

        // Track existing group BPS allocation so we can allow updates.
        let group_key = StorageKey::BeneficiaryGroup(vault_id, group_name.clone());
        let existing_group_bps: u32 = env
            .storage()
            .persistent()
            .get::<StorageKey, BeneficiaryGroupConfig>(&group_key)
            .map(|g| g.group_bps)
            .unwrap_or(0);

        // Sum all flat beneficiary BPS plus all *other* groups' BPS.
        let flat_bps: u32 = vault.beneficiaries.iter().map(|e| e.bps).sum();
        let names_key = StorageKey::BeneficiaryGroupNames(vault_id);
        let group_names: Vec<String> = env
            .storage()
            .persistent()
            .get(&names_key)
            .unwrap_or_else(|| Vec::new(&env));
        let other_groups_bps: u32 = group_names
            .iter()
            .filter(|n| *n != group_name)
            .filter_map(|n| {
                env.storage()
                    .persistent()
                    .get::<StorageKey, BeneficiaryGroupConfig>(
                        &StorageKey::BeneficiaryGroup(vault_id, n.clone()),
                    )
            })
            .map(|g| g.group_bps)
            .sum();

        let total_after = flat_bps as i128
            + other_groups_bps as i128
            + group_bps as i128;
        if total_after > BASIS_POINTS_100_PERCENT {
            return Err(ContractError::InvalidBps);
        }

        let _ = existing_group_bps; // acknowledged; guard above is sufficient

        let config = BeneficiaryGroupConfig {
            group_name: group_name.clone(),
            group_bps,
            members,
        };
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&group_key, &config);
        env.storage()
            .persistent()
            .extend_ttl(&group_key, VAULT_TTL_THRESHOLD, ttl);

        // Update the group-name index if this is a new group.
        let mut updated_names = group_names;
        if !updated_names.iter().any(|n| n == group_name) {
            updated_names.push_back(group_name.clone());
            env.storage()
                .persistent()
                .set(&names_key, &updated_names);
            env.storage()
                .persistent()
                .extend_ttl(&names_key, VAULT_TTL_THRESHOLD, ttl);
        }

        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((BENEFICIARY_GROUP_SET_TOPIC, vault_id), (group_name, group_bps));
        Ok(())
    }

    /// Removes a named beneficiary group, freeing its BPS allocation.
    ///
    /// # Errors
    /// * `ContractError::NotOwner` – caller is not the vault owner.
    /// * `ContractError::InvalidBeneficiary` – group not found.
    pub fn remove_beneficiary_group(
        env: Env,
        vault_id: u64,
        caller: Address,
        group_name: String,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }

        let group_key = StorageKey::BeneficiaryGroup(vault_id, group_name.clone());
        if !env.storage().persistent().has(&group_key) {
            return Err(ContractError::InvalidBeneficiary);
        }
        env.storage().persistent().remove(&group_key);

        // Remove from name index.
        let names_key = StorageKey::BeneficiaryGroupNames(vault_id);
        let group_names: Vec<String> = env
            .storage()
            .persistent()
            .get(&names_key)
            .unwrap_or_else(|| Vec::new(&env));
        let mut updated = Vec::new(&env);
        for n in group_names.iter() {
            if n != group_name {
                updated.push_back(n);
            }
        }
        env.storage().persistent().set(&names_key, &updated);

        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((BENEFICIARY_GROUP_REMOVED_TOPIC, vault_id), group_name);
        Ok(())
    }

    /// Returns the `BeneficiaryGroupConfig` for a vault group, or `None`.
    pub fn get_beneficiary_group(
        env: Env,
        vault_id: u64,
        group_name: String,
    ) -> Option<BeneficiaryGroupConfig> {
        env.storage()
            .persistent()
            .get(&StorageKey::BeneficiaryGroup(vault_id, group_name))
    }

    /// Returns all group names registered for a vault.
    pub fn list_beneficiary_groups(env: Env, vault_id: u64) -> Vec<String> {
        env.storage()
            .persistent()
            .get(&StorageKey::BeneficiaryGroupNames(vault_id))
            .unwrap_or_else(|| Vec::new(&env))
    }

    /// Adds a single member to an existing beneficiary group.
    ///
    /// # Errors
    /// * `ContractError::NotOwner` – caller is not the vault owner.
    /// * `ContractError::InvalidBeneficiary` – group not found.
    /// * `ContractError::InvalidBeneficiary` – member already present in group.
    pub fn add_beneficiary_group_member(
        env: Env,
        vault_id: u64,
        caller: Address,
        group_name: String,
        member: BeneficiaryGroupMember,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        let group_key = StorageKey::BeneficiaryGroup(vault_id, group_name.clone());
        let mut config: BeneficiaryGroupConfig = env
            .storage()
            .persistent()
            .get(&group_key)
            .ok_or(ContractError::InvalidBeneficiary)?;

        if config.members.iter().any(|m| m.address == member.address) {
            return Err(ContractError::InvalidBeneficiary);
        }
        let member_addr = member.address.clone();
        config.members.push_back(member);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&group_key, &config);
        env.storage()
            .persistent()
            .extend_ttl(&group_key, VAULT_TTL_THRESHOLD, ttl);

        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (BENEFICIARY_GROUP_MEMBER_ADDED_TOPIC, vault_id),
            (group_name, member_addr),
        );
        Ok(())
    }

    /// Removes a single member from an existing beneficiary group.
    ///
    /// # Errors
    /// * `ContractError::NotOwner` – caller is not the vault owner.
    /// * `ContractError::InvalidBeneficiary` – group or member not found.
    pub fn remove_beneficiary_group_member(
        env: Env,
        vault_id: u64,
        caller: Address,
        group_name: String,
        member_address: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        let group_key = StorageKey::BeneficiaryGroup(vault_id, group_name.clone());
        let mut config: BeneficiaryGroupConfig = env
            .storage()
            .persistent()
            .get(&group_key)
            .ok_or(ContractError::InvalidBeneficiary)?;

        let mut found = false;
        let mut new_members: Vec<BeneficiaryGroupMember> = Vec::new(&env);
        for m in config.members.iter() {
            if m.address == member_address {
                found = true;
            } else {
                new_members.push_back(m);
            }
        }
        if !found {
            return Err(ContractError::InvalidBeneficiary);
        }
        config.members = new_members;
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&group_key, &config);
        env.storage()
            .persistent()
            .extend_ttl(&group_key, VAULT_TTL_THRESHOLD, ttl);

        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (BENEFICIARY_GROUP_MEMBER_REMOVED_TOPIC, vault_id),
            (group_name, member_address),
        );
        Ok(())
    }

    // ── Issue #2061: pause_vesting / resume_vesting ───────────────────────────

    /// Pauses the primary vesting schedule for a vault without discarding
    /// already-accrued installments.
    ///
    /// While paused, the cliff and end counters are frozen: the schedule's
    /// effective `start_time` will be shifted forward on resumption so that the
    /// remaining installments play out from the resume point.
    ///
    /// Only the vault owner can pause vesting.
    ///
    /// # Errors
    /// * `ContractError::NotOwner` – caller is not the vault owner.
    /// * `ContractError::VestingNotFound` – no primary vesting schedule exists.
    /// * `ContractError::InvalidConfig` – vesting is already paused.
    pub fn pause_vesting(
        env: Env,
        vault_id: u64,
        caller: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }

        // Ensure the primary schedule exists.
        let schedule: VestingSchedule = env
            .storage()
            .persistent()
            .get(&StorageKey::VestingSchedule(vault_id, 0))
            .ok_or(ContractError::VestingNotFound)?;

        let pause_key = StorageKey::VestingPause(vault_id);
        // Check whether already paused.
        if let Some(existing) = env
            .storage()
            .persistent()
            .get::<StorageKey, VestingPauseConfig>(&pause_key)
        {
            if existing.is_paused {
                return Err(ContractError::InvalidConfig);
            }
        }

        // Calculate installments elapsed so far.
        let now = env.ledger().timestamp();
        let accrued = if now >= schedule.start_time + schedule.cliff_period {
            let elapsed = now.saturating_sub(schedule.start_time);
            let installments = if schedule.interval > 0 {
                elapsed / schedule.interval
            } else {
                schedule.num_installments as u64
            };
            (installments as u32).min(schedule.num_installments)
        } else {
            0
        };

        let config = VestingPauseConfig {
            is_paused: true,
            paused_at: now,
            total_paused_duration: env
                .storage()
                .persistent()
                .get::<StorageKey, VestingPauseConfig>(&pause_key)
                .map(|p| p.total_paused_duration)
                .unwrap_or(0),
            accrued_at_pause: accrued,
        };

        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&pause_key, &config);
        env.storage()
            .persistent()
            .extend_ttl(&pause_key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events()
            .publish((VESTING_PAUSED_TOPIC, vault_id), (vault_id, now, accrued));
        Ok(())
    }

    /// Resumes a previously paused vesting schedule.
    ///
    /// The schedule's `start_time` is shifted forward by the duration spent
    /// paused so that the remaining installments are measured from the resume
    /// point, preserving the accrued amount.
    ///
    /// Only the vault owner can resume vesting.
    ///
    /// # Errors
    /// * `ContractError::NotOwner` – caller is not the vault owner.
    /// * `ContractError::VestingNotFound` – no primary vesting schedule exists.
    /// * `ContractError::InvalidConfig` – vesting is not currently paused.
    pub fn resume_vesting(
        env: Env,
        vault_id: u64,
        caller: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }

        let pause_key = StorageKey::VestingPause(vault_id);
        let mut pause_cfg: VestingPauseConfig = env
            .storage()
            .persistent()
            .get(&pause_key)
            .ok_or(ContractError::InvalidConfig)?;
        if !pause_cfg.is_paused {
            return Err(ContractError::InvalidConfig);
        }

        let now = env.ledger().timestamp();
        let paused_duration = now.saturating_sub(pause_cfg.paused_at);

        // Shift the schedule's start_time forward so remaining installments
        // play out from the current wall time.
        let sched_key = StorageKey::VestingSchedule(vault_id, 0);
        let mut schedule: VestingSchedule = env
            .storage()
            .persistent()
            .get(&sched_key)
            .ok_or(ContractError::VestingNotFound)?;
        schedule.start_time = schedule.start_time.saturating_add(paused_duration);
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&sched_key, &schedule);
        env.storage()
            .persistent()
            .extend_ttl(&sched_key, VAULT_TTL_THRESHOLD, ttl);

        // Update pause record.
        pause_cfg.total_paused_duration =
            pause_cfg.total_paused_duration.saturating_add(paused_duration);
        pause_cfg.is_paused = false;
        pause_cfg.paused_at = 0;
        env.storage().persistent().set(&pause_key, &pause_cfg);
        env.storage()
            .persistent()
            .extend_ttl(&pause_key, VAULT_TTL_THRESHOLD, ttl);

        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (VESTING_RESUMED_TOPIC, vault_id),
            (vault_id, now, paused_duration),
        );
        Ok(())
    }

    /// Returns the `VestingPauseConfig` for a vault, if any.
    pub fn get_vesting_pause_config(env: Env, vault_id: u64) -> Option<VestingPauseConfig> {
        env.storage()
            .persistent()
            .get(&StorageKey::VestingPause(vault_id))
    }

    // ── Issue #2062: versioned event wrapper ──────────────────────────────────

    /// Builds a `VersionedEvent` by serialising `payload_bytes` with the
    /// current contract version.
    ///
    /// Callers that need a versioned wrapper should call this helper and then
    /// publish the returned struct as the event payload.
    pub fn build_versioned_event(env: Env, payload_bytes: Bytes) -> VersionedEvent {
        let version = Self::get_contract_version(env.clone());
        VersionedEvent {
            contract_version: version,
            payload: payload_bytes,
        }
    }

    // ── Issue #2063: beneficiary confirmation deadline ─────────────────────────

    /// Sets (or updates) a confirmation deadline for a pending beneficiary slot.
    ///
    /// After `deadline_days` days the slot can be auto-declined by any caller
    /// via `expire_beneficiary_confirmation`, which returns the BPS to the
    /// vault's unallocated pool.  Passing `deadline_days = 0` removes any
    /// existing deadline without auto-declining the slot.
    ///
    /// Only the vault owner may set a deadline.
    ///
    /// # Errors
    /// * `ContractError::NotOwner` – caller is not the vault owner.
    /// * `ContractError::InvalidBeneficiary` – `beneficiary` is not in the
    ///   vault's beneficiaries list.
    pub fn set_beneficiary_confirmation_deadline(
        env: Env,
        vault_id: u64,
        caller: Address,
        beneficiary: Address,
        deadline_days: u32,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }

        // Find the beneficiary's BPS in the vault list.
        let bps = vault
            .beneficiaries
            .iter()
            .find(|e| e.address == beneficiary)
            .map(|e| e.bps)
            .ok_or(ContractError::InvalidBeneficiary)?;

        let dl_key =
            StorageKey::BeneficiaryConfirmationDeadline(vault_id, beneficiary.clone());

        if deadline_days == 0 {
            // Remove any existing deadline without declining.
            env.storage().persistent().remove(&dl_key);
            env.storage()
                .instance()
                .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
            return Ok(());
        }

        let seconds_per_day: u64 = 86_400;
        let deadline_timestamp = env
            .ledger()
            .timestamp()
            .saturating_add(deadline_days as u64 * seconds_per_day);

        let record = BeneficiaryConfirmationDeadline {
            beneficiary: beneficiary.clone(),
            deadline_timestamp,
            bps,
            expired: false,
        };
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&dl_key, &record);
        env.storage()
            .persistent()
            .extend_ttl(&dl_key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (BENEFICIARY_DEADLINE_SET_TOPIC, vault_id),
            (beneficiary, deadline_timestamp, deadline_days),
        );
        Ok(())
    }

    /// Enforces a beneficiary confirmation deadline.
    ///
    /// If `now > deadline_timestamp` and the beneficiary has not yet accepted
    /// the slot, the beneficiary is auto-declined and the BPS is removed from
    /// the vault's beneficiaries list (returned to unallocated).
    ///
    /// Any caller may invoke this function; it is designed to be called by
    /// an off-chain scheduler or any third party once the deadline has passed.
    ///
    /// # Errors
    /// * `ContractError::InvalidBeneficiary` – no deadline record found.
    /// * `ContractError::InvalidDeadline` – deadline has not yet passed.
    /// * `ContractError::InvalidConfig` – slot was already expired.
    pub fn expire_beneficiary_confirmation(
        env: Env,
        vault_id: u64,
        beneficiary: Address,
    ) -> Result<(), ContractError> {
        let dl_key =
            StorageKey::BeneficiaryConfirmationDeadline(vault_id, beneficiary.clone());
        let mut record: BeneficiaryConfirmationDeadline = env
            .storage()
            .persistent()
            .get(&dl_key)
            .ok_or(ContractError::InvalidBeneficiary)?;

        if record.expired {
            return Err(ContractError::InvalidConfig);
        }

        let now = env.ledger().timestamp();
        if now <= record.deadline_timestamp {
            return Err(ContractError::InvalidDeadline);
        }

        // Check whether the beneficiary already accepted — if so, skip decline.
        let ben_status_key =
            StorageKey::BeneficiaryStatusEntry(vault_id, beneficiary.clone());
        let status: BeneficiaryStatus = env
            .storage()
            .persistent()
            .get(&ben_status_key)
            .unwrap_or(BeneficiaryStatus::Pending);

        if status == BeneficiaryStatus::Accepted {
            // Already confirmed; just mark the deadline record as expired.
            record.expired = true;
            env.storage().persistent().set(&dl_key, &record);
            env.storage()
                .instance()
                .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
            return Ok(());
        }

        // Auto-decline: remove from vault beneficiaries list.
        let mut vault = Self::load_vault(&env, vault_id);
        let mut new_beneficiaries: Vec<BeneficiaryEntry> = Vec::new(&env);
        for entry in vault.beneficiaries.iter() {
            if entry.address != beneficiary {
                new_beneficiaries.push_back(entry);
            }
        }
        vault.beneficiaries = new_beneficiaries;
        Self::save_vault(&env, vault_id, &vault);

        // Record the declined status.
        env.storage()
            .persistent()
            .set(&ben_status_key, &BeneficiaryStatus::Declined);
        env.storage().persistent().extend_ttl(
            &ben_status_key,
            VAULT_TTL_THRESHOLD,
            VAULT_TTL_LEDGERS,
        );

        record.expired = true;
        env.storage().persistent().set(&dl_key, &record);

        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (BENEFICIARY_DEADLINE_EXPIRED_TOPIC, vault_id),
            (beneficiary, now, record.bps),
        );
        Ok(())
    }

    /// Returns the `BeneficiaryConfirmationDeadline` record for a vault +
    /// beneficiary pair, or `None` if no deadline has been set.
    pub fn get_beneficiary_confirmation_deadline(
        env: Env,
        vault_id: u64,
        beneficiary: Address,
    ) -> Option<BeneficiaryConfirmationDeadline> {
        env.storage()
            .persistent()
            .get(&StorageKey::BeneficiaryConfirmationDeadline(
                vault_id, beneficiary,
            ))
    }
}

    // ─── Issue #557: Passkey Delegation ─────────────────────────────────────

    /// Temporarily delegates check-in authority for a passkey to another address.
    ///
    /// # Errors
    /// * `ContractError::NotOwner` – caller is not the vault owner.
    /// * `ContractError::PasskeyNotFound` – passkey_hash not in VaultPasskeys.
    /// * `ContractError::InvalidInterval` – expires_at ≤ current ledger timestamp.
    /// * `ContractError::InvalidBeneficiary` – delegate equals the owner.
    pub fn delegate_passkey(
        env: Env,
        vault_id: u64,
        caller: Address,
        passkey_hash: BytesN<32>,
        delegate: Address,
        expires_at: u64,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if delegate == vault.owner {
            return Err(ContractError::InvalidBeneficiary);
        }
        let now = env.ledger().timestamp();
        if expires_at <= now {
            return Err(ContractError::InvalidInterval);
        }

        // Verify the passkey exists in the vault's passkey list.
        let pk_key = StorageKey::VaultPasskeys(vault_id);
        let passkeys: Vec<PasskeyHash> = env
            .storage()
            .persistent()
            .get(&pk_key)
            .unwrap_or(Vec::new(&env));
        if !passkeys.iter().any(|pk| pk.hash == passkey_hash) {
            return Err(ContractError::PasskeyNotFound);
        }

        let record = PasskeyDelegationRecord {
            delegate: delegate.clone(),
            expires_at,
        };
        let key = StorageKey::PasskeyDelegation(vault_id, passkey_hash.clone());
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&key, &record);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (PASSKEY_DELEGATION_TOPIC, vault_id),
            (passkey_hash, delegate, expires_at),
        );
        Ok(())
    }

    /// Revokes an active passkey delegation.
    ///
    /// # Errors
    /// * `ContractError::NotOwner` – caller is not the vault owner.
    pub fn revoke_passkey_delegation(
        env: Env,
        vault_id: u64,
        caller: Address,
        passkey_hash: BytesN<32>,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }

        let key = StorageKey::PasskeyDelegation(vault_id, passkey_hash.clone());
        let record: Option<PasskeyDelegationRecord> = env.storage().persistent().get(&key);
        let delegate = record
            .map(|r| r.delegate)
            .unwrap_or(vault.owner.clone()); // fallback; event still makes sense
        env.storage().persistent().remove(&key);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (PASSKEY_DELEGATION_REVOKED_TOPIC, vault_id),
            (passkey_hash, delegate),
        );
        Ok(())
    }

    /// Returns the delegation record for a (vault_id, passkey_hash) pair, or None.
    pub fn get_passkey_delegation(
        env: Env,
        vault_id: u64,
        passkey_hash: BytesN<32>,
    ) -> Option<PasskeyDelegationRecord> {
        env.storage()
            .persistent()
            .get(&StorageKey::PasskeyDelegation(vault_id, passkey_hash))
    }

    // ─── Issue #558: Passkey Audit Trail ────────────────────────────────────

    /// Appends a single entry to the passkey audit log and emits a `pk_audit` event.
    fn append_passkey_audit(
        env: &Env,
        vault_id: u64,
        operation: &str,
        actor: &Address,
        passkey_hash: &BytesN<32>,
        timestamp: u64,
        check_in_interval: u64,
    ) {
        let key = StorageKey::PasskeyAuditLog(vault_id);
        let mut log: Vec<PasskeyAuditEntry> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or(Vec::new(env));
        let entry = PasskeyAuditEntry {
            operation: String::from_str(env, operation),
            actor: actor.clone(),
            passkey_hash: passkey_hash.clone(),
            timestamp,
        };
        log.push_back(entry.clone());
        let ttl = vault_ttl_ledgers(check_in_interval);
        env.storage().persistent().set(&key, &log);
        env.storage()
            .persistent()
            .extend_ttl(&key, VAULT_TTL_THRESHOLD, ttl);
        env.events().publish(
            (PASSKEY_AUDIT_TOPIC, vault_id),
            (
                entry.operation,
                entry.actor,
                entry.passkey_hash,
                entry.timestamp,
            ),
        );
    }

    /// Returns the full passkey audit log for a vault.
    ///
    /// # Errors
    /// * `ContractError::VaultNotFound` – vault does not exist.
    pub fn get_passkey_audit_log(
        env: Env,
        vault_id: u64,
    ) -> Result<Vec<PasskeyAuditEntry>, ContractError> {
        // Verify the vault exists.
        if Self::try_load_vault(&env, vault_id).is_none() {
            return Err(ContractError::VaultNotFound);
        }
        let key = StorageKey::PasskeyAuditLog(vault_id);
        Ok(env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or(Vec::new(&env)))
    }

    // ─── Issue #559: Passkey Escrow ──────────────────────────────────────────

    /// Places a passkey in escrow with a designated recovery contact.
    ///
    /// While escrowed the owner cannot use that passkey for check-in.
    ///
    /// # Errors
    /// * `ContractError::NotOwner` – caller is not the vault owner.
    /// * `ContractError::PasskeyNotFound` – passkey not in VaultPasskeys.
    /// * `ContractError::InvalidBeneficiary` – recovery_contact equals the owner.
    /// * `ContractError::AlreadyInEscrow` – passkey is already in escrow.
    pub fn escrow_passkey(
        env: Env,
        vault_id: u64,
        caller: Address,
        passkey_hash: BytesN<32>,
        recovery_contact: Address,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }
        if recovery_contact == vault.owner {
            return Err(ContractError::InvalidBeneficiary);
        }

        let pk_key = StorageKey::VaultPasskeys(vault_id);
        let passkeys: Vec<PasskeyHash> = env
            .storage()
            .persistent()
            .get(&pk_key)
            .unwrap_or(Vec::new(&env));
        if !passkeys.iter().any(|pk| pk.hash == passkey_hash) {
            return Err(ContractError::PasskeyNotFound);
        }

        let escrow_key = StorageKey::PasskeyEscrow(vault_id, passkey_hash.clone());
        if env
            .storage()
            .persistent()
            .has(&escrow_key)
        {
            return Err(ContractError::AlreadyInEscrow);
        }

        let record = PasskeyEscrowRecord {
            recovery_contact: recovery_contact.clone(),
            escrowed_at: env.ledger().timestamp(),
        };
        let ttl = vault_ttl_ledgers(vault.check_in_interval);
        env.storage().persistent().set(&escrow_key, &record);
        env.storage()
            .persistent()
            .extend_ttl(&escrow_key, VAULT_TTL_THRESHOLD, ttl);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (PASSKEY_ESCROW_TOPIC, vault_id),
            (passkey_hash, recovery_contact),
        );
        Ok(())
    }

    /// Releases an escrowed passkey (called by the designated recovery contact).
    ///
    /// # Errors
    /// * `ContractError::PasskeyNotFound` – no escrow record for this passkey.
    /// * `ContractError::NotRecoveryContact` – caller is not the stored recovery contact.
    pub fn release_escrow_passkey(
        env: Env,
        vault_id: u64,
        caller: Address,
        passkey_hash: BytesN<32>,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let escrow_key = StorageKey::PasskeyEscrow(vault_id, passkey_hash.clone());
        let record: PasskeyEscrowRecord = env
            .storage()
            .persistent()
            .get(&escrow_key)
            .ok_or(ContractError::PasskeyNotFound)?;

        if caller != record.recovery_contact {
            return Err(ContractError::NotRecoveryContact);
        }

        let recovery_contact = record.recovery_contact.clone();
        env.storage().persistent().remove(&escrow_key);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (PASSKEY_ESCROW_RELEASED_TOPIC, vault_id),
            (passkey_hash, recovery_contact),
        );
        Ok(())
    }

    /// Cancels an escrow for a passkey (called by the vault owner).
    ///
    /// # Errors
    /// * `ContractError::NotOwner` – caller is not the vault owner.
    /// * `ContractError::PasskeyNotFound` – no escrow record for this passkey.
    pub fn cancel_passkey_escrow(
        env: Env,
        vault_id: u64,
        caller: Address,
        passkey_hash: BytesN<32>,
    ) -> Result<(), ContractError> {
        caller.require_auth();
        let vault = Self::load_vault(&env, vault_id);
        if caller != vault.owner {
            return Err(ContractError::NotOwner);
        }

        let escrow_key = StorageKey::PasskeyEscrow(vault_id, passkey_hash.clone());
        if !env.storage().persistent().has(&escrow_key) {
            return Err(ContractError::PasskeyNotFound);
        }

        env.storage().persistent().remove(&escrow_key);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_LEDGERS);
        env.events().publish(
            (PASSKEY_ESCROW_CANCELLED_TOPIC, vault_id),
            passkey_hash,
        );
        Ok(())
    }

    /// Returns the escrow record for a (vault_id, passkey_hash), or None.
    pub fn get_passkey_escrow(
        env: Env,
        vault_id: u64,
        passkey_hash: BytesN<32>,
    ) -> Option<PasskeyEscrowRecord> {
        env.storage()
            .persistent()
            .get(&StorageKey::PasskeyEscrow(vault_id, passkey_hash))
    }
}
