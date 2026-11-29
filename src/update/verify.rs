use aws_lc_rs::{
    error::Unspecified,
    signature::{ED25519, UnparsedPublicKey},
};

const PUBLIC_KEY: &[u8; 32] = include_bytes!("../../assets/public.key");
pub(super) const SIGNATURE_SIZE: usize = 64;

pub fn verify(data: &[u8], signature: &[u8]) -> Result<(), Unspecified> {
    UnparsedPublicKey::new(&ED25519, PUBLIC_KEY).verify(data, signature)
}
