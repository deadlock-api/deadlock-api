use aes_gcm::Aes256Gcm;
use aes_gcm::aead::{Aead as _, Generate as _, Key, KeyInit as _, Nonce};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use thiserror::Error;
use uuid::Uuid;

/// Response from Patreon OAuth token endpoint
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct TokenResponse {
    pub(crate) access_token: String,
    pub(crate) refresh_token: String,
    pub(crate) expires_in: i64,
}

/// Patron identity information from Patreon API
#[derive(Debug, Clone)]
pub(crate) struct PatronIdentity {
    /// Patreon user ID
    pub(crate) id: String,
    /// User's email address
    pub(crate) email: Option<String>,
}

/// Raw response from Patreon identity endpoint (JSON:API format)
#[derive(Debug, Deserialize)]
pub(crate) struct IdentityResponse {
    pub(crate) data: IdentityData,
}

#[derive(Debug, Deserialize)]
pub(crate) struct IdentityData {
    pub(crate) id: String,
    pub(crate) attributes: IdentityAttributes,
}

#[derive(Debug, Deserialize)]
pub(crate) struct IdentityAttributes {
    pub(crate) email: Option<String>,
}

/// Membership information for a patron
#[derive(Debug, Clone)]
pub(crate) struct Membership {
    /// Tier ID the patron is subscribed to
    pub(crate) tier_id: Option<String>,
    /// Currently entitled amount in cents
    pub(crate) pledge_amount_cents: i32,
    /// Patron status (e.g., `active_patron`, `declined_patron`, `former_patron`)
    pub(crate) patron_status: Option<String>,
}

/// Raw response from Patreon identity endpoint with memberships included (JSON:API format)
#[derive(Debug, Deserialize)]
pub(crate) struct IdentityWithMembershipsResponse {
    #[expect(dead_code, reason = "part of the deserialized Patreon response")]
    pub(crate) data: IdentityData,
    #[serde(default)]
    pub(crate) included: Vec<IncludedResource>,
}

/// A resource included in the JSON:API response
#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
pub(crate) enum IncludedResource {
    #[serde(rename = "member")]
    Member(MemberResource),
    #[serde(other)]
    Other,
}

/// Member resource from JSON:API included array
#[derive(Debug, Deserialize)]
pub(crate) struct MemberResource {
    #[expect(dead_code, reason = "part of the deserialized Patreon response")]
    pub(crate) id: String,
    pub(crate) attributes: MemberAttributes,
    #[serde(default)]
    pub(crate) relationships: MemberRelationships,
}

/// Member attributes from Patreon API
#[derive(Debug, Deserialize)]
pub(crate) struct MemberAttributes {
    /// Currently entitled amount in cents
    pub(crate) currently_entitled_amount_cents: Option<i32>,
    /// Patron status
    pub(crate) patron_status: Option<String>,
    /// Number of months between charges (1 = monthly, 12 = annual)
    pub(crate) pledge_cadence: Option<i32>,
}

/// Member relationships from Patreon API
#[derive(Debug, Default, Deserialize)]
pub(crate) struct MemberRelationships {
    #[serde(default)]
    pub(crate) currently_entitled_tiers: TierRelationship,
    #[serde(default)]
    #[expect(dead_code, reason = "part of the deserialized Patreon response")]
    pub(crate) campaign: CampaignRelationship,
}

/// Tier relationship data
#[derive(Debug, Default, Deserialize)]
pub(crate) struct TierRelationship {
    #[serde(default)]
    pub(crate) data: Vec<TierRef>,
}

/// Reference to a tier
#[derive(Debug, Deserialize)]
pub(crate) struct TierRef {
    pub(crate) id: String,
    #[serde(rename = "type")]
    #[expect(dead_code, reason = "part of the deserialized Patreon response")]
    pub(crate) resource_type: String,
}

/// Campaign relationship data
#[derive(Debug, Default, Deserialize)]
pub(crate) struct CampaignRelationship {
    #[expect(dead_code, reason = "part of the deserialized Patreon response")]
    pub(crate) data: Option<CampaignRef>,
}

/// Reference to a campaign
#[derive(Debug, Deserialize)]
#[expect(dead_code, reason = "part of the deserialized Patreon response")]
pub(crate) struct CampaignRef {
    pub(crate) id: String,
    #[serde(rename = "type")]
    pub(crate) resource_type: String,
}

/// Error type for Patreon API calls
#[derive(Debug, Error)]
pub(crate) enum PatreonError {
    #[error("HTTP request failed: {0}")]
    Request(#[from] reqwest::Error),
}

pub(crate) type PatreonResult<T> = Result<T, PatreonError>;

/// Patron record from the database
#[derive(Debug, Clone)]
pub(crate) struct Patron {
    pub(crate) id: Uuid,
    pub(crate) patreon_user_id: String,
    #[expect(dead_code, reason = "mirrors the table row")]
    pub(crate) email: Option<String>,
    pub(crate) tier_id: Option<String>,
    pub(crate) pledge_amount_cents: Option<i32>,
    /// Override for slot limit (when set, takes precedence over pledge-based calculation)
    pub(crate) slot_override: Option<i32>,
    pub(crate) is_active: bool,
    pub(crate) access_token: Option<String>,
    pub(crate) refresh_token: Option<String>,
    pub(crate) token_expires_at: Option<DateTime<Utc>>,
    pub(crate) last_verified_at: Option<DateTime<Utc>>,
    #[expect(dead_code, reason = "mirrors the table row")]
    pub(crate) created_at: DateTime<Utc>,
    #[expect(dead_code, reason = "mirrors the table row")]
    pub(crate) updated_at: DateTime<Utc>,
}

impl Patron {
    /// Calculates the number of Steam account slots for this patron.
    ///
    /// Uses `slot_override` if set, otherwise calculates from `pledge_amount_cents / 150` capped at 100.
    pub(crate) fn slot_limit(&self) -> i32 {
        calculate_slot_limit(self.slot_override, self.pledge_amount_cents, self.is_active)
    }
}

/// Calculates the number of Steam account slots from raw values.
///
/// Uses `slot_override` if set, otherwise calculates from `pledge_amount_cents / 150` capped at 100.
/// An inactive membership has no slots unless an override grants them.
pub(crate) fn calculate_slot_limit(
    slot_override: Option<i32>,
    pledge_amount_cents: Option<i32>,
    is_active: bool,
) -> i32 {
    slot_override.unwrap_or_else(|| {
        let pledge_amount_cents = pledge_amount_cents.unwrap_or_default();
        if !is_active || pledge_amount_cents <= 0 {
            0
        } else {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "saturating cast, clamped to 1..=100 right after"
            )]
            let slots = (f64::from(pledge_amount_cents) / 150.0).round() as i32;
            slots.clamp(1, 100)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_slot_limit_with_override_ignores_pledge() {
        assert_eq!(calculate_slot_limit(Some(5), Some(0), true), 5);
        assert_eq!(calculate_slot_limit(Some(5), None, true), 5);
        assert_eq!(calculate_slot_limit(Some(3), Some(10000), true), 3);
    }

    #[test]
    fn test_slot_limit_without_override_uses_pledge() {
        assert_eq!(calculate_slot_limit(None, Some(500), true), 3);
        assert_eq!(calculate_slot_limit(None, Some(250), true), 2);
        assert_eq!(calculate_slot_limit(None, Some(150), true), 1);
        assert_eq!(calculate_slot_limit(None, Some(1500), true), 10);
        assert_eq!(calculate_slot_limit(None, Some(3000), true), 20);
        assert_eq!(calculate_slot_limit(None, Some(7500), true), 50);
        assert_eq!(calculate_slot_limit(None, Some(10000), true), 67);

        // Capped at 100
        assert_eq!(calculate_slot_limit(None, Some(15000), true), 100);
        assert_eq!(calculate_slot_limit(None, Some(20000), true), 100);
    }

    #[test]
    fn test_slot_limit_inactive_needs_override() {
        assert_eq!(calculate_slot_limit(None, Some(1500), false), 0);
        assert_eq!(calculate_slot_limit(Some(5), Some(1500), false), 5);
    }

    #[test]
    fn test_slot_limit_no_override_no_pledge() {
        assert_eq!(calculate_slot_limit(None, None, true), 0);
        assert_eq!(calculate_slot_limit(None, Some(0), true), 0);
    }

    #[test]
    fn test_slot_limit_override_zero() {
        // slot_override of 0 means explicitly set to 0 slots
        assert_eq!(calculate_slot_limit(Some(0), Some(500), true), 0);
    }
}

/// Error type for token encryption/decryption
#[derive(Debug, Error)]
pub(crate) enum TokenCryptoError {
    #[error("Invalid encryption key: {0}")]
    InvalidKey(String),
    #[error("Encryption failed")]
    EncryptionFailed,
    #[error("Decryption failed")]
    DecryptionFailed,
    #[error("Invalid encrypted data format")]
    InvalidFormat,
}

/// The AES-256-GCM cipher for a hex-encoded 32-byte key.
fn token_cipher(key_hex: &str) -> Result<Aes256Gcm, TokenCryptoError> {
    let key_bytes = hex::decode(key_hex)
        .map_err(|e| TokenCryptoError::InvalidKey(format!("Invalid hex key: {e}")))?;
    let key = Key::<Aes256Gcm>::try_from(key_bytes.as_slice()).map_err(|_wrong_len| {
        TokenCryptoError::InvalidKey(format!("Key must be 32 bytes, got {}", key_bytes.len()))
    })?;
    Ok(Aes256Gcm::new(&key))
}

/// Encrypts a token using AES-256-GCM
/// Returns base64-encoded nonce + ciphertext
pub(crate) fn encrypt_token(plaintext: &str, key_hex: &str) -> Result<String, TokenCryptoError> {
    let cipher = token_cipher(key_hex)?;

    let nonce = Nonce::<Aes256Gcm>::generate();

    let ciphertext = cipher
        .encrypt(&nonce, plaintext.as_bytes())
        .map_err(|_opaque| TokenCryptoError::EncryptionFailed)?;

    // Combine nonce + ciphertext and base64 encode
    let mut combined = nonce.to_vec();
    combined.extend(ciphertext);

    Ok(base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        &combined,
    ))
}

/// Decrypts a token encrypted with `encrypt_token`
pub(crate) fn decrypt_token(encrypted: &str, key_hex: &str) -> Result<String, TokenCryptoError> {
    let cipher = token_cipher(key_hex)?;

    let combined = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, encrypted)
        .map_err(|_not_base64| TokenCryptoError::InvalidFormat)?;

    let Some((nonce_bytes, ciphertext)) = combined.split_first_chunk::<12>() else {
        return Err(TokenCryptoError::InvalidFormat);
    };
    let nonce = Nonce::<Aes256Gcm>::from(*nonce_bytes);

    let plaintext = cipher
        .decrypt(&nonce, ciphertext)
        .map_err(|_opaque| TokenCryptoError::DecryptionFailed)?;

    String::from_utf8(plaintext).map_err(|_not_utf8| TokenCryptoError::DecryptionFailed)
}
