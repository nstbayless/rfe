//! libretro's signatures of the Android cores on its server, checked as RetroArch does
//! (core_signature.h there): <core>.sig, big-endian: magic (8), key id (8), build time (8, never 0),
//! the core's SHA-256 (32), name length (1), name, then r || s (64) of ECDSA P-256 over the SHA-256
//! of everything before it.
use p256::ecdsa::signature::hazmat::PrehashVerifier;
use p256::ecdsa::{Signature, VerifyingKey};
use sha2::{Digest, Sha256};

const MAGIC: &[u8; 8] = b"RACSIG01";
/// Up to the name's length
const FIXED: usize = 8 + 8 + 8 + 32;

/// libretro's keys, current first, from RetroArch's core_signing_keys.h: 0x04 || X || Y
const KEYS: [[u8; 65]; 2] = [
    [
        0x04, 0xf5, 0x34, 0x74, 0x8b, 0x00, 0x9c, 0x94, 0x2e, 0xc7, 0x6a, 0x9a, 0xda, 0x57, 0x86, 0x6b, 0x03, 0xc4, 0x76, 0x8a, 0xaa, 0xbe,
        0xb6, 0xc2, 0x9d, 0xe0, 0x39, 0xbd, 0x12, 0xc4, 0x40, 0x5c, 0x15, 0x64, 0x45, 0x4a, 0x94, 0xb2, 0xfb, 0xe9, 0x4f, 0xe8, 0xae, 0x48,
        0x60, 0x6a, 0x62, 0x99, 0x61, 0x36, 0x05, 0x08, 0xd0, 0xb8, 0x7b, 0x37, 0xe8, 0xc7, 0xd3, 0x34, 0x3c, 0x6e, 0xa1, 0x5e, 0x2b,
    ],
    [
        0x04, 0x95, 0xf9, 0x69, 0x44, 0x5a, 0xb4, 0xec, 0x4f, 0xb6, 0xb1, 0x0c, 0xcc, 0x18, 0xae, 0x31, 0x84, 0xf9, 0x3c, 0x9a, 0x25, 0x67,
        0xa5, 0xc0, 0xfb, 0x79, 0x5c, 0xeb, 0xff, 0x64, 0x2c, 0xb7, 0xee, 0x6e, 0xd8, 0xa5, 0x86, 0xd1, 0x92, 0x99, 0x87, 0x8e, 0xa7, 0xfb,
        0xb5, 0xd9, 0xc0, 0x85, 0xd9, 0x38, 0xbf, 0x0c, 0xd6, 0x2a, 0x6e, 0xc9, 0x6e, 0x1b, 0x5e, 0xb7, 0x58, 0xa5, 0x18, 0xce, 0x04,
    ],
];

/// Is `sig` libretro's signature of `core`, whose file on the server is called `name`?
pub fn check(name: &str, core: &[u8], sig: &[u8]) -> Result<(), String> {
    check_with(&KEYS, name, core, sig)
}

fn check_with(keys: &[[u8; 65]], name: &str, core: &[u8], sig: &[u8]) -> Result<(), String> {
    let bad = |why: &str| format!("{name}: {} ({why})", t!("not signed by libretro"));
    let length = *sig.get(FIXED).ok_or_else(|| bad("too short"))? as usize;
    let signed = sig.get(..FIXED + 1 + length).ok_or_else(|| bad("too short"))?;
    let rs = sig.get(signed.len()..).filter(|rs| rs.len() == 64).ok_or_else(|| bad("wrong length"))?;
    if &signed[..8] != MAGIC {
        return Err(bad("not a signature"));
    }
    if signed[16..24] == [0; 8] {
        return Err(bad("no build time"));
    }
    if &signed[FIXED + 1..] != name.as_bytes() {
        return Err(bad("for another core"));
    }
    if signed[24..56] != Sha256::digest(core)[..] {
        return Err(bad("for other contents"));
    }
    let key = keys.iter().find(|k| Sha256::digest(k)[..8] == signed[8..16]).ok_or_else(|| bad("unknown key"))?;
    let key = VerifyingKey::from_sec1_bytes(key).map_err(|e| bad(&e.to_string()))?;
    let rs = Signature::from_slice(rs).map_err(|e| bad(&e.to_string()))?;
    key.verify_prehash(&Sha256::digest(signed), &rs).map_err(|_| bad("signature does not match"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use p256::ecdsa::signature::hazmat::PrehashSigner;
    use p256::ecdsa::SigningKey;

    fn signed(key: &SigningKey, name: &str, core: &[u8]) -> Vec<u8> {
        let public: [u8; 65] = key.verifying_key().to_encoded_point(false).as_bytes().try_into().unwrap();
        let mut sig = MAGIC.to_vec();
        sig.extend_from_slice(&Sha256::digest(public)[..8]);
        sig.extend_from_slice(&1_798_000_000u64.to_be_bytes());
        sig.extend_from_slice(&Sha256::digest(core));
        sig.push(name.len() as u8);
        sig.extend_from_slice(name.as_bytes());
        let rs: Signature = key.sign_prehash(&Sha256::digest(&sig)).unwrap();
        sig.extend_from_slice(&rs.to_bytes());
        sig
    }

    #[test]
    fn signatures() {
        let key = SigningKey::from_slice(&[7; 32]).unwrap();
        let other = SigningKey::from_slice(&[8; 32]).unwrap();
        let keys = [key.verifying_key().to_encoded_point(false).as_bytes().try_into().unwrap()];
        let sig = signed(&key, "a_libretro_android.so", b"core");
        assert_eq!(check_with(&keys, "a_libretro_android.so", b"core", &sig), Ok(()));
        assert!(check_with(&keys, "a_libretro_android.so", b"corf", &sig).is_err());
        assert!(check_with(&keys, "b_libretro_android.so", b"core", &sig).is_err());
        assert!(check_with(&keys, "a_libretro_android.so", b"core", &sig[..sig.len() - 1]).is_err());
        let mut forged = sig.clone();
        forged[20] ^= 1;
        assert!(check_with(&keys, "a_libretro_android.so", b"core", &forged).is_err());
        assert!(check_with(&keys, "a_libretro_android.so", b"core", &signed(&other, "a_libretro_android.so", b"core")).is_err());
        assert!(check(&"a_libretro_android.so", b"core", &sig).is_err());
    }

    /// One that libretro signed, from its server, if it can be had
    #[test]
    #[ignore = "downloads"]
    fn real_core() {
        let server = "https://buildbot.libretro.com/nightly/android/latest/arm64-v8a";
        let name = "2048_libretro_android.so";
        let get = |url: String| crate::cores::agent().get(url).call().unwrap().body_mut().read_to_vec().unwrap();
        let zip = get(format!("{server}/{name}.zip"));
        let mut core = Vec::new();
        std::io::Read::read_to_end(&mut zip::ZipArchive::new(std::io::Cursor::new(zip)).unwrap().by_name(name).unwrap(), &mut core).unwrap();
        assert_eq!(check(name, &core, &get(format!("{server}/{name}.sig"))), Ok(()));
        assert!(check(name, &core[1..], &get(format!("{server}/{name}.sig"))).is_err());
    }
}
