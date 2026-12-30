#![forbid(unsafe_code)]

//! Fixed byte permutations from ValorantReplayParser (Michel Giehl, MIT).
//! The high nibble selects a row, the low nibble a byte in display order.

type Box256 = [u8; 256];

const fn expand(rows: [u128; 16]) -> Box256 {
    let mut table = [0; 256];
    let mut seen = [false; 256];
    let mut i = 0;
    while i < 256 {
        let entry = rows[i / 16].to_be_bytes()[i % 16];
        assert!(!seen[entry as usize]);
        seen[entry as usize] = true;
        table[i] = entry;
        i += 1;
    }
    table
}

pub(super) enum Op {
    Map,
    Rev,
    Pairs,
    Flip,
}

/// Each step acts independently on every byte. Only a reversal also
/// permutes byte positions, and two such permutations cancel. Compute all
/// three tables at compile time so only one lookup per byte remains.
pub(super) struct Table {
    byte: Box256,
    word: Box256,
    wide_pairs: [[u8; 2]; 256],
    pub permute: bool,
}

impl Table {
    #[inline(always)]
    pub(super) fn byte(&self, [x]: [u8; 1]) -> u8 {
        self.byte[x as usize]
    }

    #[inline(always)]
    pub(super) fn word(&self, bytes: [u8; 4]) -> u32 {
        u32::from_le_bytes(bytes.map(|b| self.word[b as usize]))
    }

    // Assemble adjacent output bytes together. Each table entry supplies
    // either a byte or that same byte already shifted to the high position.
    #[inline(always)]
    pub(super) fn wide(&self, [a, b, c, d, e, f, g, h]: [u8; 8]) -> u64 {
        let pair = |lo: u8, hi: u8| {
            u64::from(self.wide_pairs[lo as usize][1])
                | u64::from(u16::from_le_bytes(self.wide_pairs[hi as usize]))
        };
        pair(a, b) | (pair(c, d) << 16) | (pair(e, f) << 32) | (pair(g, h) << 48)
    }

    pub const fn new(steps: &[Op]) -> Self {
        let mut out = Self {
            byte: BYTE,
            word: WORD,
            wide_pairs: [[0; 2]; 256],
            permute: false,
        };
        let mut step = 0;
        while step < steps.len() {
            out.permute ^= matches!(steps[step], Op::Rev);
            step += 1;
        }
        let mut i = 0;
        while i < 256 {
            out.byte[i] = compose(i as u8, &BYTE, steps);
            out.word[i] = compose(i as u8, &WORD, steps);
            out.wide_pairs[i][1] = compose(i as u8, &WIDE, steps);
            i += 1;
        }
        out
    }
}

#[test]
fn wide_pairs_match_individual_bytes_in_all_positions() {
    let steps = [Op::Pairs, Op::Rev, Op::Map, Op::Flip];
    let table = Table::new(&steps);
    for start in 0..=u8::MAX {
        let bytes = std::array::from_fn(|i| start.wrapping_add(23 * i as u8));
        let expected = bytes.map(|byte| compose(byte, &WIDE, &steps));
        assert_eq!(table.wide(bytes).to_le_bytes(), expected);
    }
}

const fn compose(mut byte: u8, table: &Box256, steps: &[Op]) -> u8 {
    let mut i = 0;
    while i < steps.len() {
        byte = match steps[i] {
            Op::Map => table[byte as usize],
            Op::Rev => byte.reverse_bits(),
            Op::Pairs => ((byte & 0x55) << 1) | ((byte >> 1) & 0x55),
            Op::Flip => !byte,
        };
        i += 1;
    }
    byte
}

const BYTE: Box256 = expand([
    0x0a6c6996cadc5a08b38339a0f9adf456,
    0x0e6e4c85649982d4885c8736239a112d,
    0xb8c4341866136f59e07422faa665e2d7,
    0x954e94b0779e1aeee705a2c830900d9b,
    0xd219c93a471512a9291f53acaf4352ae,
    0xf54dbfbee34a06d5d0a378a7d61c7a6b,
    0x81d8dee568fb267ebcbae8cce4727f2c,
    0xfcf0ec28716048ef3e038f1ef16a8df2,
    0x461b9c86f7b476628a10fd6d0b3f9f2f,
    0x555fc3c6921627d344840fe1808cb773,
    0x8945db332550ea0414c50c32415e79a4,
    0x1d3d5b4037c1cffe2b54eb9d4991f307,
    0x173cda578bcd61f6ce702eff2193972a,
    0x7d67abb57c5d0042a5d92051eddd0209,
    0xc2d1f8bdbbe93524985838aab9a8b275,
    0x01cbc063df3b8ec731b1a1b6e67b4b4f,
]);

const WORD: Box256 = expand([
    0x2167b396313fbad3d5062b16f1b651a7,
    0x9c7b419584251536a4703546b05fa6c3,
    0xbb8638f62ea2a994831b6239f3d22814,
    0x9e9af2c9decc26a1d8d0748d69127189,
    0xf758cd4db7114809b968c77cf42042f5,
    0x6b54756da81d6a07d7c50ea066dbf899,
    0xad1004ff8fb1ef986c29e201183d371e,
    0x654b4a6e24d9bd90fe13569334aa8b0d,
    0x79e74992f98eca43cbc6da022d8c0fb2,
    0xc08a4785aee0d477c40b5c617e335745,
    0xe62ffd6f915b9fcf3c4fe33aede48008,
    0x7372ea63fbfcb87a23a51f815952875d,
    0xfa78c1b5beb4a3641c3253f07fdc3b76,
    0x40ec3097554c00bc880c05e1df197d22,
    0xc25a9be52a50bf1ac8035e2cd1abdd44,
    0xee82ce27afebd64e0ae9173e9de8ac60,
]);

const WIDE: Box256 = expand([
    0x77b9042feb7d27c944739a3f36f565dd,
    0xf7e0302da9985dde69a394a05e170678,
    0xa4f6ab0343c828e56a8e1cf270cf5305,
    0xd30dffa7a23a32255a1f48c1b7e16e85,
    0x996047bbe48acbc01bea6164f0c2d88b,
    0xcdfdadb819b5bf0e9181839d45d249e9,
    0xc731bd20bec66680d179d7e6fca15b5f,
    0xdff1d0506752fe7b3513f846b3758de3,
    0x3e2ef4dc342a0823e20c094beec30f24,
    0x8f544c5539cc1d1e3b2272da296b41aa,
    0xa6122c93ca9c970a56a87a9eb462923d,
    0x9f38f3408437b2d4af7633fa21effb71,
    0x6f9082511ac574f95907ba11b1acd6ed,
    0xe702ae9610167c4f881426bc1501684a,
    0x2b0b7fa54ee86dec4db05cc4009558b6,
    0xd57e42db5718866cced99b89873c8c63,
]);
