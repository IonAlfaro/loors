//! Unguessable identifiers and access tokens.

/// 32 random bytes from the operating system, in hexadecimal.
pub fn generate_random_token() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("Operating system random source unavailable");
    hex::encode(bytes)
}
