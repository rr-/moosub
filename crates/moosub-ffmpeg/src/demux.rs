//! Reading a file's packets one at a time into a reused [`ff::Packet`].

use ff::format::context::Input;
use ffmpeg_next as ff;

/// Reads `input`'s next packet into `packet`, releasing what `packet`
/// held first. `av_read_frame` wants a blank packet and overwrites the
/// one it gets, so a packet reused without that release would keep every
/// buffer it was ever read into: the whole file, over a pass.
pub(crate) fn next_packet(packet: &mut ff::Packet, input: &mut Input) -> Result<(), ff::Error> {
    // dropping the old packet unrefs its buffer; an empty one holds none
    *packet = ff::Packet::empty();
    #[expect(clippy::disallowed_methods, reason = "the one read, after the release")]
    packet.read(input)
}
