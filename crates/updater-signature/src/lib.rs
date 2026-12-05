//! ML-DSA-65 signatures for Cap's updater artifacts.
//!
//! The signed message is a fixed label followed by the SHA-512 digest of the
//! artifact, so an artifact of any size is signed and checked while streaming.
//! Signatures are stored base64-encoded in `<address>.mldsa.sig`, where the
//! address is the SHA-256 of the artifact's minisign signature text. The
//! updater knows that text from the update manifest before it downloads the
//! artifact.

use aws_lc_rs::{
    digest,
    encoding::AsDer as _,
    signature::{KeyPair as _, ML_DSA_65, ML_DSA_65_SIGNING, PqdsaKeyPair, UnparsedPublicKey},
};
use base64::Engine as _;

const LABEL: &[u8] = b"cap-updater-mldsa65-v1\0";
const BASE64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    InvalidKey,
    InvalidSignature,
    Mismatch,
    Signing,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InvalidKey => "invalid key",
            Self::InvalidSignature => "invalid signature encoding",
            Self::Mismatch => "signature does not match",
            Self::Signing => "signing failed",
        })
    }
}

impl std::error::Error for Error {}

/// Streaming SHA-512 of an artifact.
pub struct Digest(digest::Context);

impl Default for Digest {
    fn default() -> Self {
        Self(digest::Context::new(&digest::SHA512))
    }
}

impl Digest {
    pub fn update(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    pub fn finish(self) -> ArtifactDigest {
        let mut out = [0_u8; 64];
        out.copy_from_slice(self.0.finish().as_ref());
        ArtifactDigest(out)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArtifactDigest([u8; 64]);

impl ArtifactDigest {
    pub fn of(bytes: &[u8]) -> Self {
        let mut digest = Digest::default();
        digest.update(bytes);
        digest.finish()
    }

    fn message(&self) -> Vec<u8> {
        [LABEL, &self.0].concat()
    }
}

/// The file name a signature is stored under, from the artifact's minisign
/// signature text as the update manifest carries it.
pub fn signature_file_name(minisign_signature: &str) -> String {
    let hash = digest::digest(&digest::SHA256, minisign_signature.trim().as_bytes());
    let mut name = String::with_capacity(64 + 11);
    for byte in hash.as_ref() {
        name.push_str(&format!("{byte:02x}"));
    }
    name.push_str(".mldsa.sig");
    name
}

/// Checks a base64 signature file against a base64 DER public key.
pub fn verify(
    public_key: &str,
    signature_file: &[u8],
    artifact: &ArtifactDigest,
) -> Result<(), Error> {
    let key = BASE64
        .decode(public_key.trim())
        .map_err(|_| Error::InvalidKey)?;
    let text = std::str::from_utf8(signature_file).map_err(|_| Error::InvalidSignature)?;
    let signature = BASE64
        .decode(text.trim())
        .map_err(|_| Error::InvalidSignature)?;
    UnparsedPublicKey::new(&ML_DSA_65, &key)
        .verify(&artifact.message(), &signature)
        .map_err(|_| Error::Mismatch)
}

pub struct SigningKey(PqdsaKeyPair);

impl SigningKey {
    /// From a base64 PKCS#8 private key.
    pub fn from_base64(private_key: &str) -> Result<Self, Error> {
        let der = BASE64
            .decode(private_key.trim())
            .map_err(|_| Error::InvalidKey)?;
        PqdsaKeyPair::from_pkcs8(&ML_DSA_65_SIGNING, &der)
            .map(Self)
            .map_err(|_| Error::InvalidKey)
    }

    /// Returns the base64 PKCS#8 private key and base64 DER public key.
    pub fn generate() -> Result<(String, String), Error> {
        let pair = PqdsaKeyPair::generate(&ML_DSA_65_SIGNING).map_err(|_| Error::Signing)?;
        let private = pair.to_pkcs8v1().map_err(|_| Error::Signing)?;
        let key = Self(pair);
        Ok((BASE64.encode(private.as_ref()), key.public_key()?))
    }

    pub fn public_key(&self) -> Result<String, Error> {
        let der = self
            .0
            .public_key()
            .as_der()
            .map_err(|_| Error::InvalidKey)?;
        Ok(BASE64.encode(der.as_ref()))
    }

    /// The signature file contents for an artifact.
    pub fn sign(&self, artifact: &ArtifactDigest) -> Result<String, Error> {
        let mut signature = vec![0_u8; ML_DSA_65_SIGNING.signature_len()];
        let len = self
            .0
            .sign(&artifact.message(), &mut signature)
            .map_err(|_| Error::Signing)?;
        signature.truncate(len);
        Ok(format!("{}\n", BASE64.encode(signature)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_and_verifies() {
        let (private, public) = SigningKey::generate().unwrap();
        let key = SigningKey::from_base64(&private).unwrap();
        assert_eq!(key.public_key().unwrap(), public);
        let digest = ArtifactDigest::of(b"artifact");
        let file = key.sign(&digest).unwrap();
        assert_eq!(verify(&public, file.as_bytes(), &digest), Ok(()));
    }

    #[test]
    fn streamed_digest_matches() {
        let mut digest = Digest::default();
        digest.update(b"arti");
        digest.update(b"fact");
        assert_eq!(digest.finish(), ArtifactDigest::of(b"artifact"));
    }

    #[test]
    fn rejects_changed_artifact_signature_and_key() {
        let (private, public) = SigningKey::generate().unwrap();
        let (_, other_public) = SigningKey::generate().unwrap();
        let key = SigningKey::from_base64(&private).unwrap();
        let digest = ArtifactDigest::of(b"artifact");
        let file = key.sign(&digest).unwrap();

        let tampered = ArtifactDigest::of(b"artifacT");
        assert_eq!(
            verify(&public, file.as_bytes(), &tampered),
            Err(Error::Mismatch)
        );
        assert_eq!(
            verify(&other_public, file.as_bytes(), &digest),
            Err(Error::Mismatch)
        );

        let mut raw = BASE64.decode(file.trim()).unwrap();
        raw[10] ^= 1;
        let flipped = BASE64.encode(raw);
        assert_eq!(
            verify(&public, flipped.as_bytes(), &digest),
            Err(Error::Mismatch)
        );
        assert_eq!(
            verify(&public, b"not base64!", &digest),
            Err(Error::InvalidSignature)
        );
        assert_eq!(
            verify("not base64!", file.as_bytes(), &digest),
            Err(Error::InvalidKey)
        );
    }

    #[test]
    fn file_name_ignores_surrounding_whitespace() {
        let name = signature_file_name("  abc\n");
        assert_eq!(name, signature_file_name("abc"));
        assert_eq!(name.len(), 64 + ".mldsa.sig".len());
        assert!(name.ends_with(".mldsa.sig"));
    }
}
