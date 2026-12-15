use hmac::{Hmac, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

/// Cooks up a lowercase hex HMAC-SHA256(key = pin, msg = nonce) so Wi-Fi randos can't hijack the stream.
pub fn compute_auth_tag(pin: &str, nonce: &str) -> String {
    let mut mac =
        HmacSha256::new_from_slice(pin.as_bytes()).expect("HMAC accepts keys of any length");
    mac.update(nonce.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

/// Constant-time vibe check on the hex-encoded HMAC-SHA256 tag.
pub fn verify_auth_tag(pin: &str, nonce: &str, tag_hex: &str) -> bool {
    let Ok(tag_bytes) = hex::decode(tag_hex.trim()) else {
        return false;
    };
    let mut mac =
        HmacSha256::new_from_slice(pin.as_bytes()).expect("HMAC accepts keys of any length");
    mac.update(nonce.as_bytes());
    mac.verify_slice(&tag_bytes).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_tag_verifies() {
        let tag = compute_auth_tag("482910", "0123456789abcdef");
        assert!(verify_auth_tag("482910", "0123456789abcdef", &tag));
        assert!(!verify_auth_tag("000000", "0123456789abcdef", &tag));
        assert!(!verify_auth_tag("482910", "different-nonce", &tag));
        assert!(!verify_auth_tag("482910", "0123456789abcdef", "not-hex"));
    }
}
