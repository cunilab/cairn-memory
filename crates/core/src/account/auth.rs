//! Password, email and token primitives (ported unchanged from 0.1.5).

use crate::error::Error;
use crate::id::hex;
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use rand::TryRngCore;
use rand::rngs::OsRng;
use serde::Serialize;
use sha2::{Digest, Sha256};

pub const AUTH_SESSION_SECONDS: i64 = 30 * 24 * 60 * 60;
const MIN_PASSWORD_BYTES: usize = 12;

/// Servers map this error text to 403: a device token reached a web-only action.
pub const WEB_ONLY_ERROR: &str = "web console session required; device tokens cannot do this";
/// Servers map this error text to 403: a non-admin web session reached an admin action.
pub const ADMIN_ONLY_ERROR: &str = "admin web session required; only the admin account can do this";

#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountStatus {
    Active,
    Disabled,
}

impl AccountStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Disabled => "disabled",
        }
    }
}

#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Account {
    pub person_id: String,
    pub email: String,
    pub status: AccountStatus,
    /// Only the bootstrap account is an admin; it alone may create accounts.
    pub is_admin: bool,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub created_at: i64,
}

pub fn normalize_email(email: &str) -> Result<String, Error> {
    let normalized = email.trim().to_ascii_lowercase();
    let valid = normalized.len() <= 320
        && normalized.split('@').count() == 2
        && normalized
            .split('@')
            .all(|part| !part.is_empty() && !part.chars().any(char::is_whitespace));
    if !valid {
        return Err(Error::Validation(
            "email must be a valid account identifier".to_owned(),
        ));
    }
    Ok(normalized)
}

pub fn validate_password(password: &str) -> Result<(), Error> {
    let length = password.len();
    if !(MIN_PASSWORD_BYTES..=1024).contains(&length) {
        return Err(Error::Validation(format!(
            "password must be between {MIN_PASSWORD_BYTES} and 1024 bytes"
        )));
    }
    Ok(())
}

pub fn hash_password(password: &str) -> Result<String, Error> {
    // A new 16-byte salt from the operating system on every call.
    Argon2::default()
        .hash_password(password.as_bytes())
        .map(|hash| hash.to_string())
        .map_err(|_| Error::Validation("password hashing failed".to_owned()))
}

pub fn verify_password(password: &str, encoded_hash: &str) -> bool {
    let Ok(hash) = PasswordHash::new(encoded_hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &hash)
        .is_ok()
}

pub fn random_token(prefix: &str) -> String {
    let mut bytes = [0_u8; 32];
    OsRng
        .try_fill_bytes(&mut bytes)
        .expect("operating system random source");
    format!("{prefix}-{}", hex(&bytes))
}

pub fn hash_token(token: &str) -> String {
    hex(&Sha256::digest(token.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn email_and_password_rules() {
        assert_eq!(normalize_email(" A@B.io ").as_deref(), Ok("a@b.io"));
        assert!(normalize_email("no-at").is_err());
        assert!(validate_password("short").is_err());
        assert!(validate_password("long-enough-pw").is_ok());
    }

    #[test]
    fn hash_round_trip_and_tokens() {
        let hash = hash_password("long-enough-pw").expect("hash");
        assert!(verify_password("long-enough-pw", &hash));
        assert!(!verify_password("wrong-password!", &hash));
        // New hashes keep these Argon2 parameters, a 16-byte salt and a 32-byte output.
        let parts: Vec<&str> = hash.split('$').collect();
        assert_eq!(parts[1..4], ["argon2id", "v=19", "m=19456,t=2,p=1"]);
        assert_eq!((parts[4].len(), parts[5].len()), (22, 43));
        assert_ne!(hash, hash_password("long-enough-pw").expect("hash"));
        let token = random_token("cairn-device");
        let random = token.strip_prefix("cairn-device-").expect("prefix");
        assert_eq!(random.len(), 64);
        assert!(random.bytes().all(|b| b"0123456789abcdef".contains(&b)));
        assert_ne!(token, random_token("cairn-device"));
        assert_eq!(hash_token(&token).len(), 64);
    }

    /// Written by argon2 0.5.3: an account made before an upgrade must still sign in.
    #[test]
    fn a_stored_password_hash_from_before_still_verifies() {
        let stored = "$argon2id$v=19$m=19456,t=2,p=1$gTf4/PMmKBuk/4oAVs5ZbQ$NJQwDSWT2anYgDSbuM4f8xAGyyU4EH1rAkbJCvZdD5I";
        assert!(verify_password("cairn-fixture-password-0123", stored));
        assert!(!verify_password("cairn-fixture-password-0124", stored));
    }

    /// Device and session tokens are stored as this SHA-256: any other value signs everyone out.
    #[test]
    fn a_token_hash_does_not_change() {
        let token = "cairn-device-00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
        assert_eq!(
            hash_token(token),
            "6dc9f50b97e22330e2eeff66e73e25bb1ff6f531a90ae47a7712abdc90414fdb"
        );
    }
}
