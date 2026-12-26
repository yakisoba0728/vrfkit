//! Count slot selections using only writes preceding each controller call.
//! Keep identifiers and raw windows private, and publish only after success.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use vrfkit::gameplay::{InputTimeline, InputTimelineError, SlotContents};
use vrfkit::wire::InputEvent;
use vrfkit::{ReadOptions, ReplayReader};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let path = args.next().ok_or("usage: gameplay_inputs <file.vrf>")?;
    if args.next().is_some() {
        return Err("usage: gameplay_inputs <file.vrf>".into());
    }
    let mut timeline = InputTimeline::default();
    let mut counts = BTreeMap::from([
        ("unresolved_character", 0_u64),
        ("unknown_slot", 0),
        ("unknown_contents", 0),
        ("index_unavailable", 0),
        ("empty", 0),
        ("observed", 0),
        ("other", 0),
    ]);
    let options = ReadOptions::default()
        .with_wire_routes(InputTimeline::WIRE_ROUTES)
        .with_movement_rows(false);
    let replay = ReplayReader.read_path_with_options(path, options, |event| {
        for input in timeline.observe(&event)? {
            if !matches!(input.capture.event, InputEvent::SlotButton { .. }) {
                continue;
            }
            let key = match input.slot.map(|slot| slot.contents) {
                None if input.association.character_net_guid().is_none() => "unresolved_character",
                None => "unknown_slot",
                Some(SlotContents::Unknown) => "unknown_contents",
                Some(SlotContents::IndexUnavailable { .. }) => "index_unavailable",
                Some(SlotContents::Item {
                    item_net_guid: 0, ..
                }) => "empty",
                Some(SlotContents::Item { .. }) => "observed",
                _ => "other",
            };
            *counts.get_mut(key).expect("declared counter") += 1;
        }
        Ok::<(), InputTimelineError>(())
    })?;
    let summary = timeline.finish(&replay)?;
    println!("capture_layout_measured: {}", summary.supported);
    println!("calls: {}", summary.calls);
    println!("mapped: {}", summary.mapped);
    println!("slot_lookups: {}", summary.slot_lookups);
    for (key, count) in counts {
        println!("{key}: {count}");
    }
    println!("block_verdict: {:?}", replay.block_verdict());
    Ok(())
}
