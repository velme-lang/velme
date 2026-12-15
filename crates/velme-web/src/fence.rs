//! Frame rules shared by every browser channel: the Worker frame, the `velme-web/1` port, paste control and the
//! Stage 1 state step. Changing one here changes it for all of them.

use crate::HostTag;

/// A fence id: a canonical unsigned decimal u64, with no sign and no leading zero except `0`.
pub(crate) fn canonical_u64(text: &str) -> Option<u64> {
    text.parse::<u64>().ok().filter(|n| n.to_string() == text)
}

/// One little-endian u32 length-prefixed section, advancing `frame` past it.
pub(crate) fn section<'a>(frame: &mut &'a [u8]) -> Result<&'a [u8], HostTag> {
    let (size, rest) = frame.split_first_chunk::<4>().ok_or(HostTag::MalformedProtocol)?;
    let (bytes, rest) = rest
        .split_at_checked(u32::from_le_bytes(*size) as usize)
        .ok_or(HostTag::MalformedProtocol)?;
    *frame = rest;
    Ok(bytes)
}
