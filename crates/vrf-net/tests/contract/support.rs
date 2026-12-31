#![forbid(unsafe_code)]

use vrf_base::BitSpan;
use vrf_net::{
    ActorChannelState, BlockDecision, BlockEvent, BlockSink, ContentBlockContext,
    ContentBlockHeader, ReplicationReader, StreamFailure,
};
use vrf_records::{NetGuid, PartialRecord, Registry};
use vrf_testkit::{Build, actor::Actor, packet::Bunch};

pub const BUILD: Build = Build::V1311;

pub fn actor(guid: u32) -> Actor {
    Actor::new(BUILD, 7, guid)
}

pub fn fragment(channel: u32, initial: bool, last: bool, bits: &[bool]) -> Bunch {
    let mut bunch = Bunch::new(channel, bits);
    bunch.partial = Some((initial, last));
    bunch
}

#[derive(Debug, PartialEq, Eq)]
pub struct Value {
    pub handle: u32,
    pub bits: u64,
    pub bytes: Vec<u8>,
}

impl Value {
    fn new(handle: u32, payload: BitSpan<'_>) -> Self {
        Self {
            handle,
            bits: payload.bit_len(),
            bytes: payload.to_vec(),
        }
    }
}

#[derive(Default)]
pub struct Trace {
    pub names: Vec<&'static str>,
    pub opens: Vec<ActorChannelState>,
    pub closes: Vec<(u32, NetGuid, bool)>,
    pub retired: Vec<(u32, usize)>,
    pub blocks: Vec<(ContentBlockContext, ContentBlockHeader, u32)>,
    pub fields: Vec<Value>,
    pub calls: Vec<Value>,
    pub failures: Vec<(StreamFailure, Vec<u8>)>,
    pub tails: Vec<Value>,
    pub partials: Vec<PartialRecord>,
    pub functions: u32,
    pub tail: BlockDecision,
}

impl BlockSink for Trace {
    type Error = std::convert::Infallible;

    fn retire_channel(&mut self, channel_index: u32) {
        self.retired.push((channel_index, self.closes.len()));
    }

    fn block(&mut self, event: BlockEvent<'_>, _: &Registry) -> Result<BlockDecision, Self::Error> {
        let mut feedback = BlockDecision::Continue;
        self.names.push(match event {
            BlockEvent::ActorOpen(state) => {
                self.opens.push(*state);
                "open"
            }
            BlockEvent::ActorClose {
                channel_index,
                actor_net_guid,
                dormant,
            } => {
                self.closes.push((channel_index, actor_net_guid, dormant));
                if dormant { "dormant" } else { "close" }
            }
            BlockEvent::ContentBlock {
                context,
                header,
                bit_count,
            } => {
                self.blocks.push((*context, *header, bit_count));
                feedback = BlockDecision::FunctionCount(self.functions);
                if header.is_deleted { "delete" } else { "block" }
            }
            BlockEvent::Field { handle, payload } => {
                self.fields.push(Value::new(handle, payload));
                "field"
            }
            BlockEvent::Rpc { handle, payload } => {
                self.calls.push(Value::new(handle, payload));
                "rpc"
            }
            BlockEvent::StreamFailure { failure, payload } => {
                assert_eq!(payload.bit_len(), u64::from(failure.bit_count));
                self.failures.push((*failure, payload.to_vec()));
                "failure"
            }
            BlockEvent::RepLayoutTail {
                actor_net_guid,
                payload,
            } => {
                self.tails.push(Value::new(actor_net_guid.0, payload));
                feedback = self.tail;
                "tail"
            }
            BlockEvent::RejectedPartial(row) => {
                self.partials.push(row.to_record());
                "partial"
            }
        });
        Ok(feedback)
    }
}

pub struct Rig {
    pub reader: ReplicationReader,
    pub registry: Registry,
    pub trace: Trace,
    next_id: i32,
}

impl Default for Rig {
    fn default() -> Self {
        Self::new(BUILD)
    }
}

impl Rig {
    pub fn new(build: Build) -> Self {
        Self {
            reader: ReplicationReader::new(build.branch()).unwrap(),
            registry: Registry::new(),
            trace: Trace::default(),
            next_id: 0,
        }
    }

    pub fn packet(&mut self, data: &[u8]) {
        self.at(data, self.next_id);
        self.next_id += 1;
    }

    pub fn at(&mut self, data: &[u8], id: i32) {
        self.reader
            .process_packet(data, id, &mut self.registry, &mut self.trace)
            .unwrap();
    }

    pub fn send(&mut self, bunch: Bunch) {
        if bunch.partial.is_some() {
            self.packet(&bunch.packet());
            return;
        }
        for packet in bunch.packets() {
            self.packet(&packet);
        }
    }

    pub fn finish(&mut self) {
        self.reader
            .finish_with_sink(&self.registry, &mut self.trace)
            .unwrap();
    }
}
