//! The rustls crypto provider pitchfork uses.

use rustls::crypto::CryptoProvider;

/// The *ring* provider.
///
/// rustls 0.23.48 deprecated it because it has no post-quantum key exchange.
/// Its replacement is aws-lc-rs, which pitchfork does not build.
#[allow(deprecated)]
pub fn ring_provider() -> CryptoProvider {
    rustls::crypto::ring::default_provider()
}
