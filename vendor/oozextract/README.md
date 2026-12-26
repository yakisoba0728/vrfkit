# oozextract for vrfkit

This is the synchronous portable library from [oozextract
0.5.4](https://github.com/lvlvllvlvllvlvl/oozextract/tree/320dc3aeb7214c114b5475ae02d89dc2f5738df6).
The crates.io archive SHA-256 is
`0e0296c8b223f00ed2bc0556de95d20a20a536fd5b79a1b0b59ff579972a5577`.
Its Cargo manifest declares MIT. The archive contains no separate license
file or copyright line. The MIT terms accompany this copy in [LICENSE](LICENSE)
and the packaged CLI in [NOTICE.md](../../NOTICE.md).

## Local changes

- Entropy size probes and dispatch use one bounded header parser with
  32-bit loads. Single-symbol Huffman blocks consume the entire table
  and use the declared symbol even for a nonzero code bucket. Stream
  splits, Rice codes and symbol counts are checked before use. The
  six-symbol loop writes only six bytes. Final word reads can use zero
  padding, and writes require the full destination range.
- The tANS reader validates weights before building its transition
  table. Its two lanes consume only the bytes needed by the five
  states, including streams at the very end of an archive.
- Mermaid reads near and far offsets with checked iterators, shares one
  length decoder across the three long commands, and checks extended
  distance and count words before use. Each segment borrows its command
  range and advances the shared literal and length slices. The output
  prefix ends at the current command, so a short match cannot reach the
  next segment. The last distance survives the segment boundary. Both
  segments together must consume the shared tables exactly. Disjoint
  short runs use fixed-size slice copies. Overlapping matches and literal
  addition sample one word before writing up to eight bytes at a time.
  Out-of-range copies return errors.
- Kraken and Leviathan share bounded offset, length and literal tables.
  A fresh match must supply a backward distance. Each Leviathan command
  and literal lane consumes exactly its own declared bytes, including
  the implicit trailing literal run. Both directions use one checked
  reader for distances and extended lengths.
- Whole blocks, Bitknit and LZNA use the same checked repeating copy.
  Overlapping matches grow their own history. Missing distance digits,
  oversized initial states and writes into the final state bytes return
  decode errors on both 32- and 64-bit targets.
- Each read starts an independent archive. Bitknit and LZNA retain their
  state only between quanta in the same call. Compressed quanta with
  the unsupported checksum flag return a decode error.
- `Core::with_entropy_level` limits compressed entropy dispatch to eight
  levels per path, including nested arrays and RLE. Refusal uses the
  decoder's ordinary error result. Successful siblings reuse the budget.
- This private library uses Rust 2024 and forbids unsafe code. The optional
  x86 intrinsics, async adapters, wasm bindings, command, benchmarks,
  upstream fixture tests and unused dependencies are omitted. The portable
  implementation and synchronous read interface are retained. Input
  slices are borrowed directly. A stream reader reuses a single buffer
  for compressed quanta, with no future polling.
- When updating, review every path back into entropy decoding, rerun
  `cargo +1.86.0 test -p oozextract --lib --locked` and compare the
  workspace's replay exports. Keep the path dependency until an upstream
  release enforces the same bound.
