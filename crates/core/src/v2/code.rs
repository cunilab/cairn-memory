//! The name of a memory: 4 characters an agent can repeat without a mistake.

const LETTERS: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

/// 4 or 5 of `a`–`z` and `2`–`7`, and at least one digit, so no word of a text looks like a code.
pub fn is_code(text: &str) -> bool {
    (4..=5).contains(&text.len())
        && text.bytes().all(|b| LETTERS.contains(&b))
        && text.bytes().any(|b| b.is_ascii_digit())
}

/// A name out of random bytes, or none when they make a word.
pub fn from_random(bytes: [u8; 5], length: usize) -> Option<String> {
    let code: String = bytes[..length]
        .iter()
        .map(|byte| LETTERS[(byte & 31) as usize] as char)
        .collect();
    is_code(&code).then_some(code)
}

/// A new name. The database refuses one that is taken, and then the server asks again.
pub fn new_code(length: usize) -> String {
    use rand::TryRngCore;
    loop {
        let mut bytes = [0; 5];
        rand::rngs::OsRng
            .try_fill_bytes(&mut bytes)
            .expect("operating system random source");
        if let Some(code) = from_random(bytes, length) {
            return code;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_is_never_a_word() {
        for code in ["k7fq", "x2fa", "h2vu", "b6nyz"] {
            assert!(is_code(code), "{code}");
        }
        for word in ["main", "test", "K7FQ", "k7f", "k7fqab", "k1fq", "k8fq", ""] {
            assert!(!is_code(word), "{word}");
        }
        for length in [4, 5] {
            for _ in 0..1000 {
                let code = new_code(length);
                assert!(is_code(&code) && code.len() == length, "{code}");
            }
        }
    }
}
