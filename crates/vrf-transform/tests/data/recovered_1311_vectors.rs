// 13.11 vectors from ValorantReplayParser v0.1.0-alpha.3 (MIT; see NOTICE.md).
// The staging vectors were computed from a separate translation of the reference
// implementation using the shared fixture and checked against its five published pairs.
pub const RECOVERED_1311_VECTORS: &[(usize, u32, &str, &str)] = &[
    (9, 11, "3900", "0000"),
    (26, 254, "5577AA01", "90040200"),
    (47, 1971, "88D27F30551C", "100CA2613000"),
    (122, 1788, "2200F009813A2C181C1BE4920C176E03", "10841100000048959101000000000000"),
    (153, 397, "0002310000D400329094422931C008001FC90C01", "0C80400600001080000000001480400600000000"),
];
pub const STAGING_1311_VECTORS: &[(usize, &str)] = &[
    (0, ""),
    (1, "01"),
    (7, "37"),
    (8, "22"),
    (31, "46F81849"),
    (32, "F1FBFD66"),
    (63, "F573DE2F3A5C4237"),
    (64, "3966F4A7147FFBCF"),
    (65, "FF48F5B7FFAC634501"),
    (287, "BE578E156929D5DFBAD4F2BED5B3BDBECE92BCC320C7F04ABD0C38368877F97454E05535"),
    (288, "A3547FFB8F3156F4BAD4F2BED5B3BDBE57EF0206D34B0C3179B1B2D4094009A19749C54D"),
];
