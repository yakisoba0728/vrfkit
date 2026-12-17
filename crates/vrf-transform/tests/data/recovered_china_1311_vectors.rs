// China 13.11 vectors from ValorantReplayParser PR #26 (commit c125de3; MIT; see NOTICE.md).
// The staging vectors were computed from a separate translation of the reference
// implementation using the shared fixture and checked against its six published pairs.
pub const RECOVERED_CHINA_1311_VECTORS: &[(usize, u32, &str, &str)] = &[
    (9, 11, "EB01", "0000"),
    (26, 782, "7CA7CC00", "14040000"),
    (33, 1007, "97E8AEAD01", "0420000000"),
    (47, 533, "EE3747A12E00", "100CA2613000"),
    (74, 624, "64CE19FA957B2F15C201", "3020003820003C040200"),
    (105, 5667, "B7D242C030CDC842096999AA9001", "1420002820003020003820000000"),
];
pub const STAGING_CHINA_1311_VECTORS: &[(usize, &str)] = &[
    (0, ""),
    (1, "00"),
    (7, "56"),
    (8, "EA"),
    (31, "93BED465"),
    (32, "2F4DE952"),
    (63, "E80492251221A83D"),
    (64, "E689E2F1B102CA04"),
    (65, "B11204B77CBFF2E001"),
    (287, "0B999A1DCD04B1C33BAAE4F5907AF2471ACB47D3E86870C342A25145EDEAB1B463BBA81F"),
    (288, "A5C34B27596C9EE4F8E3D9BBDDFF05A940A9340E58EB428AC9C4D100D992F8C3DAC1F3DC"),
];
