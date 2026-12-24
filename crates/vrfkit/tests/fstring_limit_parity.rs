//! Exercise the archive FString cap through both storing and validating readers.
//! Each input includes the full body, so a refusal cannot be a short read.

#![forbid(unsafe_code)]

use vrf_bitio::BitReader;
use vrf_frame::{FLAG_HAS_STREAMING_FIXES, walk_demo_frames, walk_frames_detailed};
use vrf_net::packet::RawPacketReader;
use vrf_schema::{NetGuidCache, read_net_field_exports};
use vrf_testkit::{add_fstring, add_int_packed};

#[test]
fn every_crate_caps_fstrings_at_the_same_size() {
    const MIB: usize = 1024 * 1024;
    // The terminating zero counts towards the limit.
    for (name, accept) in [("a".repeat(MIB - 1), true), ("a".repeat(MIB), false)] {
        let mut data = Vec::new();
        add_fstring(&mut data, &name); // event id
        data.extend([0; 20]); // empty group, metadata, times and payload
        assert_eq!(vrf_container::parse_event_chunk(&data).is_ok(), accept);

        data.clear();
        add_int_packed(&mut data, 1); // one command
        add_int_packed(&mut data, 1); // group index
        add_int_packed(&mut data, 1); // includes a declaration
        add_fstring(&mut data, &name);
        data.extend([0; 2]); // zero slots and no descriptor
        let exports = read_net_field_exports(&mut BitReader::new(&data), &mut NetGuidCache::new());
        assert_eq!(exports.is_ok(), accept);

        data.clear();
        data.extend([0; 10]); // level index, time and no exports
        add_int_packed(&mut data, 1); // one compact level
        add_fstring(&mut data, &name);
        data.extend([0; 14]); // external offset, terminator, seen level and packet size
        let flags = FLAG_HAS_STREAMING_FIXES;
        let plain = walk_demo_frames(&data, flags, &mut NetGuidCache::new(), |_, _| {});
        let detailed = walk_frames_detailed(&data, flags, &mut NetGuidCache::new(), |_, _| {});
        assert_eq!(plain.is_ok(), accept);
        assert_eq!(detailed.is_ok(), accept);

        // A reliable bunch on channel 1 with an inline FName. Probe the
        // packet reader directly to bypass the frame's smaller packet cap.
        data.clear();
        data.extend([0x14, 0]);
        add_fstring(&mut data, &name);
        data.extend([0, 0, 0, 0, 0, 0x40]); // number, 14-bit width and sentinel
        let packet = RawPacketReader::new().read_packet(&data, 0, |_, _| {});
        assert_eq!(!packet.is_malformed, accept);
        assert_eq!(packet.bunch_count, u32::from(accept));
    }
}
