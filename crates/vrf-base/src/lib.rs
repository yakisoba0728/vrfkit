#![forbid(unsafe_code)]

//! Checked, LSB-first replay primitives.
//!
//! A [BitSpan] is a shareable view into a packet. A [Cursor] moves inside
//! one such view, reporting positions relative to its first bit. Taking a
//! subspan never copies the packet.
//!
//! ```
//! use vrf_base::Cursor;
//! let mut packet = Cursor::new(&[0b1101_0011, 0b0000_0110]);
//! assert_eq!(packet.read_uint(4)?, 3);
//! let field = packet.take(7)?;
//! assert_eq!(field.start_bit(), 2);
//! assert_eq!(field.cursor().read_bits(7)?, 0b011_0100);
//! assert_eq!(packet.remaining(), 7);
//! # Ok::<(), vrf_base::Fault>(())
//! ```

mod cursor;
mod fault;
pub mod json;
pub mod limits;
mod numbers;
mod span;
mod text;

pub use cursor::Cursor;
pub use fault::{Cause, Fault, ReadError};
pub use limits::*;
pub use span::BitSpan;
