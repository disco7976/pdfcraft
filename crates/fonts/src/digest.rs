//! A stable 128-bit digest of bytes: the same on every platform, build and run (unlike
//! `std`'s `DefaultHasher`, whose output may change between releases). It names font files
//! across sessions ([`crate::FaceKey::digest`]) and subset programs in a document. It is not a
//! cryptographic hash: a matching digest says "same file" between fonts the user has, and a
//! crafted collision can only make a document name another face of the same name.

/// The digest of `bytes`: two 64-bit lanes over little-endian 8-byte words, each finished with
/// the splitmix64 mixer, the length mixed into both.
pub fn digest(bytes: &[u8]) -> [u8; 16] {
    const P1: u64 = 0x9E37_79B9_7F4A_7C15;
    const P2: u64 = 0xC2B2_AE3D_27D4_EB4F;
    let (mut a, mut b) = (0x243F_6A88_85A3_08D3u64, 0x1319_8A2E_0370_7344u64);
    let mut words = bytes.chunks_exact(8);
    for w in words.by_ref() {
        let mut word = [0u8; 8];
        word.copy_from_slice(w);
        let w = u64::from_le_bytes(word);
        a = (a ^ w).wrapping_mul(P1).rotate_left(31);
        b = (b ^ w.rotate_left(29)).wrapping_mul(P2).rotate_left(27);
    }
    let mut tail = [0u8; 8];
    let rest = words.remainder();
    tail.get_mut(..rest.len()).into_iter().for_each(|t| t.copy_from_slice(rest));
    let w = u64::from_le_bytes(tail);
    let len = bytes.len() as u64;
    a = mix(a ^ w ^ len);
    b = mix(b ^ w.rotate_left(29) ^ len.rotate_left(32) ^ a);
    let mut out = [0u8; 16];
    out[..8].copy_from_slice(&a.to_le_bytes());
    out[8..].copy_from_slice(&b.to_le_bytes());
    out
}

/// The splitmix64 finaliser.
fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// `digest` as 32 lower-case hexadecimal digits.
pub fn hex(digest: &[u8; 16]) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// The 32 hexadecimal digits [`hex`] writes, read back.
pub fn from_hex(s: &str) -> Option<[u8; 16]> {
    let bytes = s.as_bytes();
    if bytes.len() != 32 {
        return None;
    }
    let mut out = [0u8; 16];
    for (o, pair) in out.iter_mut().zip(bytes.chunks_exact(2)) {
        *o = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_byte_and_the_length_change_the_digest() {
        let base = b"The quick brown fox jumps over the lazy dog".to_vec();
        let d = digest(&base);
        for i in 0..base.len() {
            let mut changed = base.clone();
            changed[i] ^= 1;
            assert_ne!(digest(&changed), d, "byte {i}");
        }
        assert_ne!(digest(&base[..base.len() - 1]), d);
        let mut padded = base.clone();
        padded.push(0);
        assert_ne!(digest(&padded), d, "a trailing zero is not the same input");
        assert_ne!(digest(b""), digest(&[0]));
        assert_eq!(from_hex(&hex(&d)), Some(d));
        assert_eq!(from_hex("zz"), None);
    }
}
