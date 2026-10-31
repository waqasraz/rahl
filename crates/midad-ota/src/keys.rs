//! Public keys whose signatures a device accepts.
//!
//! The release key's seed is the GitHub Actions secret `OTA_SIGNING_KEY`
//! (made with `midad-release keygen`, 2026-10-30). To rotate it, add the new
//! key here, ship a build signed with the old one, then switch CI to the new
//! seed and drop the old key in a later build. A device whose build does not
//! know the current key can only be updated over USB.

/// `0c8dea8fafa91c8b8149dad96f1818ad6c6b3f7135abcea59f489545c1a69a36`
pub const RELEASE: [[u8; 32]; 1] = [[
        0x0c, 0x8d, 0xea, 0x8f, 0xaf, 0xa9, 0x1c, 0x8b,
        0x81, 0x49, 0xda, 0xd9, 0x6f, 0x18, 0x18, 0xad,
        0x6c, 0x6b, 0x3f, 0x71, 0x35, 0xab, 0xce, 0xa5,
        0x9f, 0x48, 0x95, 0x45, 0xc1, 0xa6, 0x9a, 0x36,
]];

#[cfg(test)]
mod tests {
    #[test]
    fn release_key_is_set() {
        assert_eq!(crate::hex(&super::RELEASE[0]), "0c8dea8fafa91c8b8149dad96f1818ad6c6b3f7135abcea59f489545c1a69a36");
    }
}
