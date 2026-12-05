use argon2::password_hash::{self, Output, ParamsString, PasswordHash, Salt, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use memex_core::{Error, Result};
use sha2::{Digest, Sha256};

pub const MIN_PASSWORD_LEN: usize = 10;

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut buf = [0u8; N];
    rand::fill(&mut buf);
    buf
}

/// Hashes a password with Argon2id. Waits for its turn: only so many
/// hashes run at once (see [`memex_crypt::KdfGate`]).
pub fn hash_password(password: &str) -> Result<String> {
    let salt = SaltString::encode_b64(&random_bytes::<16>()).map_err(Error::internal)?;
    let hash =
        phc(Algorithm::default(), Version::default(), Params::default(), password.as_bytes(), salt.as_salt())
            .map_err(Error::internal)?;
    Ok(hash.to_string())
}

/// Checks a password against its hash, waiting for its turn like
/// [`hash_password`]. The algorithm, version and cost are those the hash
/// was made with.
pub fn verify_password(password: &str, hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(hash) else { return false };
    let (Some(salt), Some(expected)) = (parsed.salt, parsed.hash) else { return false };
    let computed = || -> password_hash::Result<PasswordHash<'_>> {
        let algorithm = Algorithm::try_from(parsed.algorithm)?;
        let version = parsed.version.map(Version::try_from).transpose()?.unwrap_or_default();
        phc(algorithm, version, Params::try_from(&parsed)?, password.as_bytes(), salt)
    };
    // `Output` compares in constant time.
    computed().is_ok_and(|computed| computed.hash == Some(expected))
}

/// What `PasswordHasher::hash_password` of the `argon2` crate does, with
/// the turn and the memory of the process-wide gate instead of an
/// allocation per call.
fn phc<'a>(
    algorithm: Algorithm,
    version: Version,
    params: Params,
    password: &[u8],
    salt: Salt<'a>,
) -> password_hash::Result<PasswordHash<'a>> {
    let mut salt_bytes = [0u8; 64];
    let salt_bytes = salt.decode_b64(&mut salt_bytes)?;
    let output_len = params.output_len().unwrap_or(Params::DEFAULT_OUTPUT_LEN);
    let params_string = ParamsString::try_from(&params)?;
    let argon2 = Argon2::new(algorithm, version, params);
    let output = Output::init_with(output_len, |out| {
        Ok(memex_crypt::argon2_hash(&argon2, password, salt_bytes, out)?)
    })?;
    Ok(PasswordHash {
        algorithm: algorithm.ident(),
        version: Some(version.into()),
        params: params_string,
        salt: Some(salt),
        hash: Some(output),
    })
}

pub fn check_password_strength(password: &str) -> Result<()> {
    if password.chars().count() < MIN_PASSWORD_LEN {
        return Err(Error::invalid("error-password-weak", "password must be at least 10 characters long"));
    }
    if password.len() > 1024 {
        return Err(Error::invalid("error-invalid", "password is too long"));
    }
    Ok(())
}

/// A new opaque token: 256 random bits, URL-safe.
pub fn new_token() -> String {
    URL_SAFE_NO_PAD.encode(random_bytes::<32>())
}

/// What is stored in the database in place of a token.
pub fn hash_token(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

/// PKCE `S256` transformation of a code verifier.
pub fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// Constant-time string comparison.
pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords() {
        let h = hash_password("correct horse battery").unwrap();
        assert!(h.starts_with("$argon2id$"));
        assert!(verify_password("correct horse battery", &h));
        assert!(!verify_password("wrong", &h));
        assert!(!verify_password("x", "not a hash"));
        assert!(check_password_strength("short").is_err());
        assert!(check_password_strength("long enough!").is_ok());
    }

    /// Hashes are the ones the `argon2` crate makes and checks by itself:
    /// those stored before this code verify, and those it makes would
    /// verify with any other Argon2 implementation.
    #[test]
    fn hashes_are_interchangeable_with_the_reference_api() {
        use argon2::password_hash::{PasswordHasher, PasswordVerifier};
        let salt = SaltString::encode_b64(&[9u8; 16]).unwrap();
        let reference = Argon2::default().hash_password(b"correct horse battery", &salt).unwrap().to_string();
        assert!(reference.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"));
        assert!(verify_password("correct horse battery", &reference));
        assert!(!verify_password("correct horse batterz", &reference));
        // Same inputs, same string.
        let ours = phc(
            Algorithm::default(),
            Version::default(),
            Params::default(),
            b"correct horse battery",
            salt.as_salt(),
        )
        .unwrap()
        .to_string();
        assert_eq!(ours, reference);
        // And what we make verifies with the reference.
        let made = hash_password("another long password").unwrap();
        let parsed = PasswordHash::new(&made).unwrap();
        assert!(Argon2::default().verify_password(b"another long password", &parsed).is_ok());
        assert!(Argon2::default().verify_password(b"another long passworD", &parsed).is_err());
        // A hash made with other costs, or another variant, is checked with its own.
        let params = Params::new(64, 3, 1, Some(24)).unwrap();
        let other = Argon2::new(Algorithm::Argon2i, Version::V0x13, params)
            .hash_password(b"correct horse battery", &salt)
            .unwrap()
            .to_string();
        assert!(other.starts_with("$argon2i$"));
        assert!(verify_password("correct horse battery", &other));
        assert!(!verify_password("wrong", &other));
        // Truncated or tampered hashes are refused, not accepted.
        assert!(!verify_password("correct horse battery", &reference[..reference.len() - 4]));
        assert!(!verify_password("correct horse battery", "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ"));
    }

    #[test]
    fn tokens_are_unique_and_hash_is_stable() {
        let (a, b) = (new_token(), new_token());
        assert_ne!(a, b);
        assert_eq!(a.len(), 43);
        assert_eq!(hash_token(&a), hash_token(&a));
        assert_ne!(hash_token(&a), hash_token(&b));
    }

    #[test]
    fn pkce_matches_rfc7636_example() {
        assert_eq!(
            pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }
}
