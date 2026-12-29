#![forbid(unsafe_code)]

//! Byte fixtures exercise the public container API without replay assets.

use std::io::{self, Read};
use vrf_container::{ContainerError, ContainerReadError};

#[path = "contract/archive.rs"]
mod archive;
#[path = "contract/chunks.rs"]
mod chunks;
#[path = "contract/events.rs"]
mod events;
#[cfg(feature = "oodle")]
#[path = "contract/mermaid.rs"]
mod mermaid;
#[path = "contract/metadata.rs"]
mod metadata;
#[cfg(feature = "oodle")]
#[path = "contract/seek.rs"]
mod seek;

fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|n| n.to_le_bytes()).collect()
}

fn narrow(text: &str) -> Vec<u8> {
    let mut bytes = (text.len() as i32 + 1).to_le_bytes().to_vec();
    bytes.extend_from_slice(text.as_bytes());
    bytes.push(0);
    bytes
}

fn wide(text: &str) -> Vec<u8> {
    let units = text.encode_utf16().chain([0]);
    let mut bytes = (-(units.clone().count() as i32)).to_le_bytes().to_vec();
    bytes.extend(units.flat_map(u16::to_le_bytes));
    bytes
}

fn chunk(kind: u32, body: &[u8]) -> Vec<u8> {
    let mut result = words(&[kind, body.len() as u32]);
    result.extend_from_slice(body);
    result
}

fn archive_bytes(output: u32, input: &[u8]) -> Vec<u8> {
    let mut bytes = words(&[output, input.len() as u32]);
    bytes.extend_from_slice(input);
    bytes
}

fn replay_data(size: u32, memory: u32, data: &[u8]) -> Vec<u8> {
    let mut bytes = words(&[12, 34, size, memory]);
    bytes.extend_from_slice(data);
    bytes
}

struct Short<'a>(&'a [u8], usize);

impl Read for Short<'_> {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        let limit = self.1.min(dst.len());
        self.0.read(&mut dst[..limit])
    }
}

fn structure(error: ContainerReadError) -> ContainerError {
    match error {
        ContainerReadError::Container(e) => e,
        ContainerReadError::Io(e) => panic!("unexpected I/O failure {e}"),
    }
}
